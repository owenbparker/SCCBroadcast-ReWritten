//! The Python tests that run a whole Rocket League HUD (apps/rlhud/tests/
//! test_rl.py): ServerTests, EngineLinkTests,
//! LookAndCamTests.test_spectated_fields_and_cam and SwapColourTests. Each
//! app runs on free ports, in its own temporary data folder.

use parking_lot::Mutex;
use scc_core::http::{Req, Resp};
use scc_rlhud::app::HudApp;
use scc_rlhud::config::{builtin_stinger_dir, web_dir, Config, Dirs};
use scc_rlhud::{replaystinger, server};
use scc_shared::enginelink::agent;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

static PORTS: Mutex<()> = Mutex::new(());

/// A free port p with p + 10 free too (the https port). Ports come from a
/// counter (step 12) instead of the system's ephemeral picker: Windows
/// hands out ephemeral ports one after another, so a test running in parallel
/// got p + 10 for its own http port and https reached the wrong server.
fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let _g = PORTS.lock();
    if NEXT.load(Ordering::Relaxed) == 0 {
        NEXT.store(40000 + (std::process::id() % 400) as u16 * 10, Ordering::Relaxed);
    }
    loop {
        let p = NEXT.fetch_add(12, Ordering::Relaxed);
        if p > 60000 {
            NEXT.store(40000, Ordering::Relaxed);
            continue;
        }
        let a = TcpListener::bind(("0.0.0.0", p));
        if a.is_ok() && TcpListener::bind(("0.0.0.0", p + 10)).is_ok() {
            return p;
        }
    }
}

struct T {
    app: Arc<HudApp>,
    port: u16,
    dir: tempfile::TempDir,
}

impl Drop for T {
    fn drop(&mut self) {
        self.app.stop();
    }
}

fn make(serve: bool) -> T {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port();
    let config = Config::open(&dir.path().join("config.json"));
    config.update(&json!({"http_port": port})).unwrap();
    let dirs = Dirs::new(dir.path().to_path_buf(), web_dir(), builtin_stinger_dir());
    let app = HudApp::new(config, dirs, false);
    if serve {
        server::start(&app).unwrap();
    }
    T { app, port, dir }
}

const UPDATE: &str = r#"{
    "MatchGuid": "X", "Players": [
        {"Name": "ATOMIC", "Shortcut": 4, "TeamNum": 1, "Goals": 1, "Shots": 2, "Assists": 0, "Saves": 1, "Demos": 0, "Boost": 45},
        {"Name": "DRALII", "Shortcut": 1, "TeamNum": 0, "Goals": 0, "Shots": 1, "Assists": 1, "Saves": 0, "Demos": 2, "Boost": 100}],
    "Game": {"Teams": [{"Name": "BLUE", "TeamNum": 0, "Score": 4, "ColorPrimary": "1873FF"},
                       {"Name": "ORANGE", "TeamNum": 1, "Score": 1, "ColorPrimary": "C26418"}],
             "TimeSeconds": 74, "bOvertime": false, "bReplay": false, "bHasTarget": true,
             "Target": {"Name": "ATOMIC", "Shortcut": 4, "TeamNum": 1}, "Ball": {"Speed": 1000}, "Arena": "Stadium_P"}}"#;

fn update() -> Value {
    serde_json::from_str(UPDATE).unwrap()
}

/// (status, body) of a GET.
fn get(t: &T, path: &str) -> (u16, Vec<u8>) {
    let r = agent().get(&format!("http://127.0.0.1:{}{}", t.port, path)).call().unwrap();
    let code = r.status().as_u16();
    (code, r.into_body().with_config().limit(1 << 28).read_to_vec().unwrap())
}

fn page(t: &T, path: &str) -> String {
    String::from_utf8(get(t, path).1).unwrap()
}

/// (status, JSON reply) of a POST.
fn post_raw(t: &T, path: &str, body: &[u8], ctype: &str) -> (u16, Value) {
    let r = agent()
        .post(&format!("http://127.0.0.1:{}{}", t.port, path))
        .header("Content-Type", ctype)
        .send(body)
        .unwrap();
    let code = r.status().as_u16();
    let data = r.into_body().read_to_vec().unwrap();
    (code, serde_json::from_slice(&data).unwrap_or(Value::Null))
}

