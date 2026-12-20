//! Port of apps/valhud/tests/test_cams.py: Riot IDs, name matching, cam
//! links, the cam hub, the server's cam routes (http and https) and the
//! installed fonts (FontTests).
mod common;

use common::*;
use scc_valhud::cams::{cam_links, clean_link, clean_riot_id, match_players, name_matches, Hub};
use serde_json::{json, Value};
use std::sync::Arc;

#[test]
fn clean() {
    assert_eq!(clean_riot_id("  leaf #NA1 ").unwrap(), "leaf#NA1");
    for bad in ["leaf", "#NA1", "leaf#", "averyveryverylongname#NA1"] {
        assert!(clean_riot_id(bad).is_err(), "{bad}");
    }
}

#[test]
fn names() {
    assert!(name_matches("valyn", "valyn"));
    assert!(name_matches("valyn", "G2 valyn"));
    assert!(name_matches("BABYBAY", "babybay"));
    assert!(name_matches("Timotino", "Timotin0"));
    assert!(!name_matches("leaf", "bang"));
    assert!(!name_matches("ab", "cab"));
}

fn two_players() -> Vec<Value> {
    vec![json!({"team": "left", "slot": 2, "name": "leaf"}), json!({"team": "right", "slot": 5, "name": "Timotino"})]
}

#[test]
fn match_players_by_riot_id() {
    let ids: Vec<String> = ["Timotino#100T", "leaf#NA1", "nobody#X"].iter().map(|s| s.to_string()).collect();
    let got = match_players(&ids, &two_players(), None, None);
    assert_eq!(got["leaf#NA1"], json!({"team": "left", "slot": 2, "name": "leaf"}));
    assert_eq!(got["Timotino#100T"]["slot"], 5);
    assert!(!got.contains_key("nobody#X"));
}

#[test]
fn clean_links() {
    assert_eq!(clean_link(" vdo.ninja/?view=abc "), "https://vdo.ninja/?view=abc");
    assert_eq!(clean_link("https://vdo.ninja/?view=abc"), "https://vdo.ninja/?view=abc");
    for bad in ["", "not a link", "javascript:alert(1)", "ftp://x.com/a"] {
        assert_eq!(clean_link(bad), "", "{bad}");
    }
}

#[test]
fn links_found_by_riot_id() {
    let rows = cam_links(&json!([{"riot_id": "LEAF #na1", "link": "vdo.ninja/?view=leaf"},
                                 {"riot_id": "Timotino#100T", "link": "nope"},
                                 {"riot_id": "nobody#X", "link": "https://vdo.ninja/?view=x"},
                                 {"riot_id": "no tag", "link": "https://vdo.ninja/?view=y"}, "junk"]), &two_players(), None);
    assert_eq!(rows[0], json!({"riot_id": "LEAF#na1", "link": "https://vdo.ninja/?view=leaf",
                               "player": {"team": "left", "slot": 2, "name": "leaf"}}));
    assert_eq!((rows[1]["link"].as_str(), rows[1]["player"]["slot"].as_i64()), (Some(""), Some(5)));
    assert!(rows[2]["player"].is_null());
    assert_eq!(rows.len(), 3);
}

#[test]
fn messages_and_one_cam_per_player() {
    let hub = Arc::new(Hub::new(scc_core::log::get("valhud-test")));
    assert_eq!(hub.poll("cam1", Some(&json!("leaf#NA1")), Some(&json!("Logitech")), 0.0).unwrap()["riot_id"], "leaf#NA1");
    hub.poll("overlay", None, None, 0.0).unwrap();
    let h = hub.clone();
    let t = std::thread::spawn(move || h.poll("cam1", None, None, 5.0).unwrap());
    std::thread::sleep(std::time::Duration::from_millis(100));
    hub.send("cam1", "overlay", &json!({"type": "offer", "sdp": "x"}), None).unwrap();
    let got = t.join().unwrap();
    assert_eq!(got["messages"][0]["type"], "offer");
    hub.poll("cam2", Some(&json!("LEAF#na1")), None, 0.0).unwrap();
    assert_eq!(hub.poll("cam1", None, None, 0.0).unwrap()["messages"][0]["type"], "replaced");
    let pubs = hub.publishers(&[json!({"team": "left", "slot": 1, "name": "leaf"})]);
    let ids: Vec<&str> = pubs.iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["cam2"]);
    assert_eq!(pubs[0]["player"]["slot"], 1);
    hub.poll("cam2", Some(&json!("")), None, 0.0).unwrap();
    assert!(hub.publishers(&[]).is_empty());
}

