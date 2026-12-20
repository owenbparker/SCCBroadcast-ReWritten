//! Port of apps/valhud/tests/test_hud.py: game.merge, the demo match, the
//! server (ingest, state, swap, recolouring, HUD designs), the GFX Engine
//! link, colours, the observed player, 2v2 round history, files. The
//! reader's tests in that file (ReaderTests, test_two_a_side_top_bar /
//! _scoreboard) are in tests/hud_reader.rs.
mod common;

use common::*;
use scc_valhud::config::{self, Dirs};
use scc_valhud::demo::DemoGame;
use scc_valhud::game;
use scc_valhud::recolor;
use serde_json::{json, Value};
use std::collections::HashSet;

// ---- GameTests

#[test]
fn merge_partial_update() {
    let s = game::merge(&game::empty_state(), &json!({
        "match": {"round": 5, "phase": "combat", "score": {"left": 3}},
        "players": [{"team": "right", "slot": 2, "agent": "KAY/O", "health": 140, "weapon": "vandal",
                     "shield": 30, "abilities": {"Q": [1, 2]}}]}));
    assert_eq!(s["match"]["round"], 5);
    assert_eq!(s["match"]["score"], json!({"left": 3, "right": 0}));
    let p = &s["players"][6];
    assert_eq!((p["team"].as_str(), p["slot"].as_i64()), (Some("right"), Some(2)));
    assert_eq!(p["agent"], "Kayo");
    assert_eq!(p["ult_max"].as_i64(), game::ult_max("Kayo"));
    assert_eq!(p["health"], 100);
    assert_eq!(p["weapon"], "Vandal");
    assert_eq!(p["shield"], 25);
    assert_eq!(p["abilities"]["Q"], json!([1, 2]));
    assert_eq!(p["abilities"]["C"], json!([0, 1]));
}

#[test]
fn health_zero_means_dead() {
    let s = game::merge(&game::empty_state(), &json!({"players": [{"team": "left", "slot": 1, "health": 0}]}));
    assert_eq!(s["players"][0]["alive"], false);
}

#[test]
fn bad_players_ignored() {
    let s = game::merge(&game::empty_state(), &json!({"players": [{"team": "blue", "slot": 1, "health": 1},
                                                                  {"team": "left", "slot": 9, "health": 1}]}));
    assert!(s["players"].as_array().unwrap().iter().all(|p| p["health"] == 100));
}

#[test]
fn typed_names_win() {
    let mut cfg = config::defaults();
    cfg["player_names"]["left"][0] = json!("TenZ");
    let s = game::merge(&game::empty_state(), &json!({"players": [{"team": "left", "slot": 1, "name": "feedname"},
                                                                  {"team": "left", "slot": 2, "name": "other"}]}));
    let s = game::with_overrides(&s, &cfg);
    assert_eq!(s["players"][0]["name"], "TenZ");
    assert_eq!(s["players"][1]["name"], "other");
}

#[test]
fn fields() {
    let f = game::fields(&game::empty_state(), &config::defaults());
    for key in ["SCORE LEFT", "TEAM RIGHT", "LEFT P1 HP", "RIGHT P5 CREDITS", "ROUND", "SPIKE"] {
        assert!(f.contains_key(key), "{key}");
    }
}

#[test]
fn history_never_longer_than_rounds_played() {
    let rounds: Vec<Value> = (0..12).map(|_| json!({"winner": "left", "win_type": "Elimination"})).collect();
    let s = game::merge(&game::empty_state(), &json!({"match": {"score": {"left": 7, "right": 5}, "rounds": rounds}}));
    assert_eq!(s["match"]["rounds"].as_array().unwrap().len(), 12);
    let s = game::merge(&s, &json!({"match": {"score": {"left": 0, "right": 2}}}));
    assert_eq!(s["match"]["rounds"].as_array().unwrap().len(), 2);
}

#[test]
fn feed_turns_into_state() {
    let s = game::merge(&game::empty_state(), &json!({"players": [{"team": "left", "slot": 3, "alive": false, "health": 0}]}));
    assert_eq!(s["players"][2]["alive"], false);
}

// ---- DemoTests

