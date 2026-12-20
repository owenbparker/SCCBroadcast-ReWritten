//! Port of tests/test_shell.py EverythingTogetherTests for the parts ported
//! to Rust (GFX Engine, EA FC HUD, HUD Builder): the whole app in one
//! process, each part on a spare port (written in its settings first, so
//! nothing here takes 8782/8789/8800 from an app that's open), driven over
//! HTTP as the window, a browser on another PC (through the engine's
//! /sccbe/) and Bitfocus Companion do.

use sccbe::app::{self, Shell};
use sccbe::config::Settings;
use sccbe::{parts, rosnet};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .new_agent()
}

/// (status, body)
fn get(url: &str) -> (u16, Vec<u8>) {
    get_h(url, &[])
}

fn get_h(url: &str, headers: &[(&str, &str)]) -> (u16, Vec<u8>) {
    let mut req = agent().get(url);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    match req.call() {
        Ok(r) => {
            let s = r.status().as_u16();
            (s, r.into_body().with_config().limit(1 << 30).read_to_vec().unwrap())
        }
        Err(_) => (0, vec![]),
    }
}

fn get_json(url: &str) -> Value {
    let (s, b) = get(url);
    assert_eq!(s, 200, "{} {}", url, String::from_utf8_lossy(&b));
    serde_json::from_slice(&b).unwrap()
}

fn post(url: &str, body: &Value) -> (u16, Value) {
    let r = agent().post(url).header("Content-Type", "application/json").send(body.to_string().as_bytes()).unwrap();
    let s = r.status().as_u16();
    let b = r.into_body().read_to_vec().unwrap();
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

fn post_ok(url: &str, body: &Value) -> Value {
    let (s, v) = post(url, body);
    assert_eq!(s, 200, "{} {} -> {}", url, body, v);
    v
}

fn upload(url: &str, blob: &[u8]) -> (u16, Value) {
    let r = agent()
        .post(url)
        .header("X-Filename", "x.sccws")
        .header("Content-Type", "application/octet-stream")
        .send(blob)
        .unwrap();
    let s = r.status().as_u16();
    (s, serde_json::from_slice(&r.into_body().read_to_vec().unwrap()).unwrap_or(Value::Null))
}

fn wait_for(what: &str, secs: u64, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timed out: {}", what);
}

fn write(path: &std::path::Path, v: &Value) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, v.to_string()).unwrap();
}

