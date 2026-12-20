//! Port of apps/valhud/tests/test_agentselect.py: the HUD's parts
//! (AgentSelect, the demo, the server, observed_by_agent, spectating by
//! agent, names from agent select). The screen reading tests are
//! scc-valreader's (tests/select.rs).
mod common;

use common::*;
use scc_valhud::agentselect::{self, map_name, AgentSelect, AgentSelectDemo};
use scc_valhud::game;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

#[test]
fn map_names() {
    assert_eq!(map_name("ASCENT"), "Ascent");
    assert_eq!(map_name("Map - Icebox"), "Icebox");
    assert_eq!(map_name("nothing"), "");
}

#[test]
fn hover_then_lock() {
    let sel = AgentSelect::new();
    assert_eq!(sel.apply(&json!({"active": true, "map": "LOTUS", "timer": 80}), "screen").unwrap(), "Lotus");
    sel.apply(&json!({"players": [{"team": "left", "slot": 2, "agent": "jett", "locked": false},
                                  {"team": "right", "slot": 5, "agent": "KAY/O", "locked": true},
                                  {"team": "right", "slot": 1, "agent": "Nobody"}]}), "").unwrap();
    let v = sel.view(&[json!({"team": "left", "slot": 4, "agent": "Jett", "name": "Bolt"}),
                       json!({"team": "right", "slot": 5, "agent": "Sage", "name": "Wrong"})]);
    assert_eq!(v["players"]["right"][4]["name"], "");
    assert_eq!(v["active"], true);
    assert_eq!(v["map"], "Lotus");
    assert_eq!(v["players"]["left"][1], json!({"agent": "Jett", "locked": false, "name": "Bolt"}));
    assert_eq!(v["players"]["right"][4]["agent"], "Kayo");
    assert_eq!(v["players"]["right"][4]["locked"], true);
    assert_eq!(v["players"]["right"][0]["agent"], "");
    let timer = v["timer"].as_f64().unwrap();
    assert!(timer == 79.0 || timer == 80.0, "{timer}");
    sel.apply(&json!({"active": false}), "").unwrap();
    sel.apply(&json!({"active": true}), "").unwrap();
    assert_eq!(sel.view(&[])["players"]["left"][1]["agent"], "");
}

#[test]
fn screen_reading_goes_stale() {
    let sel = AgentSelect::new();
    sel.apply(&json!({"active": true}), "screen").unwrap();
    sel.age(agentselect::STALE_AFTER + 1.0);
    assert_eq!(sel.view(&[])["active"], false);
}

#[test]
fn demo_runs() {
    let sel = Arc::new(AgentSelect::new());
    let demo = AgentSelectDemo::start(sel.clone(), "Bind".into(), 40.0, Some(1));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while demo.running() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    demo.stop();
    let v = sel.view(&[]);
    assert_eq!(v["active"], false);
    assert_eq!(v["map"], "Bind");
    for side in ["left", "right"] {
        let players = v["players"][side].as_array().unwrap();
        assert!(players.iter().all(|p| p["locked"] == true));
        let agents: HashSet<&str> = players.iter().map(|p| p["agent"].as_str().unwrap()).collect();
        assert_eq!(agents.len(), 5);
    }
}

#[test]
fn agent_select_endpoints() {
    let port = free_port();
    let _t = app_with(json!({"http_port": port, "https_port": free_port()}));
    scc_valhud::server::start(&_t.app).unwrap();
    post(port, "/api/ingest", &json!({"source": "observer", "agent_select": {
        "active": true, "map": "SPLIT", "players": [{"team": "left", "slot": 1, "agent": "Omen"}]}}));
    let s = get(port, "/api/state").json();
    assert_eq!(s["agent_select"]["active"], true);
    assert_eq!(s["agent_select"]["players"]["left"][0]["agent"], "Omen");
    assert_eq!(s["config"]["maps"][0]["name"], "Split");
    assert_eq!(s["game"]["match"]["map"], "Split");
    assert!(s["agent_select"]["agents"].as_array().unwrap().contains(&json!("Veto")));
    for (look, page) in [("pro", "select.js"), ("champions", "Agent select (Champions)")] {
        post(port, "/api/config", &json!({"agent_select": {"look": look}}));
        assert!(get_follow(port, "/agent-select").1.text().contains(page), "{look}");
    }
    for path in ["/select/Resources/Agentes/Veto/Veto.png", "/select/resources/Maps/Corrode.png",
                 "/select/Resources/HUD-ATK.png", "/hud/Resources/Agentes/Veto/X.png"] {
        let r = get(port, path);
        assert!(r.status == 200 && !r.body.is_empty(), "{path}");
    }
}

#[test]
fn observed_by_agent() {
    let mut state = game::empty_state();
    state["match"]["attackers"] = json!("right");
    let state = game::merge(&state, &json!({"players": [{"team": "right", "slot": 3, "agent": "Cypher"},
                                                        {"team": "left", "slot": 2, "agent": "Cypher"},
                                                        {"team": "left", "slot": 4, "agent": "Clove"}]}));
    assert_eq!(game::observed_by_agent(&state, Some("Cypher"), Some("attackers")), Some(("right".into(), 3)));
    assert_eq!(game::observed_by_agent(&state, Some("Cypher"), Some("defenders")), Some(("left".into(), 2)));
    assert_eq!(game::observed_by_agent(&state, Some("Clove"), None), Some(("left".into(), 4)));
    assert_eq!(game::observed_by_agent(&state, Some("Cypher"), None), None);
}

#[test]
fn spectating_by_agent_reaches_the_hud() {
    let t = app();
    t.app.ingest(json!({"source": "test", "match": {"attackers": "right"},
                        "players": [{"team": "right", "slot": 5, "agent": "Cypher"}]})).unwrap();
    let reply = t.app.ingest(json!({"source": "observer", "spectating": {"text": "", "agent": "Cypher", "side": "attackers"}})).unwrap();
    assert_eq!(t.app.shown.lock().state["match"]["observed"], json!({"team": "right", "slot": 5}));
    assert!(reply.get("observed").is_some());
}

#[test]
fn unnamed_seats_take_agent_select_names() {
    let t = app_with(json!({"attack_first": "left", "player_names": {"left": ["", "", "", "", ""], "right": ["Typed", "", "", "", ""]}}));
    t.app.agent_select_update(&json!({"active": true, "players": [
        {"team": "left", "slot": 1, "agent": "Cypher", "locked": true, "name": "Gora46"},
        {"team": "right", "slot": 2, "agent": "Jett", "locked": true, "name": "ReadName"}]}), "screen").unwrap();
    t.app.ingest(json!({"source": "test", "players": [{"team": "left", "slot": 4, "agent": "Cypher"},
                                                      {"team": "right", "slot": 1, "agent": "Jett"}]})).unwrap();
    let by: BTreeMap<(String, i64), Value> = t.app.shown.lock().state["players"].as_array().unwrap().iter()
        .map(|p| ((p["team"].as_str().unwrap().to_string(), p["slot"].as_i64().unwrap()), p["name"].clone())).collect();
    assert_eq!(by[&("left".to_string(), 4)], "Gora46");
    assert_eq!(by[&("right".to_string(), 1)], "Typed");
}
