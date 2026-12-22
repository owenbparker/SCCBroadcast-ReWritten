//! The Python tests that run a whole R6 HUD: test_r6.py (AppTests,
//! BoardMapTests) and test_camlinks.py (ServerTests, with the https twin).
//! Each HUD runs on free ports in its own temporary data folder, without
//! text recognition (on any PC).

use parking_lot::Mutex;
use scc_r6hud::app::HudApp;
use scc_r6hud::config::{Config, Dirs};
use scc_r6hud::mapbans;
use scc_r6hud::reader::Reader;
use scc_r6hud::scanner::{Hub, Scanner};
use scc_r6hud::{net, server};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::sync::Arc;

static PORTS: Mutex<()> = Mutex::new(());

/// A free port p with p + 1 free too (the https port). Ports come from a
/// counter (step 4) instead of the system's ephemeral picker: Windows hands
/// out ephemeral ports one after another, so a test running in parallel got
/// p + 1 for its own http port and the https bind failed (WinError 10048).
fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let _g = PORTS.lock();
    if NEXT.load(Ordering::Relaxed) == 0 {
        NEXT.store(30000 + (std::process::id() % 2000) as u16 * 10, Ordering::Relaxed);
    }
    loop {
        let p = NEXT.fetch_add(4, Ordering::Relaxed);
        if p > 45000 {
            NEXT.store(20000, Ordering::Relaxed);
            continue;
        }
        let a = TcpListener::bind(("0.0.0.0", p));
        if a.is_ok() && TcpListener::bind(("0.0.0.0", p + 1)).is_ok() {
            return p;
        }
    }
}

struct T {
    app: Arc<HudApp>,
    port: u16,
    _dir: tempfile::TempDir,
}

impl Drop for T {
    fn drop(&mut self) {
        self.app.stop();
    }
}

fn make(changes: Value, demo: bool, serve: bool) -> T {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port();
    let config = Arc::new(Config::open(&dir.path().join("config.json")));
    let mut c = json!({"http_port": port, "https_port": port + 1});
    for (k, v) in changes.as_object().unwrap() {
        c[k] = v.clone();
    }
    config.update(&c).unwrap();
    let dirs = Dirs::new(dir.path().to_path_buf(), Dirs::default_dirs().web);
    let log = scc_core::log::get("r6hud");
    let hub = Arc::new(Hub::new());
    let reader = Arc::new(Reader::with_ocr(log.clone(), None));
    let scanner = Scanner::with_reader(config.clone(), hub.clone(), demo, log.clone(), reader);
    let app = HudApp::build(config, dirs, log, hub, scanner);
    if serve {
        server::start(&app).unwrap();
    }
    T { app, port, _dir: dir }
}

fn url(t: &T, path: &str) -> String {
    format!("http://127.0.0.1:{}{}", t.port, path)
}

fn agent() -> &'static ureq::Agent {
    net::direct(true)
}

fn get_raw(u: &str) -> (u16, Vec<u8>) {
    let r = agent().get(u).call().unwrap();
    let status = r.status().as_u16();
    (status, r.into_body().with_config().limit(64 << 20).read_to_vec().unwrap())
}

fn get(t: &T, path: &str) -> Value {
    let (s, b) = get_raw(&url(t, path));
    assert_eq!(s, 200, "{path}: {}", String::from_utf8_lossy(&b));
    serde_json::from_slice(&b).unwrap()
}

fn post(t: &T, path: &str, body: Value) -> Value {
    let r = agent().post(&url(t, path)).header("Content-Type", "application/json").send(body.to_string().as_bytes()).unwrap();
    let status = r.status().as_u16();
    let b = r.into_body().with_config().limit(64 << 20).read_to_vec().unwrap();
    assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&b));
    serde_json::from_slice(&b).unwrap()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

// --- AppTests -----------------------------------------------------------------------