#[test]
fn everything_together() {
    let data = tempfile::tempdir().unwrap();
    std::env::set_var("SCCBE_DATA", data.path());
    std::env::set_var("SCC_NO_UPDATE_CHECK", "1");
    let (eng, eafc, builder) = (free_port(), free_port(), free_port());
    write(&data.path().join("gfxengine/settings.json"), &json!({"http_port": eng, "allow_network": false, "require_key": false}));
    write(&data.path().join("eafchud/config.json"), &json!({"http_port": eafc}));
    write(&data.path().join("hudbuilder/config.json"), &json!({"http_port": builder}));
    rosnet::set_net_port(free_port());

    let shell = Shell::new(Settings::open(data.path().join("shell/settings.json")));
    let port = app::start(&shell, Some(free_port())).unwrap();
    let me = format!("http://127.0.0.1:{}", port);
    post_ok(&format!("{}/api/setup", me), &json!({"role": "control", "parts": {"engine": true, "eafc": true, "builder": true}, "name": "Test"}));
    wait_for("the parts to start", 90, || parts::all().iter().all(|p| p.status() != "starting"));

    // every (ported) part runs, on the port in its settings, keeping its data in its folder
    for key in ["engine", "eafc", "builder"] {
        let p = parts::by_key(key).unwrap();
        assert_eq!(p.status(), "on", "{}: {}", key, p.info()["error"]);
        assert!(data.path().join(p.def.folder).is_dir(), "{}", key);
    }
    assert_eq!(parts::by_key("engine").unwrap().port(), eng);
    assert_eq!(parts::by_key("eafc").unwrap().port(), eafc);
    assert_eq!(parts::by_key("builder").unwrap().port(), builder);

    // every part serves its pages
    for (p, path) in [(eng, "/control"), (eng, "/output"), (eafc, "/control"), (eafc, "/cam"), (builder, "/")] {
        let (s, body) = get(&format!("http://127.0.0.1:{}{}", p, path));
        assert_eq!(s, 200, "{} {}", p, path);
        assert!(body.len() > 200, "{} {}", p, path);
    }

    // the shell's pages and state
    for path in ["/", "/app.js", "/app.css", "/assets/logo.png", "/assets/games/lol.svg"] {
        assert_eq!(get(&format!("{}{}", me, path)).0, 200, "{}", path);
    }
    // (a debug build's engine can take over the summary's 1.5 s to answer its very first look)
    let t0 = Instant::now();
    let mut s = Value::Null;
    wait_for("the engine's summary", 30, || {
        shell.forget_engine();
        s = get_json(&format!("{}/api/state", me));
        s["engine"]["ok"] == true
    });
    eprintln!("engine summary ok after {:?}", t0.elapsed());
    assert_eq!(s["app"]["name"], "SCC Broadcast Engine");
    assert_eq!(s["engine"]["ok"], true, "{}", s["engine"]);
    assert_eq!(s["engine"]["base"], format!("http://127.0.0.1:{}", eng));
    assert!(s["engine"]["match"].get("left").is_some());
    assert_eq!(get(&format!("{}/../sccbe/config.py", me)).0, 404);

    // workspace export and import from the top bar (the run of show goes along)
    let t = shell.ros.save_template(&json!({"name": "Workspace test night", "game": "val",
        "blocks": [{"name": "Pre", "segments": [{"title": "Countdown", "mins": 5}]}]}));
    let before = get_json(&format!("{}/api/engine/workspaces", me));
    let current = before["current"].as_str().unwrap().to_string();
    let (s, blob) = get(&format!("{}/api/engine/workspace-export?id={}", me, current));
    assert_eq!(s, 200);
    let (s, got) = upload(&format!("{}/api/engine/workspace-import", me), &blob);
    assert_eq!(s, 200, "{}", got);
    let after = get_json(&format!("{}/api/engine/workspaces", me));
    assert_eq!(after["current"], before["current"]); // (never opened)
    assert_eq!(after["workspaces"].as_array().unwrap().len(), before["workspaces"].as_array().unwrap().len() + 1);
    assert!(after["workspaces"].as_array().unwrap().iter().any(|w| w["id"] == got["id"]));
    assert_eq!(got["extras"]["run_of_show"]["added"], json!([]));
    shell.ros.delete_template(&t["id"]);
    let (_, got2) = upload(&format!("{}/api/engine/workspace-import", me), &blob);
    assert_eq!(got2["extras"]["run_of_show"]["added"], json!(["Workspace test night"]));
    assert_eq!(upload(&format!("{}/api/engine/workspace-import", me), b"junk").0, 400);

    // workspace delete and put back from the top bar
    let ws = format!("{}/api/engine/workspace", me);
    let wid = got["id"].clone();
    assert_eq!(post(&ws, &json!({"delete": current})).0, 400); // never the open one
    let after = post_ok(&ws, &json!({"delete": wid}));
    assert_eq!(after["current"], json!(current));
    assert!(!after["workspaces"].as_array().unwrap().iter().any(|w| w["id"] == wid));
    let gone = after["deleted"].as_array().unwrap().iter().find(|d| d["id"] == wid).unwrap().clone();
    let back = post_ok(&ws, &json!({"restore": gone["key"]}));
    assert!(back["workspaces"].as_array().unwrap().iter().any(|w| w["id"] == wid));
    assert!(!back["deleted"].as_array().unwrap().iter().any(|d| d["key"] == gone["key"]));
    assert_eq!(post(&ws, &json!({"restore": "../nope-1"})).0, 400);
    post_ok(&ws, &json!({"delete": wid}));
    post_ok(&ws, &json!({"delete": got2["id"]}));

    // the engine's pages follow the address tab
    let (_, body) = get(&format!("http://127.0.0.1:{}/control.js", eng));
    assert!(String::from_utf8_lossy(&body).contains("addEventListener(\"hashchange\""));

    // browser control gets the app pages, through the engine's port
    let e = format!("http://127.0.0.1:{}", eng);
    let (_, body) = get(&format!("{}/control", e));
    assert!(String::from_utf8_lossy(&body).contains("location.replace('/sccbe/'"));
    let (_, body) = get(&format!("{}/control?classic=1", e));
    assert!(!String::from_utf8_lossy(&body).contains("/sccbe/"));
    let (_, body) = get(&format!("{}/sccbe/", e));
    assert!(String::from_utf8_lossy(&body).contains("app.js"));
    shell.forget_engine();
    let host = format!("pc.local:{}", eng);
    let (_, body) = get_h(&format!("{}/sccbe/api/state", e), &[("Host", &host)]);
    let s: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(s["remote"], true);
    assert_eq!(s["engine"]["base"], format!("http://pc.local:{}", eng));
    assert!(s["settings"].get("control_pc_key").is_none());
    assert!(s["app"].get("app_dir").is_none());
    assert!(get_json(&format!("{}/sccbe/api/ros", e)).get("templates").is_some());
    assert_eq!(get(&format!("{}/sccbe/api/log", e)).0, 403);
    for path in ["/sccbe/api/settings", "/sccbe/api/part", "/sccbe/api/update/install", "/sccbe/api/open-folder"] {
        assert_eq!(post(&format!("{}{}", e, path), &json!({"name": "x"})).0, 403, "{}", path);
    }
    assert_eq!(shell.settings.get()["name"], "Test");
    let r = post_ok(&format!("{}/sccbe/api/ros/auto", e), &json!({"on": false}));
    assert_eq!(r["auto"], false);
    assert_eq!(shell.ros.data.lock()["auto"], false);
    post_ok(&format!("{}/api/ros/auto", me), &json!({"on": true}));

    // Companion reaches everything (through the engine's port, and the app's own)
    let url = format!("{}/sccbe/api/companion", e);
    let s = get_json(&url);
    assert_eq!(s["engine_error"], "");
    assert!(!s["engine"]["graphics"].as_array().unwrap().is_empty());
    for cid in ["ros.next", "ros.auto", "eafc.half", "eafc.cams", "part.eafc", "part.eafc.restart", "part.val", "part.builder"] {
        assert!(s["controls"].get(cid).is_some(), "{}", cid);
    }
    assert!(s["controls"].get("part.engine").is_none());
    for name in ["left_name", "series", "ros_current", "eafc_half", "part_eafc"] {
        assert!(s["variables"].get(name).is_some(), "{}", name);
        assert!(s["variable_names"].get(name).is_some(), "{}", name);
    }
    let r = post_ok(&url, &json!({"do": "control", "id": "eafc.half", "mode": "on"}));
    assert_eq!(r["controls"]["eafc.half"]["on"], true);
    let r = post_ok(&url, &json!({"do": "control", "id": "eafc.half"}));
    assert_eq!(r["controls"]["eafc.half"]["on"], false);
    let r = post_ok(&url, &json!({"do": "engine", "action": "score", "side": "right", "value": 2}));
    assert_eq!(r["variables"]["right_score"], "2");
    post_ok(&url, &json!({"do": "engine", "action": "score", "side": "right", "value": 0}));
    let t = shell.ros.save_template(&sccbe::ros::starter_template("val", 3));
    shell.ros.apply(&json!({"team1": "A", "team2": "B", "best_of": 3}), &t["id"], &Value::Null);
    let r = post_ok(&url, &json!({"do": "ros_go", "index": 0}));
    assert_eq!(r["ros"]["current"], 0);
    let r = post_ok(&url, &json!({"do": "control", "id": "ros.next"}));
    assert_eq!(r["ros"]["current"], 1);
    assert_eq!(r["variables"]["ros_current"], r["ros"]["segments"][1]["title"]);
    let r = post_ok(&url, &json!({"do": "control", "id": "ros.prev"}));
    assert_eq!(r["ros"]["current"], 0);
    post_ok(&url, &json!({"do": "control", "id": "ros.reset"}));
    shell.ros.delete_template(&t["id"]);
    for bad in [json!({"do": "control", "id": "eafc.nope"}), json!({"do": "control", "id": "part.engine", "mode": "off"}),
                json!({"do": "nothing"}), json!({"do": "control", "id": "eafc.half", "mode": "maybe"})] {
        assert_eq!(post(&url, &bad).0, 400, "{}", bad);
    }
    assert_eq!(parts::by_key("engine").unwrap().status(), "on");
    let s = get_json(&format!("{}/api/companion", me));
    assert!(s["controls"].get("eafc.half").is_some());

    // switch a part off and on
    let state = post_ok(&format!("{}/api/part", me), &json!({"key": "eafc", "on": false}));
    assert_eq!(state["settings"]["parts"]["eafc"], false);
    let p = parts::by_key("eafc").unwrap();
    wait_for("the EA FC HUD to stop", 15, || p.status() == "off");
    assert_eq!(get(&format!("http://127.0.0.1:{}/control", eafc)).0, 0);
    post_ok(&format!("{}/api/part", me), &json!({"key": "eafc", "on": true}));
    wait_for("the EA FC HUD to start", 30, || p.status() == "on");
    assert_eq!(get(&format!("http://127.0.0.1:{}/control", eafc)).0, 200);

    shell.stop();
}