#[test]
fn demo_plays_a_whole_match() {
    let mut d = DemoGame::new(4.0, Some(3), "left", "Ascent", 5);
    let (mut winners, mut seen_plant, mut sides) = (HashSet::new(), false, HashSet::new());
    let mut m = Value::Null;
    for _ in 0..20000 {
        d.advance(1.0);
        m = d.state["match"].clone();
        seen_plant |= m["spike"]["state"] == "planted";
        sides.insert((m["round"].as_i64().unwrap() > 12, m["attackers"].as_str().unwrap().to_string()));
        for p in d.state["players"].as_array().unwrap() {
            let h = p["health"].as_i64().unwrap();
            assert!((0..=100).contains(&h));
            let c = p["credits"].as_i64().unwrap();
            assert!((0..=9000).contains(&c));
            assert!(p["ult_points"].as_i64() <= p["ult_max"].as_i64());
        }
        let (l, r) = (m["score"]["left"].as_i64().unwrap(), m["score"]["right"].as_i64().unwrap());
        if l.max(r) >= 13 && m["phase"] == "end" {
            winners.insert(if l > r { "left" } else { "right" });
            break;
        }
    }
    assert!(!winners.is_empty(), "the demo match should finish");
    assert!(seen_plant);
    assert!(sides.contains(&(false, "left".to_string())));
    assert!(sides.contains(&(true, "right".to_string())));
    let total = m["score"]["left"].as_i64().unwrap() + m["score"]["right"].as_i64().unwrap();
    assert_eq!(m["rounds"].as_array().unwrap().len() as i64, total);
}

#[test]
fn demo_two_a_side() {
    let mut d = DemoGame::new(4.0, Some(5), "left", "Ascent", 2);
    let mut playing = HashSet::new();
    for _ in 0..3000 {
        d.advance(1.0);
        let o = &d.state["match"]["observed"];
        assert!(o.is_null() || o["slot"].as_i64().unwrap() <= 2);
        let carrier = &d.state["match"]["spike"]["carrier"];
        assert!(carrier.is_null() || carrier[1].as_i64().unwrap() <= 2);
        for p in d.state["players"].as_array().unwrap() {
            if game::int0(&p["kills"]) != 0 || game::int0(&p["deaths"]) != 0 {
                playing.insert((p["team"].as_str().unwrap().to_string(), p["slot"].as_i64().unwrap()));
            }
        }
    }
    assert!(!playing.is_empty());
    assert!(playing.iter().all(|(_, s)| *s <= 2));
}

// ---- ServerTests

fn start_server(cfg: Value) -> (T, u16) {
    start_server_with(cfg, false)
}

fn start_server_with(cfg: Value, engine: bool) -> (T, u16) {
    let port = free_port();
    let mut cfg = cfg;
    cfg["http_port"] = json!(port);
    cfg["https_port"] = json!(free_port());
    let t = if engine { app_engine(cfg) } else { app_with(cfg) };
    scc_valhud::server::start(&t.app).unwrap();
    (t, port)
}