#[test]
fn observer_client() {
    // GFX Controller or Observer Client (shows the GFX PC's HUD over the game; reads nothing here).
    let t = make(json!({"https_port": 0}), false, true);
    for path in ["/start", "/observer"] {
        assert!(contains(&get_raw(&url(&t, path)).1, b"Observer"), "{path}");
    }
    let state = post(&t, "/api/role", json!({"role": "observer"}));
    assert_eq!(state["role"], "observer");
    assert!(t.app.scanner.paused());
    post(&t, "/api/config", json!({"changes": {"observer_url": "10.0.0.5"}}));
    assert_eq!(t.app.cfg()["observer_url"], "10.0.0.5");
    let check = |t: &T| get(t, &format!("/api/observer/check?url=127.0.0.1:{}", t.port));
    assert_eq!(check(&t)["ok"], false);
    post(&t, "/api/role", json!({"role": "gfx"}));
    assert!(!t.app.scanner.paused());
    assert_eq!(check(&t)["ok"], true);
    assert_eq!(scc_r6hud::overlay_window::gfx_base_url("10.0.0.5").unwrap(), "http://10.0.0.5:8786");
    post(&t, "/api/role", json!({"role": null}));
}

#[test]
fn pages() {
    let t = make(json!({"https_port": 0}), false, true);
    let bank = format!("/mapbans/maps/{}.jpg", mapbans::slug("Bank"));
    for path in ["/control", "/overlay", "/map-bans?bo=3", "/series-summary", "/api/summary", "/api/map-bans?bo=5", "/cams.js", "/camlinks.js", "/ops/ash.png", &bank] {
        let (s, b) = get_raw(&url(&t, path));
        assert_eq!(s, 200, "{path}");
        assert!(b.len() > 100, "{path}");
    }
    let v = get(&t, "/api/map-bans?bo=5");
    assert_eq!(v["format"], 5);
    assert_eq!(v["steps"].as_array().unwrap().len(), 9);
}

#[test]
fn a_won_map_goes_into_the_series() {
    let t = make(json!({"https_port": 0}), false, true);
    let p = mapbans::CURRENT_POOL;
    post(&t, "/api/match", json!({"changes": {"best_of": 3, "left": {"wins": 0}, "right": {"wins": 0}}}));
    let steps: Vec<Value> = p[..8].iter().enumerate().map(|(i, m)| json!({"map": m, "side": if i == 4 { "attack" } else { "" }})).collect();
    post(&t, "/api/config", json!({"changes": {"map_bans": {"bo3": {"steps": steps}}}}));
    post(&t, "/api/rounds", json!({"left": 0, "right": 0}));
    let d = post(&t, "/api/rounds", json!({"left": 3, "right": 4}));
    assert_eq!(d["game"]["map"], p[4]);
    assert_eq!(d["game"]["left_start"], "defence"); // (B, the right team, picked attack)
    assert_eq!(d["game"]["left_side"], "attack"); // round 8: swapped
    let d = post(&t, "/api/rounds", json!({"left": 3, "right": 7}));
    assert_eq!(d["config"]["match"]["right"]["wins"], 1);
    assert_eq!(d["config"]["map_bans"]["results"]["1"]["right"], 7);
    let d = post(&t, "/api/rounds", json!({"left": 3, "right": 8})); // (a correction: not counted twice)
    assert_eq!(d["config"]["match"]["right"]["wins"], 1);
    let d = post(&t, "/api/rounds", json!({"left": 0, "right": 0}));
    assert_eq!(d["game"]["map_n"], 2);
    assert_eq!(d["game"]["map"], p[5]);
}

#[test]
fn swap_sides_flips_picks() {
    let t = make(json!({"https_port": 0}), false, true);
    post(&t, "/api/config", json!({"changes": {"map_bans": {"picks": {"1": {"map": "Bank", "by": "left"}, "2": {"by": "decider"}}}}}));
    t.app.swap_sides().unwrap();
    let picks = t.app.cfg()["map_bans"]["picks"].clone();
    assert_eq!(picks["1"], json!({"map": "Bank", "by": "right"}));
    assert_eq!(picks["2"], json!({"by": "decider"}));
    t.app.swap_sides().unwrap();
    assert_eq!(t.app.cfg()["map_bans"]["picks"]["1"]["by"], "left");
}

#[test]
fn live_side_follows_the_spectated_player() {
    let t = make(json!({}), false, false);
    t.app.set_roster(json!({"left": {"members": [{"ign": "Nuers"}]}, "right": {"members": [{"ign": "Spoit"}]}}));
    t.app.hub.set_key("spec_name", json!("Spoit"));
    assert_eq!(t.app.live_side(None, None), "right");
    t.app.hub.set_key("spec_name", json!("nuers"));
    assert_eq!(t.app.live_side(None, None), "left");
    t.app.hub.set_key("spec_name", json!("nobody"));
    assert_eq!(t.app.live_side(None, None), "");
}

