//! Port of tests/test_browser_control.py PcPageTests: http://<pc>:8771/
//! (here a spare port), reached at this PC's network address as another
//! device would: the browser code first, then this PC's game HUDs.
//! (CodeTests are scc-shared's remoteaccess tests; HudTests drive the
//! Overwatch HUD, whose port has its own tests.)

use scc_shared::remoteaccess as ra;
use sccbe::ros::RunOfShow;
use sccbe::rosnet;
use serde_json::{json, Value};
use std::sync::Arc;

fn lan_address() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("10.255.255.255:1").ok()?;
    let ip = s.local_addr().ok()?.ip().to_string();
    (!ip.starts_with("127.")).then_some(ip)
}

/// (status, Set-Cookie, body): no redirects followed, never a proxy.
fn call(url: &str, form: Option<&str>, cookie: Option<&str>) -> (u16, String, String) {
    let agent = ureq::Agent::config_builder().proxy(None).http_status_as_error(false).max_redirects(0).build().new_agent();
    let r = match form {
        Some(body) => {
            let mut req = agent.post(url).header("Content-Type", "application/x-www-form-urlencoded");
            if let Some(c) = cookie {
                req = req.header("Cookie", c);
            }
            req.send(body.as_bytes())
        }
        None => {
            let mut req = agent.get(url);
            if let Some(c) = cookie {
                req = req.header("Cookie", c);
            }
            req.call()
        }
    }
    .unwrap();
    let status = r.status().as_u16();
    let set = r.headers().get("set-cookie").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    (status, set, r.into_body().read_to_string().unwrap_or_default())
}

#[test]
fn code_then_the_huds() {
    let Some(lan) = lan_address() else {
        eprintln!("skipped: needs a network address besides 127.0.0.1");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    ra::set_override(Some(dir.path().join("shell").join(ra::FILE)));
    let ros = Arc::new(RunOfShow::open(dir.path().join("ros.json")));
    let port = std::net::TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
    let huds: rosnet::Huds = Arc::new(|| {
        vec![
            json!({"key": "val", "title": "VALORANT", "port": 8778, "role": "gfx", "path": "/control"}),
            json!({"key": "ow", "title": "Overwatch", "port": 8785, "role": "observer", "path": "/observer"}),
        ]
    });
    let server = rosnet::start(ros, port, Some(huds)).expect("listening");
    let base = format!("http://{}:{}", lan, port);

    ra::clear_fails();
    ra::save(Some(false), false, None).unwrap();
    assert_eq!(call(&format!("{}/", base), None, None).0, 403);
    let s = ra::save(Some(true), false, None).unwrap();
    let (status, _, body) = call(&format!("{}/", base), None, None);
    assert_eq!(status, 200);
    assert!(body.contains("Browser code"));
    assert!(!body.contains("VALORANT"));
    let (status, set, _) = call(&format!("{}{}", base, ra::LOGIN), Some(&format!("code={}&next=%2F", s.code)), None);
    assert_eq!(status, 303);
    let cookie = set.split(';').next().unwrap().to_string();
    let (_, _, body) = call(&format!("{}/", base), None, Some(&cookie));
    assert!(body.contains(&format!("http://{}:8778/control", lan)), "{}", body);
    assert!(body.contains(&format!("http://{}:8785/observer", lan)));
    // (run of show templates between PCs: as before)
    let hello: Value = serde_json::from_str(&call(&format!("{}/api/ros/hello", base), None, None).2).unwrap();
    assert_eq!(hello["app"], "scc-broadcast-engine");
    server.stop();
    ra::set_override(None);
}