#[test]
fn ingest_and_state() {
    let (t, port) = start_server(json!({}));
    post(port, "/api/ingest", &json!({"source": "test", "match": {"map": "Bind", "round": 3},
                                      "players": [{"team": "left", "slot": 1, "agent": "Jett", "credits": 4200}]}));
    let state = get(port, "/api/state").json();
    assert_eq!(state["game"]["connected"], true);
    assert_eq!(state["game"]["match"]["map"], "Bind");
    assert_eq!(state["game"]["players"][0]["credits"], 4200);
    assert!(state["app"]["feed"]["sources"].get("test").is_some());
    assert!(get(port, "/hud.csv").text().contains("LEFT P1 CREDITS"));
    // The observer client's reading of who it's spectating.
    let names = json!({"left": ["Ace", "Bolt", "", "", ""], "right": ["", "Grit", "", "", ""]});
    t.app.config.update(&json!({"player_names": names})).unwrap();
    let reply = post(port, "/api/ingest", &json!({"source": "observer", "spectating": {"text": "SCC Grit 100 50"}}));
    assert_eq!(reply["observed"], "Grit");
    let state = get(port, "/api/state").json();
    assert_eq!(state["game"]["match"]["observed"], json!({"team": "right", "slot": 2}));
    assert!(post(port, "/api/ingest", &json!({"spectating": {"text": ""}}))["observed"].is_null());
    // Swap sides.
    post(port, "/api/config", &json!({"left": {"name": "Saints", "wins": 1}, "right": {"name": "Hounds"},
                                      "maps": [{"name": "Bind", "winner": "left"}, {"name": "Haven", "winner": ""}],
                                      "timeouts": {"left": 0, "right": 2}}));
    let c = post(port, "/api/swap", &json!({}))["config"].clone();
    assert_eq!((c["left"]["name"].as_str(), c["right"]["name"].as_str(), c["right"]["wins"].as_i64()),
               (Some("Hounds"), Some("Saints"), Some(1)));
    let winners: Vec<&str> = c["maps"].as_array().unwrap().iter().map(|m| m["winner"].as_str().unwrap()).collect();
    assert_eq!(winners, ["right", ""]);
    assert_eq!(c["timeouts"], json!({"left": 2, "right": 0}));
    assert_eq!(c["attack_first"], "right");
    assert_eq!(c["map_bans"]["team_a"], "right");
    assert_eq!(c["player_names"]["right"][0], "Ace");
    assert_eq!(c["player_names"]["right"][1], "Bolt");
    // Side colours: the template is served recoloured.
    let css = || get(port, "/hud/Extra.js").text();
    assert!(css().contains("'#00ffcc'"));
    post(port, "/api/config", &json!({"defense_color": "#3a7bff"}));
    assert!(css().contains("'#3a7bff'"));
    assert!(css().contains("#ff4e5d"));
    // HUD design: SCC 2027 by default; Default 2026 is the templates.
    let (url, page) = get_follow(port, "/overlay?fit=1");
    assert!(url.ends_with("/scc2027/index.html?fit=1"), "{url}");
    assert!(page.text().contains("scc2027.js"));
    assert!(page.text().contains("/cams.js"));
    let (url, _) = get_follow(port, "/scoreboard");
    assert!(url.ends_with("/scc2027/index.html?part=board"), "{url}");
    for name in ["scc2027.js", "scc2027.css", "fonts/Rubik.woff2", "assets/nace-ace.png", "assets/listen-bg.jpg"] {
        let r = get(port, &format!("/scc2027/{name}"));
        assert!(r.status == 200 && !r.body.is_empty(), "{name}");
    }
    assert!(get_follow(port, "/overlay?design=default2026").0.contains("/Console.html"));
    post(port, "/api/config", &json!({"hud_design": "default2026"}));
    for path in ["/overlay", "/scoreboard"] {
        let (url, page) = get_follow(port, path);
        assert!(url.contains("/Console.html"), "{url}");
        assert!(page.text().contains("/driver.js"));
    }
    assert!(get_follow(port, "/overlay?design=scc2027").0.contains("/scc2027/"));
}

// ---- DesignTests

#[test]
fn overlay_location() {
    use scc_valhud::server::overlay_location as loc;
    assert_eq!(loc(&json!({}), false, ""), "/scc2027/index.html");
    assert_eq!(loc(&json!({"hud_design": "scc2027"}), true, "fit=1"), "/scc2027/index.html?fit=1&part=board");
    assert_eq!(loc(&json!({"hud_design": "default2026"}), false, "fit=1"), "/hud/Console.html?fit=1");
    assert_eq!(loc(&json!({"hud_design": "default2026"}), true, ""), "/scoreboard/Console.html");
    assert_eq!(loc(&json!({"hud_design": "nonsense"}), false, ""), "/scc2027/index.html");
    assert_eq!(loc(&json!({}), false, "design=default2026"), "/hud/Console.html?design=default2026");
}

#[test]
fn settings_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(&path, json!({"left": {"name": "Saints"}, "show": {"timeouts": false}, "sponsors": ["sponsors/a.png"]}).to_string()).unwrap();
    let c = config::open(&path).get();
    assert_eq!(c["left"]["name"], "Saints");
    assert_eq!(c["show"]["timeouts"], false);
    assert_eq!(c["sponsors"], json!(["sponsors/a.png"]));
    assert_eq!(c["hud_design"], "scc2027");
    assert_eq!(c["show"]["listen_in"], "");
    assert_eq!(c["show"]["ace"], true);
}