fn server(cfg: Value) -> (T, u16, u16) {
    let (port, https) = (free_port(), free_port());
    let mut cfg = cfg;
    cfg["http_port"] = json!(port);
    cfg["https_port"] = json!(https);
    let t = app_with(cfg);
    scc_valhud::server::start(&t.app).unwrap();
    (t, port, https)
}

#[test]
fn cam_endpoints() {
    let (_t, port, https) = server(json!({"player_names": {"left": ["Ace", "Bolt", "", "", ""], "right": ["", "Grit", "", "", ""]}}));
    post(port, "/api/ingest", &json!({"source": "test", "players": [{"team": "right", "slot": 2, "agent": "Jett"}]}));
    let reply = post(port, "/api/cam/poll", &json!({"id": "cam1", "riot_id": "Grit#EUW", "label": "Cam", "wait": 0}));
    assert_eq!(reply["riot_id"], "Grit#EUW");
    assert_eq!(reply["player"]["team"], "right");
    let state = get(port, "/api/state").json();
    assert_eq!(state["cams"]["publishers"][0]["player"]["slot"], 2);
    post(port, "/api/config", &json!({"cams": {"links": [{"riot_id": "grit#euw", "link": "vdo.ninja/?view=grit"}]}}));
    let state = get(port, "/api/state").json();
    assert_eq!(state["cams"]["links"][0]["link"], "https://vdo.ninja/?view=grit");
    assert_eq!(state["cams"]["links"][0]["player"]["team"], "right");
    assert_eq!(state["cams"]["links"][0]["hidden"], false);
    post(port, "/api/config", &json!({"cams": {"hidden": ["grit#euw"]}}));
    let state = get(port, "/api/state").json();
    assert_eq!(state["cams"]["links"][0]["hidden"], true);
    assert_eq!(state["cams"]["publishers"][0]["hidden"], true);
    let r = request(port, "OPTIONS", "/api/cam/poll", None);
    assert_eq!(r.header("access-control-allow-origin"), Some("*"));
    let r = request(port, "POST", "/api/cam/poll", Some(br#"{"id": "cam2", "riot_id": "no tag", "wait": 0}"#));
    assert!(r.status >= 400);
    assert!(get_follow(port, "/overlay").1.text().contains("/cams.js"));
    // The overlay over https too.
    let base = format!("http://127.0.0.1:{port}");
    assert_eq!(scc_valhud::overlay_window::secure_base(&base), Some(format!("https://127.0.0.1:{https}")));
    let body = scc_valhud::net::request(scc_valhud::net::direct(true), "GET", &format!("https://127.0.0.1:{https}/overlay"), &[], None, 10.0).unwrap();
    assert!(String::from_utf8_lossy(&body).contains("/cams.js"));
}

#[test]
fn installed_fonts_listed_and_served() {
    let found = scc_valhud::fonts::installed(false, None);
    let Some(family) = found.keys().next().cloned() else {
        eprintln!("no fonts installed here");
        return;
    };
    let (t, port, _) = server(json!({}));
    let listed = get(port, "/api/fonts").json()["fonts"].clone();
    assert!(listed.as_array().unwrap().iter().any(|f| f == &json!(family)));
    let quoted: String = family.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{:02X}", b) }).collect();
    let r = get(port, &format!("/fonts/local/{quoted}"));
    assert_eq!(r.status, 200);
    assert!(r.body.len() > 1000);
    assert!(get(port, "/fonts/local/..%2F..%2Fetc%2Fpasswd").status >= 400);
    assert_eq!(t.app.config.get()["cams"]["name_size"], 18);
}

/// /api/reader/save with no VALORANT window: 400 with the reader's reason and
/// nothing saved (the Python's ValueError path; the Python can't run this
/// route off Windows, ctypes.windll, so it isn't in the difftest).
#[test]
fn reader_save_without_the_game() {
    let (t, port, _) = server(json!({}));
    let r = request(port, "POST", "/api/reader/save", Some(b"{}"));
    assert_eq!(r.status, 400);
    assert!(r.json()["error"].as_str().unwrap().contains("VALORANT window not found"));
    assert!(!t.dir.path().join("frames").join("frame").exists());
    let saved: Vec<_> = std::fs::read_dir(t.dir.path().join("frames")).map(|d| d.flatten().collect()).unwrap_or_default();
    assert!(saved.iter().all(|e| !e.file_name().to_string_lossy().starts_with("frame-")));
}