fn post(t: &T, path: &str, body: Value) -> Value {
    let (code, v) = post_raw(t, path, body.to_string().as_bytes(), "application/json");
    assert_eq!(code, 200, "{} {}", path, v);
    v
}

fn post_code(t: &T, path: &str, body: Value) -> u16 {
    post_raw(t, path, body.to_string().as_bytes(), "application/json").0
}

#[test]
fn pages_stream_and_ingest() {
    let t = make(true);
    for path in [
        "/start", "/control", "/observer", "/overlay", "/overlay-classic", "/spectated-cam", "/look-live.js",
        "/update.js", "/enginelink.js", "/fonts/Saira-ExtraBoldItalic.ttf", "/overlay-gerrit2026",
        "/fonts/Barlow-700-italic.woff2", "/designs/gerrit2026/bar.png", "/designs/gerrit2026/goal.png",
        "/designs/gerrit2026/assist.png", "/designs/gerrit2026/ball.png",
    ] {
        assert_eq!(get(&t, path).0, 200, "{}", path);
    }
    // The HUD design: Gerrit 2026 at /overlay once picked (and the classic one back).
    assert!(!page(&t, "/overlay").contains("Gerrit 2026"));
    post(&t, "/api/config", json!({"design": "gerrit2026"}));
    assert!(page(&t, "/overlay").contains("Gerrit 2026"));
    assert!(page(&t, "/overlay-gerrit2026").contains("Gerrit 2026"));
    assert!(!page(&t, "/overlay-classic").contains("Gerrit 2026"));
    post(&t, "/api/config", json!({"design": "classic"}));
    assert!(!page(&t, "/overlay").contains("Gerrit 2026"));
    // NEW GERRIT: its page, fonts and replay stinger (upload, cut, preview, remove).
    for path in ["/overlay-newgerrit", "/fonts/Rubik-600.woff2", "/fonts/Rubik-700.woff2", "/fonts/Rubik-600-italic.woff2", "/designs/newgerrit/sponsor-bg.jpg"] {
        assert_eq!(get(&t, path).0, 200, "{}", path);
    }
    post(&t, "/api/config", json!({"design": "newgerrit"}));
    assert!(page(&t, "/overlay").contains("NEW GERRIT"));
    // Player cams during the replay: on by default, a Control toggle.
    let show = |k: &str| t.app.config.get()["show"][k].clone();
    assert_eq!(show("replay_cams"), true);
    assert!(page(&t, "/overlay-newgerrit").contains("replay_cams"));
    assert!(page(&t, "/control").contains("data-show=\"replay_cams\""));
    post(&t, "/api/config", json!({"show": {"replay_cams": false}}));
    assert_eq!(show("replay_cams"), false);
    assert_eq!(show("players"), true);
    post(&t, "/api/config", json!({"show": {"replay_cams": true}}));
    // ...and when the goal goes in: both off = no cams on the replay screen.
    assert_eq!(show("goal_cams"), true);
    assert!(page(&t, "/overlay-newgerrit").contains("goal_cams"));
    assert!(page(&t, "/control").contains("data-show=\"goal_cams\""));
    post(&t, "/api/config", json!({"show": {"goal_cams": false}}));
    assert_eq!(show("goal_cams"), false);
    assert_eq!(show("replay_cams"), true);
    post(&t, "/api/config", json!({"show": {"goal_cams": true}}));
    // By default: the engine's "Replay stinger", else the built-in SCC one (no engine here).
    let st = || t.app.overlay_state()["config"]["replay_stinger"].clone();
    let s = st();
    assert_eq!((s["from"].clone(), s["src"].clone(), s["cut"].clone()), (json!("builtin"), json!("builtin-stinger/SCC_Replay.webm"), json!(653)));
    assert_eq!(get(&t, "/builtin-stinger/SCC_Replay.webm").0, 200);
    let upload = |name: &str, blob: &[u8]| post_raw(&t, &format!("/api/stinger/upload?name={}", scc_core::util::quote(name)), blob, "application/octet-stream");
    assert_ne!(upload("x.gif", b"GIF89a").0, 200);
    // Your own (an optional override).
    assert_eq!(upload("SCC Replay!.webm", b"\x1aE\xdf\xa3 not really a webm").0, 200);
    let s = st();
    assert_eq!((s["from"].clone(), s["src"].clone()), (json!("upload"), json!("stingers/SCC Replay.webm")));
    assert!(t.dir.path().join("stingers").join("SCC Replay.webm").is_file());
    assert_eq!(&get(&t, "/stingers/SCC%20Replay.webm").1[..4], b"\x1aE\xdf\xa3");
    post(&t, "/api/config", json!({"replay_stinger": {"cut": 600}}));
    assert_eq!(st()["cut"], 600);
    post(&t, "/api/stinger/preview", json!({"team": 1}));
    assert_eq!(t.app.overlay_state()["preview"]["team"], 1);
    post(&t, "/api/stinger/remove", json!({})); // (back to the engine's / the built-in one)
    assert_eq!(st()["from"], "builtin");
    // The engine's: its transition named "Replay stinger".
    let pick = |v: Value| replaystinger::pick_replay(&v).map(|p| p["src"].clone());
    assert_eq!(pick(json!([{"type": "stinger", "name": "SCC stinger", "src": "a.webm"}, {"type": "stinger", "name": "Replay stinger", "src": "b.webm"}])), Some(json!("b.webm")));
    assert_eq!(pick(json!([{"type": "stinger", "name": "My replay", "src": "c.webm"}])), Some(json!("c.webm")));
    assert_eq!(pick(json!([{"type": "fade", "name": "Replay stinger"}])), None);
    post(&t, "/api/config", json!({"design": "classic"}));
    // An observer PC sends the game.
    post(&t, "/api/ingest", json!({"messages": [["UpdateState", update()]]}));
    let state: Value = serde_json::from_slice(&get(&t, "/api/state").1).unwrap();
    assert_eq!(state["game"]["target"]["name"], "ATOMIC");
    assert_eq!(state["app"]["source"], "observer");
    {
        let r = agent().get(&format!("http://127.0.0.1:{}/api/stream", t.port)).call().unwrap();
        let mut lines = BufReader::new(r.into_body().into_reader());
        let mut line = String::new();
        while !line.starts_with("data:") {
            line.clear();
            assert!(lines.read_line(&mut line).unwrap() > 0);
        }
        let msg: Value = serde_json::from_str(&line[5..]).unwrap();
        assert_eq!(msg["game"]["clock"], 74);
        assert_eq!(msg["config"]["best_of"], 7);
    }
    post(&t, "/api/config", json!({"left": {"name": "SAINTS"}, "names": {"ATOMIC": "Atomic!"}}));
    let c = t.app.config.get();
    assert_eq!((c["left"]["name"].clone(), c["left"]["tricode"].clone()), (json!("SAINTS"), json!("FLCN")));
    let c = post(&t, "/api/swap", json!({}))["config"].clone();
    assert_eq!(
        (c["left"]["name"].clone(), c["left"]["wins"].clone(), c["right"]["name"].clone(), c["right"]["tricode"].clone()),
        (json!("NRG"), json!(1), json!("SAINTS"), json!("FLCN"))
    );
    // side colours stay with the side
    assert_eq!((c["left"]["color"].clone(), c["right"]["color"].clone()), (json!("#1BA9F5"), json!("#F26522")));
    post(&t, "/api/swap", json!({}));
    post(&t, "/api/demo", json!({"on": true}));
    std::thread::sleep(Duration::from_millis(500));
    let state: Value = serde_json::from_slice(&get(&t, "/api/state").1).unwrap();
    assert_eq!(state["app"]["source"], "demo");
    assert_eq!(state["game"]["players"].as_array().unwrap().len(), 6);
    assert_ne!(post_code(&t, "/api/role", json!({"role": "nobody"})), 200);
    let engine: Value = serde_json::from_slice(&get(&t, "/api/engine").1).unwrap();
    assert_eq!((engine["source"].clone(), engine["connected"].clone()), (json!("Rocket League HUD"), json!(false)));
    assert_eq!(post_code(&t, "/api/engine/nothing", json!({})), 404);
    assert_eq!(post_code(&t, "/api/engine/use-global", json!({})), 400);
}