#[test]
fn engine_photos() {
    let t = app();
    let png = b"\x89PNG\r\n\x1a\nfake".to_vec();
    let fetched = parking_lot::Mutex::new(Vec::<String>::new());
    let fetch = |u: &str| -> Result<Vec<u8>, String> {
        fetched.lock().push(u.to_string());
        if u.contains("bad") {
            return Err("gone".into());
        }
        Ok(png.clone())
    };
    let players = vec![json!({"ign": "Ace#NA1", "photo_url": "http://e/ana.png"}), json!({"ign": "Bo", "photo_url": ""}),
                       json!({"ign": "Cy", "photo_url": "http://e/bad.png"})];
    let out = t.app.engine_photos(&players, &fetch);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0][0], "Ace#NA1");
    let p = out[0][1].as_str().unwrap();
    assert!(p.starts_with("photos/engine-Ace-") && p.ends_with(".png"), "{p}");
    assert!(t.dir.path().join(p).is_file());
    t.app.engine_photos(&players, &fetch);
    assert_eq!(fetched.lock().iter().filter(|u| *u == "http://e/ana.png").count(), 1);
    assert_eq!(config::defaults()["ace_pictures"], json!({"left": "photo", "right": "photo"}));
}

// ---- ColourTests

#[test]
fn recolour() {
    let plan = recolor::plan(&recolor::colours(&json!({"defense_color": "#3a7bff", "attack_color": "#ffb020"})));
    assert_eq!(recolor::recolour_text("a: #00ffcc; b: rgb(0, 95, 75); c: #c3c3c3; d: #d6ca97ff", &plan),
               "a: #3a7bff; b: rgb(22, 47, 95); c: #c3c3c3; d: #d6ca97ff");
    assert_eq!(recolor::recolour_text("#ff4e5d", &plan), "#ffb020");
    assert!(recolor::applies("hud/styles.css"));
    assert!(recolor::applies("scoreboard/Resources/HUD-1.png"));
    assert!(!recolor::applies("hud/Resources/Agentes/Jett/icon.png"));
    assert!(!recolor::applies("control.html"));
    assert_eq!(recolor::colours(&json!({"defense_color": "#00ffcc", "attack_color": "#FFB020"})),
               vec![("attack_color".to_string(), "#ffb020".to_string())]);
}

// ---- ObservedTests

#[test]
fn observed_player() {
    let mut s = game::empty_state();
    let names = ["twitch crunch", "tokyo", "Bearrett", "Instxnct", "dedmos", "taipei", "shufu", "Weegle", "Twitch Notexxd", "payne"];
    for (p, n) in s["players"].as_array_mut().unwrap().iter_mut().zip(names) {
        p["name"] = json!(n);
    }
    assert_eq!(game::observed_player(&s, "FAPP | Bearrett 100"), Some(("left".into(), 3)));
    assert_eq!(game::observed_player(&s, "FTU Twitch Notexxd 50 100"), Some(("right".into(), 4)));
    assert_eq!(game::observed_player(&s, "Bearet"), Some(("left".into(), 3)));
    assert_eq!(game::observed_player(&s, "100 50"), None);
    assert_eq!(game::observed_player(&s, ""), None);
}

// ---- ReaderTests (the HUD's part: 2v2 round history)

