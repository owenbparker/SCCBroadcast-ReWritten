//! Port of apps/valhud/tests/test_autosides.py: one player's in-game name per
//! team puts the teams on their sides by themselves; agent select's sources
//! (AgentSelectSourcesTests).
mod common;

use common::*;
use scc_valhud::teamsides::AutoSides;
use serde_json::{json, Value};

const SAINTS: &str = "St. Clair Saints";
const RUTGERS: &str = "Rutgers University";

fn cfg() -> Value {
    json!({"left": {"name": SAINTS}, "right": {"name": RUTGERS}, "team_igns": {"stclairsaints": "Bearrett"}})
}

fn v(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

fn make_app(cfg: Value) -> T {
    let t = app_with(cfg);
    t.app.riot.stop();
    t
}

#[test]
fn one_name_says_which_side() {
    let a = AutoSides::new();
    assert_eq!(a.verdict(&v(&["Bearrett", "xela"]), &v(&["albin"]), &cfg()), Some("same"));
    assert_eq!(a.verdict(&v(&["albin", "HelicoptaMonl<E"]), &v(&["Instxnct", "Bearrett"]), &cfg()), Some("swapped"));
    assert_eq!(a.verdict(&v(&[]), &v(&["Bearett"]), &cfg()), Some("swapped"));
    assert_eq!(a.verdict(&v(&["Bearrett#NA1"]), &v(&[]), &cfg()), Some("same"));
    assert_eq!(a.verdict(&v(&["woddy"]), &v(&["albin"]), &cfg()), None);
}

#[test]
fn nothing_typed_nothing_known() {
    let a = AutoSides::new();
    assert_eq!(a.verdict(&v(&["Bearrett"]), &v(&[]), &json!({"left": {"name": SAINTS}, "right": {"name": RUTGERS}})), None);
}

#[test]
fn gfx_engine_roster_ids() {
    let mut a = AutoSides::new();
    a.set_roster(RUTGERS, &[json!({"name": "Albin", "ign": "albin"}), json!({"name": "Cano", "ign": "Cano#RU"})]);
    let cfg = json!({"left": {"name": SAINTS}, "right": {"name": RUTGERS}});
    assert_eq!(a.verdict(&v(&["Cano"]), &v(&[]), &cfg), Some("swapped"));
}

#[test]
fn swaps_only_after_several_reads() {
    let mut a = AutoSides::new();
    let got: Vec<bool> = [0.0, 1.0, 2.0, 3.0].iter().map(|t| a.in_match(&v(&["albin"]), &v(&["Bearrett"]), &cfg(), *t)).collect();
    assert_eq!(got, [false, false, true, false]);
}

fn reading(round: i64, score: (i64, i64)) -> Value {
    json!({"source": "screen", "match": {"round": round, "score": {"left": score.0, "right": score.1}},
           "players": [{"team": "left", "slot": 1, "name": "albin", "agent": "Sova"},
                       {"team": "right", "slot": 1, "name": "Bearrett", "agent": "Viper"}]})
}

#[test]
fn match_names_swap_the_teams() {
    let t = make_app(json!({"left": {"name": SAINTS, "tricode": "SCC", "wins": 1}, "right": {"name": RUTGERS, "tricode": "RUT", "wins": 0},
                            "attack_first": "left"}));
    t.app.set_team_ign(&json!("left"), &json!("Bearrett")).unwrap();
    t.app.set_team_ign(&json!("right"), &json!("albin")).unwrap();
    for _ in 0..3 {
        t.app.ingest(reading(2, (1, 0))).unwrap();
    }
    let c = t.app.config.get();
    assert_eq!((c["left"]["name"].as_str(), c["left"]["wins"].as_i64(), c["right"]["name"].as_str(), c["right"]["wins"].as_i64()),
               (Some(RUTGERS), Some(0), Some(SAINTS), Some(1)));
    assert_eq!(c["attack_first"], "right");
    let snap = t.app.snapshot()["auto_sides"].clone();
    assert_eq!((snap["left"]["ign"].as_str(), snap["right"]["ign"].as_str()), (Some("albin"), Some("Bearrett")));
    for _ in 0..5 {
        t.app.ingest(reading(3, (1, 1))).unwrap();
    }
    assert_eq!(t.app.config.get()["left"]["name"], RUTGERS);
}

#[test]
fn agent_select_turns_who_attacks_first_round() {
    let t = make_app(json!({"left": {"name": SAINTS}, "right": {"name": RUTGERS}, "attack_first": "left"}));
    t.app.set_team_ign(&json!("left"), &json!("Bearrett")).unwrap();
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "players": [
        {"team": "defenders", "slot": 1, "agent": "Viper", "locked": true, "name": "Bearrett"},
        {"team": "attackers", "slot": 1, "agent": "Sova", "locked": true, "name": "albin"}]}})).unwrap();
    assert_eq!(t.app.config.get()["attack_first"], "right");
    let v = t.app.agent_select.view(&[])["players"].clone();
    assert_eq!((v["left"][0]["name"].as_str(), v["right"][0]["name"].as_str()), (Some("Bearrett"), Some("albin")));
}