#[test]
fn sends_to_and_takes_from_a_gfx_engine() {
    let ingests: Arc<Mutex<Vec<Value>>> = Arc::default();
    let global_posts: Arc<Mutex<Vec<Value>>> = Arc::default();
    // (the engine's Global colours)
    let colours = Arc::new(Mutex::new(json!({"left": "#0b6b3a", "right": "#b8191c"})));
    let mut logo = b"\x89PNG\r\n\x1a\n".to_vec();
    logo.extend([b'0'; 32]);
    let engine_port = free_port();
    let (ing, gp, col, lg) = (ingests.clone(), global_posts.clone(), colours.clone(), logo.clone());
    let handler = move |req: Req| -> Resp {
        let base = format!("http://127.0.0.1:{}", engine_port);
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/hello") => Resp::json(&json!({"app": "scc-gfx-engine", "name": "Test"})),
            ("GET", "/api/global") => {
                let c = col.lock();
                Resp::json(&json!({"global": {"left": {"name": "KARMINE CORP", "short": "KC", "logo_url": format!("{}/logo.png", base), "color": c["left"]},
                                              "right": {"name": "VITALITY", "short": "VIT", "color": c["right"]}}}))
            }
            ("GET", "/logo.png") => Resp::send(lg.clone(), "image/png", 200),
            ("POST", "/api/ingest") => {
                ing.lock().push(req.json().unwrap_or(json!({})));
                Resp::json(&json!({"ok": true, "global": {}}))
            }
            ("POST", "/api/global") => {
                let body = req.json().unwrap_or(json!({}));
                let mut c = col.lock();
                for (side, t) in body["global"].as_object().cloned().unwrap_or_default() {
                    if let Some(s) = t.get("color").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        c[side.as_str()] = json!(s);
                    }
                }
                gp.lock().push(body["global"].clone());
                Resp::json(&json!({"global": {}}))
            }
            _ => Resp::error("Not Found", 404),
        }
    };
    let server = scc_core::http::serve("127.0.0.1", engine_port, Arc::new(handler)).unwrap();
    let t = make(false);
    let app = &t.app;
    app.state.apply("UpdateState", &update(), None).unwrap();
    app.engine.connect(&format!("http://127.0.0.1:{}", engine_port), None).unwrap();
    let full = |b: &Value| scc_core::pyjson::truthy(&b["series"]) && scc_core::pyjson::truthy(&b["fields"]);
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline && !ingests.lock().iter().any(full) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let sent = ingests.lock().iter().find(|b| full(b)).cloned().expect("a full ingest");
    assert_eq!((sent["source"].clone(), sent["game"].clone()), (json!("Rocket League HUD"), json!("rl")));
    assert_eq!(sent["series"]["left"], json!({"score": 2})); // (never its teams: Global has those)
    assert_eq!(sent["series"]["best_of"], 7);
    assert_eq!(sent["fields"]["left_goals"], 4);
    assert_eq!(sent["fields"]["right_p1_name"], "ATOMIC");
    assert_eq!(sent["fields"]["clock"], "1:14");
    assert_eq!(app.config.get()["gfx_engine"]["connected"], true);

    let reply = app.engine.use_global().unwrap();
    assert!(reply["summary"].as_str().unwrap().contains("KARMINE CORP"));
    let c = app.config.get();
    assert_eq!((c["left"]["name"].clone(), c["left"]["tricode"].clone()), (json!("KARMINE CORP"), json!("KC")));
    assert_eq!((c["right"]["name"].clone(), c["right"]["tricode"].clone()), (json!("VITALITY"), json!("VIT")));
    assert_eq!(c["left"]["logo"], "logos/engine-KC.png");
    assert_eq!(std::fs::read(t.dir.path().join("logos").join("engine-KC.png")).unwrap(), logo);

    // Colours: the RL HUD's Colour boxes and Global's team colours are kept
    // apart. Taking Global in leaves the boxes alone...
    assert_eq!((c["left"]["color"].clone(), c["right"]["color"].clone()), (json!("#1BA9F5"), json!("#F26522")));
    // ...a box changed here never goes to Global...
    app.config.update(&json!({"left": {"color": "#ff0000"}})).unwrap();
    app.swap_sides(true); // (a swap moves Global's teams, colours and all, but sends no RL colour)
    std::thread::sleep(Duration::from_millis(500));
    let posted = Value::Array(global_posts.lock().clone()).to_string().to_uppercase();
    assert!(!posted.contains("#FF0000"));
    assert!(!posted.contains("#1BA9F5"));
    assert!(!posted.contains("#F26522"));
    // ...and a colour changed on the engine stays out of the boxes.
    colours.lock()["right"] = json!("#00ff00");
    app.engine.use_global().unwrap();
    let c = app.config.get();
    assert_ne!(c["left"]["color"], "#00ff00");
    assert_ne!(c["right"]["color"], "#00ff00");
    drop(t);
    server.stop();
}

