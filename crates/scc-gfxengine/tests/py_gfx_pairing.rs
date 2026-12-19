//! Port of apps/gfxengine/tests/test_gfx.py: EnginePairingTests (two GFX
//! Engines on one network: a HUD only talks to the engine it connected to,
//! and an engine keeps one copy of each HUD) and PairingCodeTests. The HUD
//! side is scc-shared's Rust EngineLink (as the Rust HUDs use it), so these
//! also check the Rust HUDs pair with and send to the Rust engine.
//!
//! Not ported here: the parts that patch the Python link's internals
//! (`link.scan`, `a._looked_at`, `EngineLink.RECHECK = 0.5`,
//! `link._opener`): the Rust link has no such hooks. The engine's side of
//! them (a HUD paired with another engine turned away with 409
//! wrong_engine) is checked over HTTP instead; the follow step waits out
//! the link's real 15 s recheck.

mod common;

use common::root;
use parking_lot::Mutex;
use scc_gfxengine::config::Settings;
use scc_gfxengine::engine::{key_check, Engine, Paths};
use scc_shared::enginelink::{EngineLink, Options};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Running {
    e: Arc<Engine>,
    url: String,
    _tmp: tempfile::TempDir,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.e.stop();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn start_engine(settings: Option<Value>) -> Running {
    let tmp = tempfile::tempdir().unwrap();
    let port = free_port();
    let path = tmp.path().join("settings.json");
    let mut s = settings.unwrap_or_else(|| json!({}));
    s["http_port"] = json!(port);
    Settings::open(path.clone()).update(&s).unwrap();
    let e = Engine::new(Paths {
        settings: path,
        data_dir: tmp.path().to_path_buf(),
        workspaces_dir: tmp.path().join("workspaces"),
        starter: Some(root().join("starter")),
        library_dir: tmp.path().join("library"),
        legacy_dir: Some(tmp.path().join("none")),
    })
    .unwrap();
    scc_gfxengine::server::start(&e).unwrap();
    Running { e, url: format!("http://127.0.0.1:{}", port), _tmp: tmp }
}

fn wait(secs: f64, test: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < end {
        if test() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn err_of(l: &EngineLink) -> String {
    l.status()["error"].as_str().unwrap_or("").to_string()
}

/// `self._hud(store, link)`: a League HUD sending {"Blue kills": kills}.
fn league_hud(kills: i64, saved: Option<Value>) -> (Arc<EngineLink>, Arc<Mutex<Value>>) {
    let store = Arc::new(Mutex::new(saved.unwrap_or(Value::Null)));
    let (s1, s2) = (store.clone(), store.clone());
    let o = Options::new(
        "League HUD",
        "lol",
        Box::new(move || Ok(json!({"fields": {"Blue kills": kills}}))),
        Box::new(|g: &Value, _f| Ok(g["left"]["name"].as_str().unwrap_or("").to_string())),
        Box::new(move || s1.lock().clone()),
        Box::new(move |d| *s2.lock() = d),
    );
    (EngineLink::start(o), store)
}

#[test]
fn huds_follow_global_teams() {
    // A connected HUD takes the engine's Global teams in by itself, never
    // sends its own back, and swaps with the engine.
    let r = start_engine(None);
    let e = r.e.clone();
    e.set_global(&json!({"left": {"name": "St. Clair Saints", "short": "SCC", "score": 0},
                         "right": {"name": "Winthrop University", "short": "WU", "score": 0}}))
        .unwrap();
    let cfg = Arc::new(Mutex::new(json!({"left": {"name": "Bearrett + 2019 Kawhi", "short": "BK", "wins": 1},
                                         "right": {"name": "Vixed + DnD", "short": "VD", "wins": 0}})));
    let swaps = Arc::new(Mutex::new(0));
    let (c1, c2, c3, sw) = (cfg.clone(), cfg.clone(), cfg.clone(), swaps.clone());
    let store = Arc::new(Mutex::new(Value::Null));
    let (s1, s2) = (store.clone(), store.clone());
    let mut o = Options::new(
        "VALORANT HUD",
        "valorant",
        Box::new(move || {
            let c = c1.lock();
            let side = |s: &str| json!({"name": c[s]["name"], "short": c[s]["short"], "score": c[s]["wins"], "color": "#00ff00"});
            Ok(json!({"fields": {"Left": c["left"]["name"]}, "series": {"left": side("left"), "right": side("right")}}))
        }),
        Box::new(move |g: &Value, _f| {
            let mut c = c2.lock();
            for s in ["left", "right"] {
                c[s]["name"] = g[s]["name"].clone();
                c[s]["short"] = g[s]["short"].clone();
                c[s]["wins"] = g[s]["score"].clone();
            }
            Ok("teams".into())
        }),
        Box::new(move || s1.lock().clone()),
        Box::new(move |d| *s2.lock() = d),
    );
    o.swap = Some(Box::new(move || {
        *sw.lock() += 1;
        let mut c = c3.lock();
        let (l, rr) = (c["left"].clone(), c["right"].clone());
        c["left"] = rr;
        c["right"] = l;
    }));
    let hud = EngineLink::start(o);
    hud.connect(&r.url, None).unwrap();
    let names = || {
        let c = cfg.lock();
        (c["left"]["name"].as_str().unwrap_or("").to_string(), c["right"]["name"].as_str().unwrap_or("").to_string())
    };
    assert!(wait(8.0, || names() == ("St. Clair Saints".into(), "Winthrop University".into())), "{:?}", names());
    let g = e.global_config();
    assert_eq!((&g["left"]["name"], &g["left"]["short"], &g["right"]["name"]), (&json!("St. Clair Saints"), &json!("SCC"), &json!("Winthrop University")));
    assert_eq!((&g["left"]["score"], &cfg.lock()["left"]["wins"]), (&json!(0), &json!(0))); // (its old score didn't go to Global: Global's came here)
    // A map won in the HUD: its score goes to Global.
    cfg.lock()["left"]["wins"] = json!(1);
    assert!(wait(8.0, || e.global_config()["left"]["score"] == 1));
    // The score changed in Global: followed.
    e.set_global(&json!({"right": {"score": 1}})).unwrap();
    assert!(wait(8.0, || cfg.lock()["right"]["wins"] == 1));
    // (the HUD has sent that score back before Global changes again)
    let sent = || e.feeds.lock().get("VALORANT HUD").map(|f| f["series"]["right"]["score"].clone()).unwrap_or(Value::Null);
    assert!(wait(8.0, || sent() == 1), "{}", sent());
    e.set_global(&json!({"right": {"score": 0}})).unwrap();
    assert!(wait(8.0, || cfg.lock()["right"]["wins"] == 0));
    // The HUD's old teams come back: Global's are taken in again (the Rust link rechecks every 15 s).
    {
        let mut c = cfg.lock();
        c["left"]["name"] = json!("Bearrett + 2019 Kawhi");
        c["left"]["short"] = json!("BK");
    }
    assert!(wait(25.0, || cfg.lock()["left"]["name"] == "St. Clair Saints"));
    assert_eq!(e.global_config()["left"]["name"], "St. Clair Saints");
    // Changed in Global: followed.
    e.set_global(&json!({"right": {"name": "Humber Hawks", "short": "HUM"}})).unwrap();
    assert!(wait(8.0, || cfg.lock()["right"]["name"] == "Humber Hawks"));
    // Swapped in Global: the HUD swaps its sides (wins too) once.
    let g = e.global_config();
    e.set_global(&json!({"left": g["right"], "right": g["left"]})).unwrap();
    assert!(wait(8.0, || names() == ("Humber Hawks".into(), "St. Clair Saints".into())), "{:?}", names());
    std::thread::sleep(Duration::from_millis(1500));
    {
        let c = cfg.lock();
        assert_eq!((*swaps.lock(), &c["right"]["wins"], &c["left"]["wins"]), (1, &json!(1), &json!(0)));
    }
    assert_eq!(e.global_config()["right"]["score"], 1);
    // The HUD's own Swap sides: swaps Global too, and isn't swapped back.
    {
        *swaps.lock() += 1;
        let mut c = cfg.lock();
        let (l, rr) = (c["left"].clone(), c["right"].clone());
        c["left"] = rr;
        c["right"] = l;
    }
    assert!(hud.swap_global());
    std::thread::sleep(Duration::from_millis(1500));
    let g = e.global_config();
    assert_eq!((&g["left"]["name"], &g["right"]["name"], &g["left"]["score"]), (&json!("St. Clair Saints"), &json!("Humber Hawks"), &json!(1)));
    assert_eq!((names(), *swaps.lock()), (("St. Clair Saints".into(), "Humber Hawks".into()), 2));
    hud.stop();
}

#[test]
fn huds_get_the_rosters_headshots() {
    let r = start_engine(None);
    let e = r.e.clone();
    e.teams
        .merge(&[json!({"name": "St. Clair Saints", "short": "SCC", "game": "VALORANT",
                        "players": [{"name": "Ana", "ign": "Ace#NA1", "photo": "library/teams/players/ana.png"}]}),
                 json!({"name": "Humber Hawks", "short": "HUM", "game": "VALORANT", "players": [{"name": "Bo", "ign": "Bo", "photo": ""}]})])
        .unwrap();
    e.set_global(&json!({"left": {"name": "St. Clair Saints", "short": "SCC"}, "right": {"name": "Humber Hawks", "short": "HUM"}})).unwrap();
    let got: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let swaps = Arc::new(Mutex::new(0));
    let cfg = Arc::new(Mutex::new(json!({"left": {"name": "x"}, "right": {"name": "y"}})));
    let (g1, c1, c2, sw) = (got.clone(), cfg.clone(), cfg.clone(), swaps.clone());
    let mut o = Options::new(
        "VALORANT HUD",
        "valorant",
        Box::new(|| Ok(json!({"fields": {}, "series": {}}))),
        Box::new(move |g: &Value, _f| {
            g1.lock().push(g.clone());
            let mut c = c1.lock();
            for s in ["left", "right"] {
                c[s] = json!({"name": g[s]["name"], "players": g[s].get("players").cloned().unwrap_or(Value::Null)});
            }
            Ok("teams".into())
        }),
        Box::new(|| Value::Null),
        Box::new(|_| {}),
    );
    o.swap = Some(Box::new(move || {
        *sw.lock() += 1;
        let mut c = c2.lock();
        let (l, rr) = (c["left"].clone(), c["right"].clone());
        c["left"] = rr;
        c["right"] = l;
    }));
    let hud = EngineLink::start(o);
    hud.connect(&r.url, None).unwrap();
    let last = || got.lock().last().cloned().unwrap_or(Value::Null);
    assert!(wait(8.0, || last()["left"]["players"].as_array().is_some_and(|a| !a.is_empty())));
    let p = last()["left"]["players"][0].clone();
    assert_eq!((&p["ign"], &p["photo"]), (&json!("Ace#NA1"), &json!("library/teams/players/ana.png")));
    assert!(p["photo_url"].as_str().unwrap().starts_with(&format!("{}/library/teams/players/ana.png", r.url)), "{}", p);
    // A new headshot in the Teams tab: taken in.
    e.teams
        .merge(&[json!({"name": "Humber Hawks", "game": "VALORANT", "players": [{"name": "Bo", "ign": "Bo", "photo": "library/teams/players/bo.png"}]})])
        .unwrap();
    assert!(wait(20.0, || last()["right"]["players"][0]["photo"].as_str().is_some_and(|s| s.ends_with("bo.png"))), "{}", last());
    // The HUD's own Swap sides: the rosters go with the teams, and it isn't swapped back.
    {
        *swaps.lock() += 1;
        let mut c = cfg.lock();
        let (l, rr) = (c["left"].clone(), c["right"].clone());
        c["left"] = rr;
        c["right"] = l;
    }
    assert!(hud.swap_global());
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!((cfg.lock()["left"]["name"].clone(), *swaps.lock()), (json!("Humber Hawks"), 1));
    assert_eq!(e.hud_global()["left"]["players"][0]["ign"], "Bo");
    hud.stop();
}

fn post_json(url: &str, body: &Value, headers: &[(&str, &str)]) -> (u16, Value) {
    let mut req = scc_shared::enginelink::agent().post(url);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut r = req.header("Content-Type", "application/json").send(body.to_string().as_bytes()).unwrap();
    let st = r.status().as_u16();
    (st, serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap_or(Value::Null))
}

fn get_status(url: &str) -> u16 {
    scc_shared::enginelink::agent().get(url).call().unwrap().status().as_u16()
}

#[test]
fn huds_stay_with_their_engine() {
    let r1 = start_engine(None);
    let r2 = start_engine(None);
    let (e1, e2) = (r1.e.clone(), r2.e.clone());
    assert_ne!(e1.id, e2.id);
    assert_eq!(Settings::open(r1._tmp.path().join("settings.json")).get()["engine_id"], json!(e1.id)); // (kept for next time)
    e1.set_global(&json!({"left": {"name": "Show One"}})).unwrap();
    e2.set_global(&json!({"left": {"name": "Show Two"}})).unwrap();

    let (a, _) = league_hud(3, None);
    a.connect(&r1.url, None).unwrap();
    assert_eq!(a.engine_id(), e1.id);
    assert!(wait(8.0, || a.ok() && e1.feeds.lock().contains_key("League HUD")));
    assert_eq!(e1.feeds.lock()["League HUD"]["rows"][1], json!(["Blue kills", "3"]));

    // A second League HUD sending to the same engine is turned away (no flip-flopping data).
    let (b, _) = league_hud(9, None);
    b.connect(&r1.url, None).unwrap();
    assert!(wait(8.0, || err_of(&b).contains("already has a League HUD")), "{}", err_of(&b));
    assert_eq!(e1.feeds.lock()["League HUD"]["rows"][1], json!(["Blue kills", "3"]));
    b.disconnect();
    b.stop();

    // Its address now reaching the other engine: that engine turns it away (wrong_engine).
    let (st, reply) = post_json(&format!("{}/api/ingest", r2.url),
                                &json!({"source": "League HUD", "game": "lol", "fields": {"Blue kills": 3}, "engine": e1.id, "hud_id": a.hud_id()}), &[]);
    assert_eq!((st, reply["code"].clone()), (409, json!("wrong_engine")), "{}", reply);
    assert!(!e2.feeds.lock().contains_key("League HUD"));
    // Use Global Information: from its own engine.
    assert_eq!(a.use_global().unwrap()["summary"], "Show One");
    assert_eq!(get_status(&format!("{}/api/global?engine={}", r2.url, e1.id)), 409);
    a.stop();

    // A HUD connected before engines had IDs pairs with the engine at its address.
    let (old, store) = league_hud(1, Some(json!({"url": r2.url, "name": "Two", "connected": true})));
    assert!(wait(8.0, || old.ok() && store.lock()["engine_id"] == json!(e2.id)));
    assert!(store.lock()["hud_id"].as_str().is_some_and(|s| !s.is_empty()));
    old.stop();
    // Engines and HUDs from before (no IDs sent) still work.
    let (_, reply) = post_json(&format!("{}/api/ingest", r1.url), &json!({"source": "RL HUD", "fields": {"x": 1}}), &[]);
    assert_eq!(reply["ok"], true);
}

#[test]
fn two_copies_of_one_hud_dont_fight_over_the_score() {
    let r = start_engine(None);
    let e = r.e.clone();
    e.set_global(&json!({"left": {"name": "MU", "score": 0}, "right": {"name": "SCC", "score": 0}})).unwrap();
    let saved = json!({"url": r.url, "connected": true, "hud_id": "same", "hud_pc": scc_shared::netpeers::hostname()});
    let scores = Arc::new(Mutex::new(json!({"a": [0, 0], "b": [1, 2]})));
    let ticks = Arc::new(Mutex::new(json!({"a": 0, "b": 0})));
    let make = |k: &'static str| {
        let (sc1, sc2, tk, sv) = (scores.clone(), scores.clone(), ticks.clone(), saved.clone());
        let o = Options::new(
            "VALORANT HUD",
            "valorant",
            Box::new(move || {
                let mut t = tk.lock();
                t[k] = json!(t[k].as_i64().unwrap() + 1); // (live: the fields change every send)
                let s = sc1.lock();
                Ok(json!({"fields": {"Tick": t[k]}, "series": {"left": {"score": s[k][0]}, "right": {"score": s[k][1]}, "best_of": 5}}))
            }),
            Box::new(move |g: &Value, _f| {
                sc2.lock()[k] = json!([g["left"]["score"], g["right"]["score"]]);
                Ok("teams".into())
            }),
            Box::new(move || sv.clone()),
            Box::new(|_| {}),
        );
        let hud = EngineLink::start(o);
        hud.set_every(0.1);
        hud
    };
    let a = make("a");
    assert!(wait(8.0, || a.ok()));
    let b = make("b");
    assert_eq!(a.hud_id(), b.hud_id());
    let mut seen = std::collections::HashSet::new();
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        let g = e.global_config();
        seen.insert((g["left"]["score"].to_string(), g["right"]["score"].to_string()));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(seen, std::collections::HashSet::from([("0".to_string(), "0".to_string())]));
    assert!(!b.ok());
    assert!(err_of(&b).contains("already has"), "{}", err_of(&b));
    // The first copy closed: the other one takes over once it's gone quiet.
    a.stop();
    assert!(wait(20.0, || b.ok()), "{}", err_of(&b));
    b.stop();
}

#[test]
fn pairing_code_rules() {
    let own = Some("127.0.0.1:8782");
    // This PC: programs (no Origin) and its own pages may; another web page may not.
    assert!(key_check("127.0.0.1", None, own, "", "123456", true).is_none());
    assert!(key_check("127.0.0.1", Some("http://127.0.0.1:8782"), own, "", "123456", true).is_none());
    assert!(key_check("127.0.0.1", Some("http://localhost:8788"), own, "", "123456", true).is_none());
    assert!(key_check("127.0.0.1", Some("https://evil.example"), own, "", "123456", true).is_some());
    assert!(key_check("127.0.0.1", Some("https://evil.example"), own, "123456", "123456", true).is_none());
    // Another PC: the code when it's asked for, as before when it isn't.
    let lan = Some("192.168.1.20:8782");
    assert!(key_check("192.168.1.30", None, lan, "", "123456", true).is_some());
    assert!(key_check("192.168.1.30", None, lan, "654321", "123456", true).is_some());
    assert!(key_check("192.168.1.30", None, lan, "123456", "123456", true).is_none());
    assert!(key_check("192.168.1.30", None, lan, "", "123456", false).is_none());
    assert!(key_check("192.168.1.30", Some("http://192.168.1.20:8782"), lan, "", "123456", false).is_none());
    // (a site on the internet, through a browser on the network: never without the code)
    assert!(key_check("192.168.1.30", Some("https://evil.example"), lan, "", "123456", false).is_some());
}

#[test]
fn pairing_code_server() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(Settings::open(tmp.path().join("settings.json")).get()["require_key"], true); // (a new install asks for it)
    let r = start_engine(None);
    let settings = &r.e.settings;
    let key = settings.get()["network_key"].as_str().unwrap().to_string();
    assert!(key.len() == 6 && key.chars().all(|c| c.is_ascii_digit()), "{}", key);
    let post = |path: &str, body: Value, headers: &[(&str, &str)]| post_json(&format!("{}{}", r.url, path), &body, headers);
    let (st, _) = post("/api/ingest", json!({"source": "RL HUD", "fields": {}}), &[]);
    assert_eq!(st, 200);
    let (st, rr) = post("/api/ingest", json!({"source": "RL HUD", "fields": {}}), &[("Origin", "https://evil.example")]);
    assert_eq!((st, rr["code"].clone()), (401, json!("key_needed")));
    let (st, _) = post("/api/ingest", json!({"source": "RL HUD", "fields": {}}), &[("Origin", "https://evil.example"), ("X-SCC-Key", &key)]);
    assert_eq!(st, 200);
    // The code: shown on this PC; a new one replaces it; settings can't set it.
    let (_, rr) = post("/api/network/key", json!({}), &[]);
    assert_eq!((rr["key"].clone(), rr["require"].clone()), (json!(key), json!(true)));
    let (_, rr) = post("/api/network/key", json!({"new": true}), &[]);
    assert_ne!(rr["key"], json!(key));
    assert_eq!(settings.get()["network_key"], rr["key"]);
    post("/api/settings", json!({"network_key": "111111", "require_key": false}), &[]);
    assert_eq!(settings.get()["network_key"], rr["key"]);
    assert_eq!(settings.get()["require_key"], false);
    // Outputs stay open.
    let mut resp = scc_shared::enginelink::agent().get(format!("{}/api/state", r.url)).header("Origin", "https://x.example").call().unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let text = resp.body_mut().with_config().limit(u64::MAX).read_to_string().unwrap();
    assert!(!text.contains(rr["key"].as_str().unwrap()));
}

#[test]
fn pairing_code_old_install_keeps_working() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("settings.json");
    std::fs::write(&path, r#"{"name": "Stream PC"}"#).unwrap();
    assert_eq!(Settings::open(path).get()["require_key"], false);
}