#[test]
fn two_a_side_round_history() {
    let last = |up: &Value| up["match"]["rounds"].as_array().unwrap().last().unwrap().clone();
    let mut s = game::empty_state();
    s["match"]["attackers"] = json!("left");
    let up = game::round_won(&s, &json!({"source": "screen", "match": {"score": {"left": 1, "right": 0}}}));
    assert_eq!(up["match"]["rounds"], json!([{"winner": "left", "win_type": "Elimination"}]));
    s = game::merge(&s, &up);
    s["match"]["spike"]["state"] = json!("planted");
    let up = game::round_won(&s, &json!({"match": {"score": {"left": 1, "right": 1}}}));
    assert_eq!(last(&up), json!({"winner": "right", "win_type": "Deactivation"}));
    s = game::merge(&s, &up);
    s["match"]["spike"]["state"] = json!("");
    for p in s["players"].as_array_mut().unwrap() {
        p["agent"] = json!("Jett");
        let (team, slot) = (p["team"].as_str().unwrap().to_string(), p["slot"].as_i64().unwrap());
        p["alive"] = json!(!(team == "right" && slot == 1) && !(team == "left" && slot > 1));
    }
    let up = game::round_won(&s, &json!({"match": {"score": {"left": 1, "right": 2}}}));
    assert_eq!(last(&up), json!({"winner": "right", "win_type": "Time"}));
    s = game::merge(&s, &up);
    s["match"]["spike"]["state"] = json!("planted");
    for p in s["players"].as_array_mut().unwrap() {
        p["alive"] = json!(p["team"] == "left");
    }
    let up = game::round_won(&s, &json!({"match": {"score": {"left": 2, "right": 2}}}));
    assert_eq!(last(&up), json!({"winner": "left", "win_type": "Elimination"}));
    s = game::merge(&s, &up);
    s["match"]["spike"]["state"] = json!("detonated");
    let up = game::round_won(&s, &json!({"match": {"score": {"left": 3, "right": 2}}}));
    assert_eq!(last(&up), json!({"winner": "left", "win_type": "Detonation"}));
    s = game::merge(&s, &up);
    for p in s["players"].as_array_mut().unwrap() {
        p["alive"] = json!(true);
    }
    s = game::merge(&s, &json!({"match": {"spike": {"state": "planted"}}}));
    s = game::merge(&s, &json!({"match": {"spike": {"state": "", "carrier": null}}}));
    let up = game::round_won(&s, &json!({"match": {"score": {"left": 3, "right": 3}}}));
    assert_eq!(last(&up), json!({"winner": "right", "win_type": "Deactivation"}));
    s = game::merge(&s, &up);
    s["players"][0]["alive"] = json!(false);
    let up = game::round_won(&s, &json!({"match": {"score": {"left": 3, "right": 4}}}));
    assert_eq!(last(&up), json!({"winner": "right", "win_type": "Time"}));
    s["match"]["score"] = json!({"left": 7, "right": 4});
    assert!(game::round_won(&s, &json!({"match": {"score": {"left": 8, "right": 4}}}))["match"].get("rounds").is_none());
}

// ---- FileTests

fn dirs() -> Dirs {
    Dirs::new(std::env::temp_dir(), config::web_dir())
}

#[test]
fn template_paths() {
    let d = dirs();
    assert!(config::web_file(&d, "hud/resources/Logos/banner1.png").is_some());
    assert!(config::web_file(&d, "hud/Resources/Agentes/Jett/Jett.png").is_some());
    assert!(config::web_file(&d, "scoreboard/Resources/Agentes/Kayo/X.png").is_some());
    assert!(config::web_file(&d, "scoreboard/resources/logos/Elimination.png").is_some());
    assert!(config::web_file(&d, "hud/../../valhud/config.py").is_none());
}

#[test]
fn every_agent_and_weapon_has_images() {
    let d = dirs();
    for agent in game::AGENTS {
        for f in [agent, "C", "Q", "E", "X"] {
            assert!(config::web_file(&d, &format!("hud/Resources/Agentes/{agent}/{f}.png")).is_some(), "{agent}/{f}");
        }
    }
    for (weapon, _) in game::WEAPONS.iter() {
        assert!(config::web_file(&d, &format!("hud/Resources/Armas/{weapon}.png")).is_some(), "{weapon}");
    }
}

#[test]
fn gfx_address() {
    use scc_valhud::overlay_window::gfx_base_url;
    assert_eq!(gfx_base_url("192.168.2.40").unwrap(), "http://192.168.2.40:8778");
    assert_eq!(gfx_base_url("http://192.168.2.40:8778/overlay").unwrap(), "http://192.168.2.40:8778");
}

// ---- EngineLinkTests