#[test]
fn spectated_fields_and_cam() {
    let t = make(false);
    let app = &t.app;
    app.state.apply("UpdateState", &update(), None).unwrap();
    let f = app.engine_snapshot(false, None)["fields"].clone();
    assert_eq!(
        (f["target"].clone(), f["target_side"].clone(), f["target_goals"].clone(), f["target_boost"].clone(), f["target_has_cam"].clone()),
        (json!("ATOMIC"), json!("right"), json!(1), json!(45), json!(""))
    );
    assert_eq!(
        (f["right_p1_spectated"].clone(), f["left_p1_spectated"].clone(), f["left_p1_here"].clone(), f["left_p2_here"].clone()),
        (json!(1), json!(""), json!(1), json!(""))
    );
    app.config.update(&json!({"cams": {"links": [{"name": "atomic", "link": "https://vdo.ninja/?view=x"}]}})).unwrap();
    let f = app.engine_snapshot(true, None)["fields"].clone();
    assert_eq!((f["target_has_cam"].clone(), f["target_cam"].clone()), (json!(1), json!("/spectated-cam")));
    let game = app.state.snapshot(None);
    let cfg = app.cfg();
    let players = app.cam_players(&game, &cfg);
    let cams = app.cams_state(&players, &cfg);
    assert_eq!(app.target_cam(&game, &players, &cams)["link"], "https://vdo.ninja/?view=x");
    app.config.update(&json!({"cams": {"on": false}})).unwrap();
    assert_eq!(app.engine_snapshot(false, None)["fields"]["target_has_cam"], "");
}