#[test]
fn event_text_never_taken_from_global() {
    let t = make(json!({"https_port": 0}), false, true);
    post(&t, "/api/config", json!({"path": "event", "value": "Grand Finals"}));
    let left = t.app.cfg()["match"]["left"]["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("A").to_string();
    let fetch = |_: &str| -> Result<Vec<u8>, String> { Ok(Vec::new()) };
    t.app.engine_apply_global(&json!({"event": "VALORANT", "best_of": 3, "left": {"name": left}}), &fetch, false).unwrap();
    assert_eq!(t.app.cfg()["event"], "Grand Finals");
}

#[test]
fn engine_fields() {
    let t = make(json!({}), false, false);
    let snap = t.app.engine_snapshot().unwrap();
    let f = snap.get("fields").unwrap_or(&snap);
    assert!(f.to_string().contains("left_rounds"));
}

// --- BoardMapTests ------------------------------------------------------------------

#[test]
fn board_goes_to_the_map_just_won() {
    let t = make(json!({}), false, false);
    assert_eq!(t.app.board_map(None).unwrap().0, 1);
    t.app.config.update(&json!({"game": {"left": 5, "right": 3}})).unwrap();
    assert_eq!(t.app.board_map(None).unwrap(), (1, 8));
    t.app.config.set("map_bans.results.1", json!({"left": 7, "right": 3, "winner": "left"})).unwrap();
    t.app.config.update(&json!({"game": {"left": 7, "right": 3, "recorded": true}})).unwrap();
    assert_eq!(t.app.board_map(None).unwrap(), (1, 10)); // (not map 2, now the one being played)
    assert_eq!(t.app.info().unwrap()["board"]["status"], "Off");
}

// --- test_camlinks.py ServerTests ---------------------------------------------------

#[test]
fn links_reach_the_overlay_and_https() {
    let t = make(json!({}), true, true);
    assert_eq!(get_raw(&url(&t, "/camlinks.js")).0, 200);
    let d = post(&t, "/api/config", json!({"path": "cams.links", "value": [{"name": "BigR3aL", "link": "vdo.ninja/?view=big"}]}));
    assert_eq!(d["links"][0]["link"], "https://vdo.ninja/?view=big");
    // The spectated player's cam is the one on air; one picked by hand wins.
    t.app.hub.set_key("spec_name", json!("bigr3al"));
    assert_eq!(t.app.live_cam(), "BigR3aL");
    t.app.hub.set_key("spec_name", json!("Someone"));
    assert_eq!(t.app.live_cam(), "");
    post(&t, "/api/config", json!({"path": "cams.live", "value": "BigR3aL"}));
    assert_eq!(t.app.live_cam(), "BigR3aL");
    let d = post(&t, "/api/config", json!({"path": "cams.hidden", "value": ["big"]}));
    assert_eq!(d["config"]["cams"]["hidden"], json!(["big"]));
    let r = agent().get(&url(&t, "/api/stream")).call().unwrap();
    let mut s = BufReader::new(r.into_body().into_reader());
    let msg: Value = loop {
        let mut line = String::new();
        assert!(s.read_line(&mut line).unwrap() > 0);
        if let Some(d) = line.strip_prefix("data:") {
            break serde_json::from_str(d.trim()).unwrap();
        }
    };
    assert_eq!(msg["links"][0]["link"], "https://vdo.ninja/?view=big");
    assert_eq!(msg["live"], "BigR3aL");
    // The https twin (for vMix / OBS on another PC).
    let (s, _) = get_raw(&format!("https://127.0.0.1:{}/overlay", t.port + 1));
    assert_eq!(s, 200);
}

#[test]
fn a_map_that_ends_goes_to_the_engine() {
    let t = make(json!({}), false, false);
    assert!(t.app.engine_snapshot().unwrap().get("game_end").is_none());
    t.app.read_score(6, 5);
    assert!(t.app.engine_snapshot().unwrap().get("game_end").is_none());
    t.app.read_score(7, 5);
    let end = t.app.engine_snapshot().unwrap()["game_end"].clone();
    assert_eq!((&end["winner"], &end["score"]), (&json!("left"), &json!({"left": 7, "right": 5})));
    t.app.read_score(0, 0); // (the next map: still the last one that ended)
    assert_eq!(t.app.engine_snapshot().unwrap()["game_end"]["key"], end["key"]);
}