/// A pretend GFX Engine: /api/hello, /api/global, /logo.png; every POST kept.
fn fake_engine(port_out: &mut u16) -> std::sync::Arc<parking_lot::Mutex<Vec<Value>>> {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    *port_out = port;
    let ingests = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
    let kept = ingests.clone();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let Ok(mut s) = s else { continue };
            let kept = kept.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let (head_end, len) = loop {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                        let len = head.lines().find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))).unwrap_or(0usize);
                        break (i + 4, len);
                    }
                };
                while buf.len() < head_end + len {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let mut first = head.split_whitespace();
                let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
                let base = format!("http://127.0.0.1:{port}");
                let (ctype, body): (&str, Vec<u8>) = match (method, path) {
                    ("GET", "/api/hello") => ("application/json", json!({"app": "scc-gfx-engine", "name": "Test"}).to_string().into_bytes()),
                    ("GET", "/api/global") => ("application/json", json!({"global": {
                        "left": {"name": "Sentinels", "short": "SEN", "logo_url": format!("{base}/logo.png")},
                        "right": {"name": "Fnatic", "short": "FNC", "logo_url": format!("{base}/logo.png")}, "best_of": 5}}).to_string().into_bytes()),
                    ("GET", "/logo.png") => ("image/png", b"\x89PNG\r\n\x1a\nfake-logo".to_vec()),
                    ("POST", _) => {
                        if let Ok(v) = serde_json::from_slice::<Value>(&buf[head_end..head_end + len]) {
                            kept.lock().push(v);
                        }
                        ("application/json", json!({"ok": true, "global": {}}).to_string().into_bytes())
                    }
                    _ => {
                        let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                };
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
                let _ = s.write_all(&body);
            });
        }
    });
    ingests
}

#[test]
fn engine_connect_send_and_use_global() {
    let mut engine_port = 0;
    let ingests = fake_engine(&mut engine_port);
    let (t, port) = start_server_with(json!({}), true);
    let status = post(port, "/api/engine/connect", &json!({"url": format!("127.0.0.1:{engine_port}")}));
    assert_eq!(status["connected"], true, "{status}");
    assert_eq!(status["name"], "Test");
    assert_eq!(t.app.config.get()["gfx_engine"]["url"], format!("http://127.0.0.1:{engine_port}"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while ingests.lock().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let body = ingests.lock().last().cloned().expect("the HUD never sent to the engine");
    assert_eq!(body["source"], "VALORANT HUD");
    assert_eq!(body["game"], "valorant");
    assert_eq!(body["series"]["left"], json!({"score": 0}));
    assert!(matches!(body["series"]["best_of"].as_i64(), Some(3) | Some(5)));
    assert!(body["fields"].get("TEAM LEFT").is_some());
    assert!(body["fields"].get("LEFT P1 AGENT").is_some());
    assert_eq!(body["map_bans"]["bo3"].as_array().unwrap().len(), 7);
    assert_eq!(body["map_bans"]["bo3"][2]["action"], "pick");
    assert_eq!(body["map_bans"]["team_a"], "left");
    assert_eq!(body["map_bans"]["current"], 1);
    assert!(body["map_bans"]["series"].is_array());
    assert_eq!(get(port, "/api/engine").json()["connected"], true);

    let reply = post(port, "/api/engine/use-global", &json!({}));
    assert!(reply["summary"].as_str().unwrap().contains("Sentinels"), "{reply}");
    let c = t.app.config.get();
    assert_eq!((c["left"]["name"].as_str(), c["left"]["tricode"].as_str()), (Some("Sentinels"), Some("SEN")));
    assert_eq!((c["right"]["name"].as_str(), c["right"]["tricode"].as_str()), (Some("Fnatic"), Some("FNC")));
    assert_eq!(c["best_of"], 5);
    assert_eq!(c["left"]["logo"], "assets/logos/engine-SEN.png");
    assert_eq!(std::fs::read(t.dir.path().join("logos/engine-FNC.png")).unwrap(), b"\x89PNG\r\n\x1a\nfake-logo");
    assert_eq!(get(port, "/enginelink.js").status, 200);
    assert_eq!(post(port, "/api/engine/disconnect", &json!({}))["connected"], false);
}