#[test]
fn off_when_switched_off() {
    let t = make_app(json!({"left": {"name": SAINTS}, "right": {"name": RUTGERS}, "auto_sides": false}));
    t.app.set_team_ign(&json!("left"), &json!("Bearrett")).unwrap();
    for _ in 0..5 {
        t.app.ingest(json!({"source": "screen", "match": {"round": 2},
                            "players": [{"team": "right", "slot": 1, "name": "Bearrett", "agent": "Viper"}]})).unwrap();
    }
    assert_eq!(t.app.config.get()["left"]["name"], SAINTS);
}

// ---- AgentSelectSourcesTests

#[test]
fn screen_takes_a_team_the_riot_client_shows_no_agents_for() {
    let t = make_app(json!({"attack_first": "left"}));
    let riot_players: Vec<Value> = ["Bearrett", "Tillo", "woddy", "xela", "Instxnct"].iter().enumerate()
        .map(|(i, n)| json!({"team": "left", "slot": i + 1, "agent": "", "locked": false, "name": n})).collect();
    let riot = json!({"source": "riot", "agent_select": {"active": true, "players": riot_players}});
    let screen_players: Vec<Value> = [("Fade", "Instxnct"), ("Neon", "xela"), ("Sova", "woddy"), ("Omen", "Tilo"), ("Viper", "")].iter().enumerate()
        .map(|(i, (a, n))| json!({"team": "attackers", "slot": i + 1, "agent": a, "locked": true, "name": n})).collect();
    let screen = json!({"source": "screen", "agent_select": {"active": true, "players": screen_players}});
    t.app.ingest(riot.clone()).unwrap();
    for _ in 0..2 {
        t.app.ingest(screen.clone()).unwrap();
        t.app.ingest(riot.clone()).unwrap();
    }
    let v = t.app.agent_select.view(&[])["players"]["left"].clone();
    let agents: Vec<&str> = v.as_array().unwrap().iter().map(|p| p["agent"].as_str().unwrap()).collect();
    assert_eq!(agents, ["Fade", "Neon", "Sova", "Omen", "Viper"]);
    let names: Vec<&str> = v.as_array().unwrap().iter().take(4).map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Instxnct", "xela", "woddy", "Tillo"]);
}

#[test]
fn riot_client_keeps_a_team_it_sees_as_well() {
    let t = make_app(json!({"attack_first": "left"}));
    t.app.ingest(json!({"source": "riot", "agent_select": {"active": true, "players": [
        {"team": "left", "slot": 1, "agent": "Jett", "locked": true, "name": "TenZ"},
        {"team": "left", "slot": 2, "agent": "Sova", "locked": true, "name": "Boaster"}]}})).unwrap();
    for _ in 0..3 {
        t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "players": [
            {"team": "attackers", "slot": 1, "agent": "Sova", "locked": true, "name": "Boastr"},
            {"team": "attackers", "slot": 2, "agent": "Jett", "locked": true, "name": "TenZ"}]}})).unwrap();
    }
    let v = t.app.agent_select.view(&[])["players"]["left"].clone();
    let got: Vec<(&str, &str)> = v.as_array().unwrap().iter().take(2).map(|p| (p["agent"].as_str().unwrap(), p["name"].as_str().unwrap())).collect();
    assert_eq!(got, [("Jett", "TenZ"), ("Sova", "Boaster")]);
}

#[test]
fn screen_names_snap_to_known_names() {
    let t = make_app(json!({"attack_first": "left", "left": {"name": RUTGERS}, "right": {"name": SAINTS}}));
    t.app.core.lock().autosides.set_roster(RUTGERS, &[json!({"ign": "HelicoptaMonke67#RU"}), json!({"ign": "snappypikachu69"}), json!({"ign": "albin"})]);
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "players": [
        {"team": "attackers", "slot": 1, "agent": "Cypher", "name": "HelicoptaMonl<E"},
        {"team": "attackers", "slot": 2, "agent": "Omen", "name": "snappypikachL"},
        {"team": "attackers", "slot": 3, "agent": "Sova", "name": "al"},
        {"team": "attackers", "slot": 4, "agent": "Neon", "name": "somebodyelse"}]}})).unwrap();
    let v = t.app.agent_select.view(&[])["players"]["left"].clone();
    let names: Vec<&str> = v.as_array().unwrap().iter().take(4).map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["HelicoptaMonke67", "snappypikachu69", "al", "somebodyelse"]);
}
