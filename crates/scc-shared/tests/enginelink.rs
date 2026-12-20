//! The engine link against a stand-in GFX Engine: pairing, what's sent,
//! following Global (and its swaps), the pairing code, a second HUD turned
//! away, an engine of another version, the HUD's own Swap sides.

use parking_lot::Mutex;
use scc_core::http::{serve, Req, Resp};
use scc_shared::enginelink::{EngineLink, Options, APP};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Engine {
    mode: String,
    protocol: i64,
    global: Value,
    ingests: Vec<(Value, Option<String>)>,
    posted_global: Vec<Value>,
}

fn wait_for(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(10), "waited too long for {}", what);
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn pairs_sends_follows_and_is_turned_away() {
    let eng = Arc::new(Mutex::new(Engine { protocol: 1, global: json!({"left": {"name": "A", "short": "AA"}, "right": {"name": "B"}}), ..Default::default() }));
    let e2 = eng.clone();
    let server = serve(
        "127.0.0.1",
        0,
        Arc::new(move |req: Req| {
            let mut e = e2.lock();
            match (req.method.as_str(), req.path.as_str()) {
                ("GET", "/api/hello") => Resp::json(&json!({"app": APP, "name": "Mock", "version": "dev", "id": "E1", "protocol": 1})),
                ("GET", "/api/global") => {
                    if req.q("engine").as_deref() != Some("E1") {
                        return Resp::json_status(&json!({"error": "not this engine", "code": "wrong_engine", "id": "E1"}), 409);
                    }
                    Resp::json(&json!({"global": e.global, "id": "E1"}))
                }
                ("POST", "/api/global") => {
                    let b = req.json_obj();
                    e.posted_global.push(b.clone());
                    Resp::json(&json!({"ok": true}))
                }
                ("POST", "/api/ingest") => {
                    let key = req.header("x-scc-key").map(str::to_string);
                    e.ingests.push((req.json_obj(), key.clone()));
                    match e.mode.as_str() {
                        "key" if key.as_deref() != Some("123456") => {
                            Resp::json_status(&json!({"error": "the pairing code", "code": "key_needed"}), 403)
                        }
                        "taken" => Resp::json_status(&json!({"error": "This GFX Engine (Mock) already has a Test HUD connected, from 10.0.0.9. Disconnect that one first.", "code": "taken"}), 409),
                        _ => Resp::json(&json!({"ok": true, "id": "E1", "name": "Mock", "protocol": e.protocol, "global": e.global})),
                    }
                }
                _ => Resp::not_found(),
            }
        }),
    )
    .unwrap();
    let url = format!("http://127.0.0.1:{}", server.port);

    let applied: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let swaps = Arc::new(Mutex::new(0));
    let saved: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({})));
    let mine = Arc::new(Mutex::new(json!({"left": {"name": "A", "score": 1}, "right": {"name": "B", "score": ""}, "best_of": 3})));
    let (a2, s2, sv2, sv3, m2) = (applied.clone(), swaps.clone(), saved.clone(), saved.clone(), mine.clone());
    let mut o = Options::new(
        "Test HUD",
        "eafc",
        Box::new(move || Ok(json!({"fields": {"x": "1"}, "series": m2.lock().clone(), "hud": {"port": 1}}))),
        Box::new(move |g: &Value, _fetch| {
            a2.lock().push(g.clone());
            Ok(format!("left: {}", g["left"]["name"].as_str().unwrap_or("")))
        }),
        Box::new(move || sv2.lock().clone()),
        Box::new(move |v| *sv3.lock() = v),
    );
    o.swap = Some(Box::new(move || *s2.lock() += 1));
    let link = EngineLink::start(o);
    link.set_every(0.2);
    // (a new HUD remembers its new ID)
    assert_eq!(saved.lock()["hud_id"].as_str().unwrap().len(), 16);

    let st = link.connect(&url, None).unwrap();
    assert_eq!((st["name"].as_str(), st["engine_id"].as_str(), st["connected"].as_bool()), (Some("Mock"), Some("E1"), Some(true)));
    assert_eq!(saved.lock()["url"], url);
    wait_for("a send", || link.ok());
    let (body, _) = eng.lock().ingests[0].clone();
    assert_eq!(body["source"], "Test HUD");
    assert_eq!(body["series"], json!({"left": {"score": 1}, "best_of": 3})); // (never the HUD's teams)
    assert_eq!((body["engine"].as_str(), body["protocol"].as_i64()), (Some("E1"), Some(1)));
    assert_eq!(body["hud"], json!({"port": 1}));

    // Global's teams taken in by themselves, once
    wait_for("Global taken in", || !applied.lock().is_empty());
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(applied.lock().len(), 1);

    // Global's teams swapped on the engine: swapped here first, then taken in
    eng.lock().global = json!({"left": {"name": "B"}, "right": {"name": "A", "short": "AA"}});
    *mine.lock() = json!({"left": {"name": "A"}, "right": {"name": "B"}});
    wait_for("the swap", || *swaps.lock() == 1 && applied.lock().len() == 2);
    assert_eq!(applied.lock()[1]["left"]["name"], "B");

    // an engine of another version: said
    eng.lock().protocol = 2;
    wait_for("the warning", || link.status()["warning"].as_str().unwrap_or("").contains("a newer SCC Broadcast Engine"));

    // the pairing code
    eng.lock().mode = "key".into();
    wait_for("key_needed", || link.status()["key_needed"] == true);
    assert_eq!(link.status()["error"], "Mock asks for its pairing code (on the engine's PC: Outputs > Network)");
    link.set_key(&json!("12-34 56"));
    assert_eq!(saved.lock()["key"], "123456");
    wait_for("sending again", || link.ok());
    assert_eq!(eng.lock().ingests.last().unwrap().1.as_deref(), Some("123456"));

    // another copy of the HUD already there
    eng.lock().mode = "taken".into();
    wait_for("turned away", || !link.ok());
    assert!(link.status()["error"].as_str().unwrap().contains("already has a Test HUD connected"));
    eng.lock().mode = String::new();
    wait_for("back", || link.ok());

    // the HUD's own Swap sides swaps Global too
    assert!(link.swap_global());
    let posted = eng.lock().posted_global.last().cloned().unwrap();
    assert_eq!(posted["global"]["left"], json!({"name": "A", "short": "AA"}));
    assert_eq!(posted["global"]["right"], json!({"name": "B"}));
    assert_eq!(posted["engine"], "E1");

    // the routes
    assert_eq!(link.handle("GET", "/api/engine", &json!({})).unwrap().unwrap()["source"], "Test HUD");
    assert!(link.handle("GET", "/api/other", &json!({})).is_none());
    assert!(link.handle("POST", "/api/engine/nothing", &json!({})).is_none());
    let st = link.handle("POST", "/api/engine/disconnect", &json!({})).unwrap().unwrap();
    assert_eq!(st["connected"], false);
    assert_eq!(saved.lock()["connected"], false);
    link.stop();
    server.stop();
}
