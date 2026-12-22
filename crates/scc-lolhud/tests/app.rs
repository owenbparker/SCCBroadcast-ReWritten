//! The Python tests that run a whole League HUD (apps/lolhud/tests):
//! test_discover.py, test_companion.py, test_draft.py (FearlessTests,
//! ApiTests), test_matchtime.py (test_sync_all_and_sync_gfx) and
//! test_cams.py (HttpsTests.test_cam_page_over_https). Each app runs on free
//! ports, in its own temporary data folder.

use parking_lot::Mutex;
use scc_core::http::{Req, Resp};
use scc_lolhud::app::HudApp;
use scc_lolhud::config::{web_dir, Config, Dirs};
use scc_lolhud::source::DemoSource;
use scc_lolhud::{draft, fearless, net, server};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

static PORTS: Mutex<()> = Mutex::new(());

/// A free port p with p + 2 free too (the https port). Ports come from a
/// counter (step 4) instead of the system's ephemeral picker: Windows
/// hands out ephemeral ports one after another, so a test running in parallel
/// got p + 2 for its own http port and https reached the wrong server.
fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let _g = PORTS.lock();
    if NEXT.load(Ordering::Relaxed) == 0 {
        NEXT.store(36000 + (std::process::id() % 400) as u16 * 10, Ordering::Relaxed);
    }
    loop {
        let p = NEXT.fetch_add(4, Ordering::Relaxed);
        if p > 60000 {
            NEXT.store(36000, Ordering::Relaxed);
            continue;
        }
        let a = TcpListener::bind(("0.0.0.0", p));
        if a.is_ok() && TcpListener::bind(("0.0.0.0", p + 2)).is_ok() {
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

fn make(changes: Value, demo: bool, serve: bool) -> T {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port();
    let config = Config::open(&dir.path().join("config.json"), dir.path()).unwrap();
    let mut c = json!({"http_port": port, "https_port": port + 2, "output_dir": dir.path().join("out").to_string_lossy()});
    for (k, v) in changes.as_object().unwrap() {
        c[k] = v.clone();
    }
    config.update(&c).unwrap();
    let dirs = Dirs::new(dir.path().to_path_buf(), web_dir());
    let (source, mode): (Option<Box<dyn scc_lolhud::source::Source>>, &str) =
        if demo { (Some(Box::new(DemoSource::new(8.0, 0.0, None))), "demo") } else { (None, "live") };
    let app = HudApp::new(config, dirs, source, mode);
    app.engine.stop();
    if serve {
        server::start(&app).unwrap();
    }
    T { app, port, dir }
}

fn url(t: &T, path: &str) -> String {
    format!("http://127.0.0.1:{}{}", t.port, path)
}

fn post(t: &T, path: &str, body: Value) -> Result<Value, net::NetErr> {
    net::post_json(&url(t, path), &body, 5.0)
}

fn get(t: &T, path: &str) -> Value {
    net::get_json(&url(t, path), 5.0).unwrap()
}

fn get_bytes(t: &T, path: &str) -> Vec<u8> {
    net::get(net::local_agent(), &url(t, path), &[], 5.0).unwrap()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

// --- test_discover.py ------------------------------------------------------------

#[test]
fn finds_the_gfx_hud_not_observers() {
    let t = make(json!({}), false, true);
    let is_gfx = |state: &Value| {
        state.get("detail").is_some() && state.get("app").and_then(|a| a.get("role")).and_then(Value::as_str) != Some("observer")
    };
    // "This PC" is 127.0.0.2: the HUD on 127.0.0.1 is on its network.
    let hits = scc_lolhud::discover::find_huds(t.port, &is_gfx, 0.35, Some(vec!["127.0.0.2".into()]));
    let ips: Vec<&str> = hits.iter().map(|h| h["ip"].as_str().unwrap()).collect();
    assert_eq!(ips, ["127.0.0.1"]);
    t.app.set_role(Some("observer")).unwrap();
    assert!(scc_lolhud::discover::find_huds(t.port, &is_gfx, 0.35, Some(vec!["127.0.0.2".into()])).is_empty());
}

// --- test_cams.py HttpsTests.test_cam_page_over_https --------------------------------

#[test]
fn cam_page_over_https() {
    let t = make(json!({}), false, true);
    let https = format!("https://127.0.0.1:{}/cam", t.port + 2);
    let page = net::get(net::local_agent(), &https, &[], 5.0).unwrap();
    assert!(contains(&page, b"SCC Player Cam"));
    assert_eq!(t.app.app_info(&t.app.cfg())["cam_url"], format!("https://localhost:{}/cam", t.port + 2));
    // The observer client finds it, to show the HUD over https.
    use scc_lolhud::overlay_window::secure_base;
    assert_eq!(secure_base(&format!("http://127.0.0.1:{}", t.port)), Some(format!("https://127.0.0.1:{}", t.port + 2)));
    let unused = free_port();
    assert_eq!(secure_base(&format!("http://127.0.0.1:{}", unused)), None);
}

// --- test_companion.py ---------------------------------------------------------------

#[test]
fn sponsor_upload_and_save() {
    use base64::Engine as _;
    let t = make(json!({}), true, true);
    let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nfake");
    let a = post(&t, "/api/sponsor", json!({"filename": "Acme Logo.png", "data": png})).unwrap()["path"].clone();
    let b = post(&t, "/api/sponsor", json!({"filename": "Acme Logo.png", "data": png})).unwrap()["path"].clone();
    assert_eq!((a.as_str().unwrap(), b.as_str().unwrap()), ("sponsors/Acme_Logo.png", "sponsors/Acme_Logo-2.png")); // never overwrites
    assert!(get_bytes(&t, &format!("/{}", a.as_str().unwrap())).starts_with(b"\x89PNG"));
    post(&t, "/api/sponsors", json!({"sponsors": [b, a, "sponsors/missing.png"], "seconds": 3})).unwrap();
    let bx = t.app.cfg()["sponsor_box"].clone();
    assert_eq!(bx["sponsors"], json!([b, a])); // unknown files dropped, order kept
    assert_eq!(bx["seconds"].as_f64(), Some(3.0));
    assert_eq!(bx["enabled"], true); // the rest of the box untouched
    assert!(post(&t, "/api/sponsor", json!({"filename": "evil.exe", "data": png})).is_err());
}

#[test]
fn global_pull_brings_the_engines_sponsors() {
    let t = make(json!({}), true, false);
    let files: HashMap<&str, &[u8]> = [
        ("http://e:8782/assets/sponsors/Intel%20logo.png", &b"\x89PNG\r\n\x1a\nintel"[..]),
        ("http://e:8782/assets/sponsors/Subway.png", &b"\x89PNG\r\n\x1a\nsub"[..]),
    ]
    .into_iter()
    .collect();
    let g = json!({"left": {"name": "SCC"}, "right": {},
                   "sponsors": [{"logo": "assets/sponsors/Intel logo.png", "secs": 10, "white": true,
                                 "logo_url": "http://e:8782/assets/sponsors/Intel%20logo.png"},
                                {"logo": "assets/sponsors/Subway.png", "secs": 6, "white": false,
                                 "logo_url": "http://e:8782/assets/sponsors/Subway.png"},
                                {"logo": "assets/sponsors/gone.png", "logo_url": "http://e:8782/gone.png"}]});
    let fetch = |u: &str| files.get(u).map(|b| b.to_vec()).ok_or_else(|| "404".to_string());
    let summary = t.app.engine_apply_global(&g, &fetch).unwrap();
    let bx = t.app.cfg()["sponsor_box"].clone();
    assert_eq!(bx["sponsors"], json!(["sponsors/engine-Intel_logo.png", "sponsors/engine-Subway.png"]));
    assert_eq!(bx["white"], json!(["sponsors/engine-Intel_logo.png"]));
    assert_eq!(bx["seconds"].as_f64(), Some(8.0));
    assert!(summary.contains("2 sponsor(s)"), "{}", summary);
    assert!(t.dir.path().join("sponsors/engine-Subway.png").is_file());
    // An engine without sponsors leaves the HUD's own alone.
    t.app.engine_apply_global(&json!({"left": {"name": "SCC"}}), &fetch).unwrap();
    assert_eq!(t.app.cfg()["sponsor_box"]["sponsors"].as_array().unwrap().len(), 2);
}

#[test]
fn module_lists_match_the_app() {
    // companion-module/src/definitions.js names the same settings and commands.
    use scc_lolhud::companion::{COMMANDS, STATES, TOGGLES, VALUES};
    let js = std::fs::read_to_string(scc_core::paths::resource_root().join("apps/lolhud/companion-module/src/definitions.js")).unwrap();
    let keys = TOGGLES.iter().map(|t| t.0).chain(STATES.iter().map(|s| s.0)).chain(VALUES.iter().map(|v| v.0)).chain(COMMANDS.iter().map(|c| c.0));
    for k in keys {
        assert!(js.contains(&format!("{}:", k)), "{}", k);
    }
}

#[test]
fn toggles_values_and_commands() {
    let t = make(json!({}), true, true);
    let call = |body: Option<Value>| match body {
        Some(b) => post(&t, "/api/companion", b),
        None => Ok(get(&t, "/api/companion")),
    };
    let s = call(None).unwrap();
    assert_eq!(s["toggles"]["timer_baron"], true);
    assert_eq!(s["toggles"]["cams_director"], false);
    let s = call(Some(json!({"action": "toggle", "id": "timer_baron"}))).unwrap();
    assert_eq!(s["toggles"]["timer_baron"], false);
    assert_eq!(t.app.cfg()["objective_timers"]["baron"], false);
    assert_eq!(t.app.cfg()["objective_timers"]["dragon"], true); // the others untouched
    call(Some(json!({"action": "on", "id": "cams_director"}))).unwrap();
    assert_eq!(t.app.cfg()["cams"]["director"], true);
    assert_eq!(t.app.cfg()["cams"]["enabled"], true);
    let s = call(Some(json!({"action": "adjust", "id": "bg_speed", "value": -0.25}))).unwrap();
    assert!((s["values"]["bg_speed"].as_f64().unwrap() - 0.75).abs() < 1e-9);
    let s = call(Some(json!({"action": "set", "id": "bg_brightness", "value": 9}))).unwrap();
    assert!((s["values"]["bg_brightness"].as_f64().unwrap() - 2.5).abs() < 1e-9); // kept in range
    assert_eq!(s["variables"]["bg_brightness"], "250%");
    let s = call(Some(json!({"action": "adjust", "id": "timers_auto_count", "value": 5}))).unwrap();
    assert_eq!(t.app.cfg()["objective_timers_auto_count"], 3);
    assert_eq!(s["variables"]["timers_auto_count"], "3");
    call(Some(json!({"action": "run", "id": "preview_fb_right"}))).unwrap();
    assert_eq!(t.app.preview.lock()["side"], "right");
    let e = call(Some(json!({"action": "run", "id": "sync_gfx"}))).unwrap_err(); // observer only
    assert_eq!(e.code(), Some(400));
    assert!(call(Some(json!({"action": "toggle", "id": "nope"}))).is_err());
}

// --- test_draft.py FearlessTests, ApiTests ---------------------------------------

/// A draft with all ten picks in (champion ids, top to support).
fn finished(blue: [i64; 5], red: [i64; 5]) -> Value {
    let side = |ids: [i64; 5]| {
        json!({"picks": ids.iter().map(|c| json!({"champion": c, "active": false})).collect::<Vec<_>>(), "bans": [], "active": false})
    };
    json!({"active": true, "phase": "", "blue": side(blue), "red": side(red)})
}

#[test]
fn finished_drafts_are_kept_by_team() {
    let t = make(json!({"left": {"tricode": "SCC", "wins": 0}, "right": {"tricode": "GMU", "wins": 0}}), true, false);
    let app = &t.app;
    let champs: Map<String, Value> = (1..40).map(|i| (i.to_string(), json!({"id": format!("C{}", i), "name": format!("Champ {}", i)}))).collect();
    // (the test's own champion list: the app's Data Dragon may refresh meanwhile)
    let champion = |c: &Value| champs.get(&c.to_string()).cloned();
    let games = || app.cfg()["fearless"]["games"].clone();
    // Game 1: SCC blue. Not finished yet, then finished, then the lobby closes.
    let mut half = finished([1, 2, 3, 4, 5], [6, 7, 8, 9, 10]);
    half["red"]["picks"][4] = json!({"champion": 0, "active": true});
    app.push_draft(Some(&half), "this PC");
    app.push_draft(None, "this PC");
    assert_eq!(games(), json!([])); // unfinished: not kept
    app.push_draft(Some(&finished([1, 2, 3, 4, 5], [6, 7, 8, 9, 10])), "this PC");
    assert_eq!(app.app_info(&app.cfg())["draft"]["fearless"]["finished"], true);
    app.push_draft(None, "this PC");
    app.push_draft(None, "this PC"); // (once)
    assert_eq!(games(), json!([{"teams": {"SCC": [1, 2, 3, 4, 5], "GMU": [6, 7, 8, 9, 10]}}]));
    // Game 2: SCC on red. Each side's row is its own team's earlier picks.
    app.config.update(&json!({"left": {"wins": 1}, "swap_sides": true})).unwrap();
    app.push_draft(Some(&finished([11, 12, 13, 14, 15], [16, 17, 18, 19, 20])), "observer");
    let view = fearless::view(Some(&games()), &app.cfg(), &champion, false);
    assert_eq!(view["games"], 1);
    assert_eq!(view["blue"][0][0]["name"], "Champ 6"); // GMU (blue now) played 6 top
    assert_eq!(view["red"][4][0]["name"], "Champ 5"); // SCC's support
    app.push_draft(None, "observer");
    assert_eq!(games().as_array().unwrap().len(), 2);
    assert_eq!(games()[1]["teams"]["SCC"], json!([16, 17, 18, 19, 20]));
    // The demo draft isn't kept; back to 0-0 starts a new series.
    app.push_draft(Some(&finished([21, 22, 23, 24, 25], [26, 27, 28, 29, 30])), "demo");
    app.push_draft(None, "demo");
    assert_eq!(games().as_array().unwrap().len(), 2);
    let before = app.cfg();
    app.config.update(&json!({"left": {"wins": 0}})).unwrap();
    app.series_check(&before);
    assert_eq!(games(), json!([]));
    // Shown in the draft from game 2; the demo shows a sample.
    let none = |_: &Value| None;
    assert_eq!(fearless::view(Some(&json!([])), &app.cfg(), &none, true)["games"], 2);
    assert_eq!(fearless::view(Some(&json!([])), &app.cfg(), &none, true)["sample"], true);
    assert_eq!(fearless::view(Some(&json!([])), &app.cfg(), &none, false)["games"], 0);
}

fn demo_points() -> Vec<Value> {
    let text = std::fs::read_to_string(web_dir().join("draft/demo-draft.json")).unwrap();
    let v = scc_core::pyjson::loads(&text).unwrap();
    v["dataPoints"].as_array().unwrap().iter().filter(|p| p.get("session").map(scc_core::pyjson::truthy).unwrap_or(false)).cloned().collect()
}

#[test]
fn ingest_and_overlay_state() {
    let t = make(json!({"draft": {"delay_on": false, "coach_left": "Coach L"}}), true, true);
    {
        let mut dd = t.app.ddragon.dd.write();
        dd.champions.insert("266".into(), json!({"id": "Aatrox", "name": "Aatrox"}));
        dd.champions.insert("96".into(), json!({"id": "KogMaw", "name": "Kog'Maw"}));
    }
    let d = draft::convert_session(&demo_points()[20]["session"], &HashMap::new(), None);
    post(&t, "/api/draft/ingest", json!({"draft": d})).unwrap();
    let s = get(&t, "/api/draft");
    assert_eq!(s["draft"]["active"], true);
    assert_eq!(s["draft"]["blue"]["bans"][0]["champion"]["name"], "Aatrox");
    assert!(s["draft"]["blue"]["picks"][0]["champion"]["loading"].as_str().unwrap().contains("/img/champion/loading/KogMaw_0.jpg"));
    assert_eq!(s["teams"]["blue"]["coach"], "Coach L");
    assert_eq!(s["logo"], "assets/logos/scc.png"); // no tournament logo yet
    assert_eq!(s["teams"]["blue"]["logo_adjust"], json!({"scale": 1, "x": 0, "y": 0}));
    assert_eq!(s["teams"]["blue"]["name"], t.app.cfg()["left"]["name"]);
    assert_eq!(s["fonts"]["kill"]["family"], "Inter"); // the HUD's fonts
    assert_eq!(s["fonts"]["short"]["family"], "Heathergreen");
    assert_eq!(s["show"]["champ_names"], true);
    assert_eq!(s["bg"]["on"], true);
    assert!(s["bg"]["video"].as_str().unwrap().ends_with("bg_loop.mp4"));
    t.app.config.update(&json!({"draft": {"bg_video": "", "bg_speed": 0.5}})).unwrap();
    let bg = get(&t, "/api/draft")["bg"].clone();
    assert_eq!((bg["on"].clone(), bg["speed"].clone()), (json!(false), json!(0.5))); // removed; its own settings
    assert!(contains(&get_bytes(&t, "/draft"), b"const LAYOUT = \"scc27\"")); // the SCC 2027 look by default
    let info = t.app.app_info(&t.app.cfg());
    assert_eq!(info["draft"]["source"], "observer");
    let layouts: Vec<&str> = info["draft"]["layouts"].as_array().unwrap().iter().map(|l| l["id"].as_str().unwrap()).collect();
    assert_eq!(layouts, ["europe", "lec", "scc27"]);
    assert_eq!(s["fearless"]["games"], 0); // game 1: nothing earlier
    t.app.config.update(&json!({"draft": {"layout": "lec"}})).unwrap();
    assert!(contains(&get_bytes(&t, "/draft"), b"const LAYOUT = \"lec\"")); // the chosen look
    assert!(contains(&get_bytes(&t, "/draft?layout=europe"), b"europe.css"));
}

// --- test_matchtime.py test_sync_all_and_sync_gfx ----------------------------------

struct FakeGame {
    time: f64,
    at: Instant,
    seeks: Vec<f64>,
}

/// A League client's Replay API: /replay/playback, playing at 1x.
fn fake_league() -> (scc_core::http::Server, Arc<Mutex<FakeGame>>) {
    let game = Arc::new(Mutex::new(FakeGame { time: 0.0, at: Instant::now(), seeks: Vec::new() }));
    let g = game.clone();
    let handler = Arc::new(move |req: Req| -> Resp {
        let mut g = g.lock();
        if req.method == "POST" {
            let body = if req.body.is_empty() { json!({}) } else { req.json().unwrap_or(json!({})) };
            if let Some(t) = body.get("time").and_then(Value::as_f64) {
                g.time = t;
                g.at = Instant::now();
                g.seeks.push(t);
            }
        }
        let now = g.time + g.at.elapsed().as_secs_f64();
        let status = if req.path == "/replay/playback" { 200 } else { 404 };
        Resp::json_status(&json!({"time": now, "paused": false, "speed": 1.0}), status)
    });
    (scc_core::http::serve("127.0.0.1", 0, handler).unwrap(), game)
}

#[test]
fn sync_all_and_sync_gfx() {
    let (gfx_league, gfx_game) = fake_league();
    let (obs_league, obs_game) = fake_league();
    gfx_game.lock().time = 263.0;
    obs_game.lock().time = 250.0;
    let gfx = make(json!({"api_url": format!("http://127.0.0.1:{}/liveclientdata/allgamedata", gfx_league.port)}), false, true);
    let obs = make(
        json!({"api_url": format!("http://127.0.0.1:{}/liveclientdata/allgamedata", obs_league.port),
               "observer_url": format!("http://127.0.0.1:{}/overlay", gfx.port)}),
        false,
        true,
    );
    gfx.app.set_role(Some("gfx")).unwrap();
    obs.app.set_role(Some("observer")).unwrap();
    std::thread::sleep(Duration::from_millis(800)); // the observer finds the GFX PC
    // From the observer: every client to 0:00.
    obs.app.sync_all().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while obs_game.lock().seeks.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(gfx_game.lock().seeks, [0.0]);
    let seeks = obs_game.lock().seeks.clone();
    assert_eq!(seeks.len(), 1);
    assert!(seeks[0] < 1.0, "{:?}", seeks); // 0:00 plus the moment it took to arrive
    // The observer's game is at ~0:05; the GFX PC goes half a second ahead of it.
    {
        let mut g = obs_game.lock();
        g.time = 5.0;
        g.at = Instant::now();
    }
    obs.app.sync_gfx_to_me().unwrap();
    let last = *gfx_game.lock().seeks.last().unwrap();
    assert!((last - 5.5).abs() <= 0.2, "{}", last);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(obs_game.lock().seeks.len(), 1); // "Sync GFX" leaves the observers alone
}

// --- A game that ends, for the GFX Engine to save ----------------------------------

/// A live game that a test plays.
struct Played(Arc<Mutex<Option<Value>>>);

impl scc_lolhud::source::Source for Played {
    fn fetch(&mut self) -> Option<Value> {
        self.0.lock().clone()
    }
    fn last_error(&self) -> Option<String> {
        None
    }
}

#[test]
fn a_game_that_ends_goes_to_the_engine() {
    use scc_lolhud::source::Source;
    let dir = tempfile::tempdir().unwrap();
    let config = Config::open(&dir.path().join("config.json"), dir.path()).unwrap();
    let game = Arc::new(Mutex::new(None));
    let app = HudApp::new(config, Dirs::new(dir.path().to_path_buf(), web_dir()), Some(Box::new(Played(game.clone()))), "live");
    app.engine.stop();
    let mut raw = DemoSource::new(1.0, 1200.0, Some(1)).fetch().unwrap();
    let mut play = |clock: f64, over: bool| {
        raw["gameData"]["gameTime"] = json!(clock);
        raw["events"]["Events"] = if over { json!([{"EventID": 1, "EventName": "GameEnd", "EventTime": clock}]) } else { json!([]) };
        *game.lock() = Some(raw.clone());
        app.refresh(true);
    };
    let end = || app.engine_snapshot().get("game_end").cloned();
    play(300.0, false);
    *game.lock() = None; // the client's gone for a moment, early in the game: not over
    app.refresh(true);
    assert!(end().is_none());
    play(1200.0, false);
    assert!(end().is_none());
    play(1210.0, true);
    *game.lock() = None;
    app.refresh(true);
    let first = end().unwrap();
    assert!(!first["fields"]["P1 NAME"].as_str().unwrap().is_empty());
    assert!(first["fields"]["KILLS LEFT"].is_i64());
}
