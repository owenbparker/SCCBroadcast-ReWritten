//! The Python tests that run a whole CoD HUD: test_cod.py
//! (ObserverClientTests, CamNamesTests, ServerTests, EngineLinkTests),
//! test_mapbans.py (RouteTests) and test_camlinks.py (ServerTests, with the
//! https twin). Each HUD runs on free ports in its own temporary data
//! folder, with the demo's names (no text recognition, on any PC).

mod common;

use base64::Engine as _;
use parking_lot::Mutex;
use scc_codhud::app::HudApp;
use scc_codhud::config::{Config, Dirs};
use scc_codhud::names::NameReader;
use scc_codhud::postgame::PostgameReader;
use scc_codhud::gameflow::GameFlowReader;
use scc_codhud::scanner::{Hub, Scanner};
use scc_codhud::{net, server};
use scc_core::http::{Req, Resp};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
        NEXT.store(20000 + (std::process::id() % 2000) as u16 * 10, Ordering::Relaxed);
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
    dir: tempfile::TempDir,
}

impl Drop for T {
    fn drop(&mut self) {
        self.app.stop();
    }
}

/// `HudApp(cfg, demo=True)` with `scanner.names.available = lambda: False`
/// (the demo's names) and the settings changes; started when `serve`.
fn make(changes: Value, serve: bool) -> T {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port();
    let config = Arc::new(Config::open(&dir.path().join("config.json")));
    let mut c = json!({"http_port": port, "https_port": port + 1});
    for (k, v) in changes.as_object().unwrap() {
        c[k] = v.clone();
    }
    config.update(&c).unwrap();
    let dirs = Dirs::new(dir.path().to_path_buf(), common::web());
    let log = scc_core::log::get("codhud");
    let hub = Arc::new(Hub::new());
    let names = Arc::new(NameReader::with_ocr(log.clone(), None));
    let scanner = Scanner::with_readers(
        config.clone(),
        hub.clone(),
        true,
        dirs.clone(),
        log.clone(),
        names,
        Arc::new(PostgameReader::new(None, log.clone())),
        Arc::new(GameFlowReader::new(&dirs.web, Some(&dirs.data), log.clone())),
    );
    let app = HudApp::build(config, dirs, log, hub, scanner);
    if serve {
        server::start(&app).unwrap();
    }
    T { app, port, dir }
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

/// POST JSON: Ok(reply) for 200, Err((status, reply)) otherwise.
fn post(t: &T, path: &str, body: Value) -> Result<Value, (u16, Value)> {
    let r = agent().post(&url(t, path)).header("Content-Type", "application/json").send(body.to_string().as_bytes()).unwrap();
    let status = r.status().as_u16();
    let v: Value = serde_json::from_slice(&r.into_body().with_config().limit(64 << 20).read_to_vec().unwrap()).unwrap_or(Value::Null);
    if status == 200 {
        Ok(v)
    } else {
        Err((status, v))
    }
}

fn wait_for(secs: f64, mut f: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < deadline {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    f()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// The overlay's stream: each "data:" message.
struct Stream(BufReader<Box<dyn std::io::Read + Send>>);

impl Stream {
    fn open(t: &T) -> Stream {
        let r = agent().get(&url(t, "/api/stream")).call().unwrap();
        assert_eq!(r.status().as_u16(), 200);
        Stream(BufReader::new(Box::new(r.into_body().into_reader())))
    }
    fn next(&mut self) -> Value {
        loop {
            let mut line = String::new();
            assert!(self.0.read_line(&mut line).unwrap() > 0, "the stream ended");
            if let Some(d) = line.strip_prefix("data:") {
                return serde_json::from_str(d.trim()).unwrap();
            }
        }
    }
}

const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

// --- ObserverClientTests ------------------------------------------------------------

#[test]
fn gfx_controller_or_observer_client() {
    // The Observer Client shows the GFX PC's HUD over the game; it reads nothing on this PC.
    let t = make(json!({"https_port": 0}), true);
    let (s, page) = get_raw(&url(&t, "/"));
    assert_eq!(s, 200);
    assert_eq!(page, get_raw(&url(&t, "/start")).1); // (/ -> /start)
    for path in ["/start", "/observer"] {
        assert!(contains(&get_raw(&url(&t, path)).1, b"Observer"), "{path}");
    }
    let state = post(&t, "/api/role", json!({"role": "observer"})).unwrap();
    assert_eq!(state["role"], "observer");
    assert!(t.app.scanner.paused());
    post(&t, "/api/config", json!({"changes": {"observer_url": "http://10.0.0.5:8780/overlay"}})).unwrap();
    assert_eq!(t.app.cfg()["observer_url"], "http://10.0.0.5:8780/overlay");
    let check = |t: &T| get(t, &format!("/api/observer/check?url=127.0.0.1:{}", t.port));
    assert_eq!(check(&t)["ok"], false);
    post(&t, "/api/role", json!({"role": "gfx"})).unwrap();
    assert!(!t.app.scanner.paused());
    assert_eq!(check(&t), json!({"ok": true, "overlay": format!("http://127.0.0.1:{}/overlay", t.port)}));
    assert_eq!(scc_codhud::overlay_window::gfx_base_url("10.0.0.5").unwrap(), "http://10.0.0.5:8780");
}

// --- CamNamesTests ------------------------------------------------------------------

#[test]
fn player_cam_lists_names_to_tap() {
    // Player Cam lists the roster's in-game names, then names read off the scoreboard, once each.
    let t = make(json!({}), false);
    t.app.st.lock().roster = json!({"left": {"members": [{"ign": "Scump"}, {"ign": ""}]}, "right": {"members": [{"ign": "Simp"}]}})
        .as_object()
        .unwrap()
        .clone();
    // (app.players replaced: the names on the scoreboards, as the hub has them)
    let mut state = t.app.hub.state();
    state["names"] = json!(["SCUMP", "", "", "", "aBeZy", "", "", ""]);
    t.app.hub.publish(state);
    let r = t.app.cam_post("/api/cam/poll", &json!({"id": "cam1", "riot_id": "", "wait": 0}), None).unwrap().unwrap();
    let names: Vec<&str> = r["names"].as_array().unwrap().iter().map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Scump", "Simp", "aBeZy"]);
}

// --- ServerTests --------------------------------------------------------------------

#[test]
fn overlay_stream_and_settings() {
    let t = make(json!({}), true);
    for path in ["/control", "/overlay", "/update.js", "/fonts/Inter.ttf"] {
        assert_eq!(get_raw(&url(&t, path)).0, 200, "{path}");
    }
    assert!(wait_for(5.0, || t.app.scanner.info()["hud"] == "on"));
    let mut stream = Stream::open(&t);
    let msg = stream.next();
    assert_eq!(msg["hud"], "on");
    assert!(msg["look"].get("overlay").is_some());
    assert_eq!(msg["cams"], json!([]));
    // A change of look reaches the overlay.
    post(&t, "/api/config", json!({"path": "overlay.sponsor", "value": false})).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut look = Value::Null;
    while Instant::now() < deadline {
        let m = stream.next();
        if m.get("look").is_some() {
            look = m["look"].clone();
            break;
        }
    }
    assert_eq!(look["overlay"]["sponsor"], false);
    // The demo's names, and who's spectated.
    assert!(wait_for(5.0, || t.app.hub.state()["names"][3] != ""));
    assert_eq!(t.app.hub.state()["names"][3], "BigR3aL");
    assert_eq!(t.app.hub.state()["spec"], 3);
    drop(stream);
    assert_eq!(t.app.cfg()["overlay"]["sponsor"], false);
    post(&t, "/api/reset", json!({"section": "overlay"})).unwrap();
    assert_eq!(t.app.cfg()["overlay"]["sponsor"], true);
    // Swap sides: names, short names, logos, colours and series scores.
    post(&t, "/api/match", json!({"changes": {"left": {"name": "FUEL", "wins": 2, "color": "#111111"}, "right": {"name": "SAINTS", "wins": 1, "color": "#222222"}}})).unwrap();
    let c = post(&t, "/api/swap", json!({})).unwrap()["config"]["match"].clone();
    assert_eq!((&c["left"]["name"], &c["right"]["name"], &c["left"]["wins"], &c["right"]["wins"]), (&json!("SAINTS"), &json!("FUEL"), &json!(1), &json!(2)));
    assert_eq!((&c["left"]["color"], &c["right"]["color"]), (&json!("#222222"), &json!("#111111")));
    assert_eq!(c["left"]["logo"], "assets/logos/st-clair-saints.png");
    // A cam picked by hand for a player.
    post(&t, "/api/cams/assign", json!({"name": "BigR3aL", "cam": "Scrap"})).unwrap();
    assert_eq!(t.app.cfg()["cams"]["assign"], json!({"BigR3aL": "Scrap"}));
    post(&t, "/api/cams/assign", json!({"name": "BigR3aL", "cam": ""})).unwrap();
    assert_eq!(t.app.cfg()["cams"]["assign"], json!({}));
    // A player cam connecting (as the Player Cam app does).
    let r = post(&t, "/api/cam/poll", json!({"id": "cam1", "riot_id": "BigR3aL", "label": "C615", "wait": 0})).unwrap();
    assert_eq!(r["player"]["slot"], 4);
    assert_eq!(r["player"]["team_name"], "SAINTS");
    let cams = post(&t, "/api/cam/list", json!({})).unwrap();
    assert_eq!((&cams["game"], &cams["cams"][0]["name"]), (&json!("cod"), &json!("BigR3aL")));
    assert!(post(&t, "/api/reset", json!({"section": "nope"})).is_err());
    assert!(get(&t, "/api/logos")["logos"].as_array().unwrap().contains(&json!("assets/logos/st-clair-saints.png")));
    let got = post(&t, "/api/logo", json!({"name": "Fuel Logo.png", "data": PNG, "team": "left"})).unwrap();
    assert_eq!(got["config"]["match"]["left"]["logo"], "logos/Fuel Logo.png");
    assert!(t.dir.path().join("logos").join("Fuel Logo.png").is_file());
    assert!(get(&t, "/api/fonts")["fonts"].is_array());
    assert_eq!(get_raw(&url(&t, "/fonts/local/No%20Such%20Font")).0, 404);
    let frame = get_raw(&url(&t, "/api/frame.jpg")).1;
    assert_eq!(&frame[..2], b"\xff\xd8");
    assert_eq!(get(&t, "/api/pixel?x=960&y=57")["hex"], "#23252D");
    // A screenshot of the end-of-game scoreboard: its stats go to the GFX Engine.
    let shot = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(std::fs::read(scc_codhud::postgame::sample(&common::web())).unwrap())
    );
    let r = post(&t, "/api/postgame/screenshot", json!({"data": shot})).unwrap()["scanner"]["postgame"]["result"].clone();
    let kills: Vec<&Value> = r["left"]["players"].as_array().unwrap().iter().map(|p| &p["kills"]).collect();
    assert_eq!(kills, [&json!(17), &json!(21), &json!(11), &json!(23)]);
    let fields = t.app.engine_snapshot().unwrap()["fields"].clone();
    assert_eq!(
        json!([fields["postgame"], fields["left_p4_kills"], fields["left_p4_deaths"], fields["left_p4_assists"], fields["left_p4_damage"], fields["right_p1_damage"], fields["right_p5_kills"]]),
        json!([1, 23, 4, 4, 2188, 1188, ""])
    );
    assert_eq!(fields["left_p1_ign"], "Zett7abyte"); // (no text recognition: the in-game scoreboard's names)
    assert!(t.app.engine_snapshot().unwrap().get("game_end").is_none()); // (the demo's never saved)
    // Live, the GFX Engine saves it as a game that ended, until it's cleared.
    t.app.scanner.set_demo(false);
    let end = t.app.engine_snapshot().unwrap()["game_end"].clone();
    assert_eq!((&end["fields"]["left_p4_kills"], &end["fields"]["postgame"], &end["winner"]), (&json!(23), &json!(1), &json!("")));
    assert_eq!(t.app.engine_snapshot().unwrap()["game_end"]["key"], end["key"]);
    post(&t, "/api/postgame/swap", json!({})).unwrap();
    assert_eq!(t.app.engine_snapshot().unwrap()["fields"]["right_p4_kills"], 23);
    post(&t, "/api/postgame/clear", json!({})).unwrap();
    assert!(t.app.engine_snapshot().unwrap()["fields"].get("postgame").is_none());
    assert!(t.app.engine_snapshot().unwrap().get("game_end").is_none());
    assert!(post(&t, "/api/postgame/screenshot", json!({"data": PNG})).is_err()); // (not the scoreboard)
}

// --- EngineLinkTests ----------------------------------------------------------------

const LOGO: &str = "89504e470d0a1a0a0000000d4948445200000001000000010806000000\
1f15c4890000000d49444154789c63f8cf000000030101005a4d5b3c0000000049454e44ae426082";

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn connect_send_and_use_global() {
    // A fake SCC GFX Engine: the HUD connects, sends its match and series, and
    // takes the engine's team names, short names and logos.
    let png = unhex(LOGO);
    let ingests: Arc<Mutex<Vec<Value>>> = Arc::default();
    let globals_set: Arc<Mutex<Vec<Value>>> = Arc::default();
    let right_score = Arc::new(Mutex::new(2));
    let eport = free_port();
    let (ing, gs, rs, logo) = (ingests.clone(), globals_set.clone(), right_score.clone(), png.clone());
    let engine = scc_core::http::serve(
        "127.0.0.1",
        eport,
        Arc::new(move |req: Req| -> Resp {
            let logo_url = format!("http://127.0.0.1:{eport}/logo.png");
            match (req.method.as_str(), req.path.as_str()) {
                ("GET", "/api/hello") => Resp::json(&json!({"app": "scc-gfx-engine", "name": "Test"})),
                ("GET", "/api/global") => Resp::json(&json!({"global": {
                    "left": {"name": "OPTIC TEXAS", "short": "OPTX", "score": 1, "logo_url": logo_url},
                    "right": {"name": "ATLANTA FAZE", "short": "ATL", "score": *rs.lock()}, "best_of": 7,
                    "sponsors": [{"logo": "sponsors/logo.png", "secs": 8, "logo_url": logo_url}]}})),
                ("GET", "/logo.png") => Resp::bytes(logo.clone(), "image/png"),
                ("POST", "/api/ingest") => {
                    ing.lock().push(req.json().unwrap());
                    Resp::json(&json!({"ok": true, "global": {}}))
                }
                ("POST", "/api/global") => {
                    gs.lock().push(req.json().unwrap()["global"].clone());
                    Resp::json(&json!({"global": {}}))
                }
                _ => Resp::error("not found", 404),
            }
        }),
    )
    .unwrap();
    let t = make(json!({"global": {"follow": false}}), true);
    assert_eq!(get(&t, "/api/engine")["connected"], false);
    assert_eq!(get_raw(&url(&t, "/enginelink.js")).0, 200);
    let got = post(&t, "/api/engine/connect", json!({"url": format!("127.0.0.1:{eport}")})).unwrap();
    assert_eq!(got["connected"], true);
    assert_eq!(got["name"], "Test");
    assert_eq!(t.app.cfg()["gfx_engine"]["connected"], true);
    assert!(wait_for(10.0, || !ingests.lock().is_empty()), "the HUD sent nothing to the engine");
    let sent = ingests.lock().last().unwrap().clone();
    assert_eq!((&sent["source"], &sent["game"]), (&json!("CoD HUD"), &json!("cod")));
    assert!(sent["series"]["left"].get("short").is_none()); // (never its teams: Global has those)
    assert!(sent["series"]["right"].get("name").is_none());
    assert_eq!(sent["series"]["best_of"], 5);
    assert_eq!(sent["fields"]["left_name"], "FUEL ESPORTS");
    assert!(wait_for(10.0, || scc_core::pyjson::truthy(&ingests.lock().last().unwrap()["fields"]["spectated_name"])));
    let last = ingests.lock().last().unwrap().clone();
    assert_eq!(last["fields"]["left_p4_ign"], "BigR3aL");
    assert_eq!(last["fields"]["spectated_name"], "BigR3aL");

    let reply = post(&t, "/api/engine/use-global", json!({})).unwrap();
    assert!(reply["summary"].as_str().unwrap().contains("OPTIC TEXAS"), "{reply}");
    let m = t.app.cfg()["match"].clone();
    assert_eq!((&m["left"]["name"], &m["left"]["tricode"]), (&json!("OPTIC TEXAS"), &json!("OPTX")));
    assert_eq!((&m["right"]["name"], &m["right"]["tricode"]), (&json!("ATLANTA FAZE"), &json!("ATL")));
    assert_eq!((&m["left"]["wins"], &m["right"]["wins"], &m["best_of"]), (&json!(1), &json!(2), &json!(7)));
    assert_eq!(m["left"]["logo"], "logos/engine-OPTX.png");
    assert_eq!(m["right"]["logo"], ""); // (the engine's team has none)
    assert_eq!(t.app.cfg()["sponsors"]["logos"], json!([{"src": "logos/sponsor-1-logo.png", "secs": 8}]));
    // Following the engine: a change there shows here.
    t.app.config.update(&json!({"global": {"follow": true}})).unwrap();
    *right_score.lock() = 3;
    assert!(wait_for(10.0, || t.app.cfg()["match"]["right"]["wins"] == 3));
    // Swap sides swaps the engine's Global information too.
    post(&t, "/api/swap", json!({})).unwrap();
    let g = globals_set.lock().last().unwrap().clone();
    assert_eq!(g["left"]["name"], "ATLANTA FAZE");
    assert_eq!(g["right"]["short"], "OPTX");
    assert_eq!(t.app.cfg()["match"]["left"]["wins"], 3);
    assert_eq!(std::fs::read(t.dir.path().join("logos").join("engine-OPTX.png")).unwrap(), png);
    assert_eq!(get_raw(&url(&t, "/logos/engine-OPTX.png")).1, png);
    assert_eq!(post(&t, "/api/engine/nope", json!({})).unwrap_err().0, 404);
    post(&t, "/api/engine/disconnect", json!({})).unwrap();
    assert_eq!(t.app.cfg()["gfx_engine"]["connected"], false);
    drop(t);
    engine.stop();
}

// --- test_mapbans.py RouteTests -----------------------------------------------------

#[test]
fn map_bans_graphic_and_api() {
    let t = make(json!({}), true);
    assert_eq!(get(&t, "/api/map-bans?bo=3")["format"], 3);
    let page = String::from_utf8(get_raw(&url(&t, "/map-bans?show=bans")).1).unwrap();
    assert!(page.to_uppercase().contains("MAP BANS"));
    assert_eq!(get_raw(&url(&t, "/mapbans/bans-under.png")).0, 200);
    assert_eq!(get_raw(&url(&t, "/map-art/den")).0, 200);
    let snap = t.app.engine_snapshot().unwrap();
    let paths: Vec<&Value> = snap["hud"]["graphics"].as_array().unwrap().iter().map(|g| &g["path"]).collect();
    assert_eq!(paths, [&json!("/map-bans"), &json!("/map-bans?show=picks"), &json!("/map-bans?show=bans")]);
    assert!(t.app.info().get("map_bans").is_some());
}

// --- test_camlinks.py ServerTests ---------------------------------------------------

#[test]
fn links_reach_the_overlay_and_https() {
    let t = make(json!({}), true);
    assert_eq!(get_raw(&url(&t, "/camlinks.js")).0, 200);
    assert!(wait_for(5.0, || t.app.hub.state()["names"][3] != ""));
    let d = post(&t, "/api/config", json!({"path": "cams.links", "value": [{"name": "BigR3aL", "link": "vdo.ninja/?view=big"}]})).unwrap();
    assert_eq!(d["links"][0]["player"]["slot"], 4);
    let d = post(&t, "/api/config", json!({"path": "cams.hidden", "value": ["big"]})).unwrap();
    assert_eq!(d["config"]["cams"]["hidden"], json!(["big"]));
    let msg = Stream::open(&t).next();
    assert_eq!(msg["links"][0]["link"], "https://vdo.ninja/?view=big");
    assert_eq!(msg["links"][0]["player"]["team"], "left");
    // The https twin (for vMix / OBS on another PC).
    let has_https = t.app.server.lock().as_ref().is_some_and(|s| s.https.is_some());
    assert!(has_https, "no https server; log: {:?}", t.app.log.since(0).iter().map(|e| e["message"].to_string()).collect::<Vec<_>>());
    assert_eq!(get_raw(&format!("https://127.0.0.1:{}/overlay", t.port + 1)).0, 200);
    assert_eq!(t.app.info()["https_port"], t.port + 1);
}