#[test]
fn side_colour_stays_with_side_own_colour_goes_with_team() {
    let t = make(false);
    t.app.swap_sides(false);
    let c = t.app.config.get();
    assert_eq!((c["left"]["color"].clone(), c["right"]["color"].clone()), (json!("#1BA9F5"), json!("#F26522")));
    t.app.config.update(&json!({"left": {"color": "#ff0000"}})).unwrap();
    t.app.swap_sides(false);
    let c = t.app.config.get();
    assert_eq!((c["left"]["color"].clone(), c["right"]["color"].clone()), (json!("#1BA9F5"), json!("#ff0000")));
}

#[test]
fn a_match_that_ends_goes_to_the_engine() {
    let t = make(false);
    let app = &t.app;
    app.state.apply("UpdateState", &update(), None).unwrap();
    assert!(app.engine_snapshot(false, None).get("game_end").is_none());
    app.state.apply("MatchEnded", &json!({"MatchGuid": "X", "WinnerTeamNum": 0}), None).unwrap();
    let end = app.engine_snapshot(false, None)["game_end"].clone();
    assert_eq!((&end["key"], &end["winner"], &end["score"]), (&json!("X"), &json!("left"), &json!({"left": 4, "right": 1})));
    assert_eq!(end["fields"]["right_p1_goals"], 1);
}
