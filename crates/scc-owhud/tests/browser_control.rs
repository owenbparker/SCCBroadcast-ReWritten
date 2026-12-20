//! Port of tests/test_browser_control.py HudTests: the Overwatch HUD reached
//! at this PC's network address (another PC, as far as it can tell): the
//! browser code first, then the control panel; switched off, the HUD stops
//! listening on the network.

use scc_owhud::app::HudApp;
use scc_owhud::config::{self, Dirs};
use scc_shared::remoteaccess as ra;
use serde_json::json;
use std::time::{Duration, Instant};

fn lan_address() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("10.255.255.255:1").ok()?;
    let ip = s.local_addr().ok()?.ip().to_string();
    (!ip.starts_with("127.")).then_some(ip)
}

enum Body<'a> {
    None,
    Json(serde_json::Value),
    Form(&'a str),
}

/// (status, Location, Set-Cookie, body), or Err when the connection is refused.
fn call(url: &str, body: Body, headers: &[(&str, &str)]) -> Result<(u16, String, String, String), String> {
    let agent = ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .new_agent();
    let r = match body {
        Body::None => {
            let mut req = agent.get(url);
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            req.call()
        }
        Body::Json(v) => {
            let mut req = agent.post(url).header("Content-Type", "application/json");
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            req.send(v.to_string().as_bytes())
        }
        Body::Form(f) => {
            let mut req = agent.post(url).header("Content-Type", "application/x-www-form-urlencoded");
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            req.send(f.as_bytes())
        }
    }
    .map_err(|e| e.to_string())?;
    let h = |k: &str| r.headers().get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let (status, loc, set) = (r.status().as_u16(), h("location"), h("set-cookie"));
    Ok((status, loc, set, r.into_body().read_to_string().unwrap_or_default()))
}

#[test]
fn hud_tests() {
    let Some(lan_ip) = lan_address() else {
        eprintln!("skipped: needs a network address besides 127.0.0.1");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    ra::set_override(Some(dir.path().join("shell").join(ra::FILE)));
    let mut settings = ra::save(Some(true), false, None).unwrap();
    let port = std::net::TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
    let d = Dirs::new(dir.path().to_path_buf(), scc_core::paths::part_web("owhud"));
    let store = config::open(&d.config_path());
    store.update(&json!({"http_port": port})).unwrap();
    let app = HudApp::new(store, d);
    app.heroes.disabled.store(true, std::sync::atomic::Ordering::SeqCst);
    scc_owhud::server::start(&app).unwrap();
    let lan = format!("http://{}:{}", lan_ip, port);
    let local = format!("http://127.0.0.1:{}", port);
    let name = || app.cfg()["left"]["name"].as_str().unwrap_or("").to_string();

    // --- without the code nothing changes
    ra::clear_fails();
    let (status, loc, _, _) = call(&format!("{}/control", lan), Body::None, &[]).unwrap();
    assert_eq!(status, 302);
    assert!(loc.starts_with(&format!("{}?next=%2Fcontrol", ra::LOGIN)), "{}", loc);
    let (status, _, _, body) = call(&format!("{}{}?next=/control", lan, ra::LOGIN), Body::None, &[]).unwrap();
    assert_eq!(status, 200);
    assert!(body.contains("Browser code"));
    assert_eq!(call(&format!("{}/api/state", lan), Body::None, &[]).unwrap().0, 403);
    assert_eq!(call(&format!("{}/api/config", lan), Body::Json(json!({"left": {"name": "HACKED"}})), &[]).unwrap().0, 403);
    assert_eq!(call(&format!("{}{}", lan, ra::LOGIN), Body::Form("code=WRONG-CODE&next=/control"), &[]).unwrap().0, 401);
    let forged = format!("{}=forged", ra::COOKIE);
    assert_eq!(call(&format!("{}/api/state", lan), Body::None, &[("Cookie", &forged)]).unwrap().0, 403);
    assert_ne!(name(), "HACKED");
    assert_eq!(call(&format!("{}/control", local), Body::None, &[]).unwrap().0, 200);

    // --- with the code the browser controls the HUD
    ra::clear_fails();
    let form = format!("code={}&next=/control", ra::pretty(&settings.code).to_lowercase());
    let (status, loc, set, _) = call(&format!("{}{}", lan, ra::LOGIN), Body::Form(&form), &[]).unwrap();
    assert_eq!(status, 303);
    assert_eq!(loc, "/control");
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict"));
    let cookie = set.split(';').next().unwrap().to_string();
    let (status, _, _, body) = call(&format!("{}/control", lan), Body::None, &[("Cookie", &cookie)]).unwrap();
    assert_eq!(status, 200);
    assert!(body.contains("Overwatch HUD"));
    let (status, _, _, body) =
        call(&format!("{}/api/config", lan), Body::Json(json!({"left": {"name": "From the tablet"}})), &[("Cookie", &cookie), ("Origin", &lan)]).unwrap();
    assert_eq!(status, 200, "{}", body);
    assert_eq!(name(), "From the tablet");
    let (status, ..) =
        call(&format!("{}/api/config", lan), Body::Json(json!({"left": {"name": "evil"}})), &[("Cookie", &cookie), ("Origin", "http://evil.example")]).unwrap();
    assert_eq!(status, 403);
    assert_eq!(name(), "From the tablet");
    // The browser never switches this PC's client.
    call(&format!("{}/api/role", local), Body::Json(json!({"role": "gfx"})), &[]).unwrap();
    call(&format!("{}/api/role", lan), Body::Json(json!({"role": null})), &[("Cookie", &cookie)]).unwrap();
    assert_eq!(app.role().as_deref(), Some("gfx"));
    // A new code signs it out.
    settings = ra::save(None, true, None).unwrap();
    let _ = &settings;
    assert_eq!(call(&format!("{}/control", lan), Body::None, &[("Cookie", &cookie)]).unwrap().0, 302);
    assert_eq!(call(&format!("{}/api/config", lan), Body::Json(json!({"left": {"name": "x"}})), &[("Cookie", &cookie)]).unwrap().0, 403);

    // --- switched off, the HUD stops listening on the network
    ra::save(Some(false), false, None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut refused = false;
    while Instant::now() < deadline && !refused {
        refused = call(&format!("{}/api/state", lan), Body::None, &[]).is_err();
        std::thread::sleep(Duration::from_millis(300));
    }
    assert!(refused, "still listening on the network");
    assert_eq!(call(&format!("{}/api/state", local), Body::None, &[]).unwrap().0, 200);
    ra::save(Some(true), false, None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut back = false;
    while Instant::now() < deadline && !back {
        back = call(&format!("{}/api/state", lan), Body::None, &[]).is_ok();
        std::thread::sleep(Duration::from_millis(300));
    }
    assert!(back, "not listening on the network again");
    app.stop();
    ra::set_override(None);
}
