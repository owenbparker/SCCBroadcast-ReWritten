//! Port of apps/valhud/tests/test_riotclient.py: the Riot Client's lockfile,
//! region, map names, agent select and roster; the app's use of them.
mod common;

use common::*;
use scc_valhud::riotclient;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

fn agents() -> Map<String, Value> {
    json!({"jett-id": "Jett", "omen-id": "Omen", "sage-id": "Sage"}).as_object().unwrap().clone()
}

#[test]
fn lockfile_and_region() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("lockfile");
    std::fs::write(&path, "Riot Client:1234:56789:secretpw:https").unwrap();
    assert_eq!(riotclient::read_lockfile(Some(&path)), Some((56789, "secretpw".to_string())));
    assert_eq!(riotclient::read_lockfile(Some(std::path::Path::new("/nonexistent/lockfile"))), None);
    let sessions = json!({"abc": {"productId": "valorant", "launchConfiguration": {"arguments": [
        "-ares-deployment=latam", "-config-endpoint=https://shared.na.a.pvp.net"]}}});
    assert_eq!(riotclient::region_of(&sessions), Some(("latam".into(), "na".into())));
    assert_eq!(riotclient::map_from_id(&json!("/Game/Maps/Triad/Triad")), "Haven");
}

#[test]
fn pregame_to_agent_select() {
    let m = json!({"MapID": "/Game/Maps/Jam/Jam", "PhaseTimeRemainingNS": 42e9, "Teams": [
        {"TeamID": "Blue", "Players": [{"Subject": "b1", "CharacterID": "SAGE-ID", "CharacterSelectionState": "locked"}]},
        {"TeamID": "Red", "Players": [{"Subject": "r1", "CharacterID": "jett-id", "CharacterSelectionState": "selected"},
                                      {"Subject": "r2", "CharacterID": "", "CharacterSelectionState": ""}]}]});
    let names: HashMap<String, String> = [("r1", "TenZ"), ("b1", "Boaster")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let r = riotclient::select_reading(&m, &agents(), &names, "right");
    assert_eq!(r["map"], "Lotus");
    assert_eq!(r["timer"].as_f64().unwrap().round(), 42.0);
    let players = r["players"].as_array().unwrap();
    assert!(players.contains(&json!({"team": "left", "slot": 1, "agent": "Sage", "locked": true, "name": "Boaster"})));
    assert!(players.contains(&json!({"team": "right", "slot": 1, "agent": "Jett", "locked": false, "name": "TenZ"})));
    assert!(players.contains(&json!({"team": "right", "slot": 2, "agent": "", "locked": false})));
}

#[test]
fn roster() {
    let m = json!({"Players": [{"Subject": "r1", "TeamID": "Red", "CharacterID": "omen-id"},
                               {"Subject": "b1", "TeamID": "Blue", "CharacterID": "jett-id"}]});
    let names: HashMap<String, String> = [("r1".to_string(), "Derke".to_string())].into_iter().collect();
    assert_eq!(riotclient::roster(&m, &agents(), &names, "left"),
               json!({"left": [{"name": "Derke", "agent": "Omen", "puuid": "r1", "team_id": "Red"}],
                      "right": [{"name": "", "agent": "Jett", "puuid": "b1", "team_id": "Blue"}]}));
}

#[test]
fn riot_names_and_select_priority() {
    let t = app();
    t.app.ingest(json!({"source": "screen", "players": [{"team": "left", "slot": 2, "agent": "Omen"}]})).unwrap();
    t.app.ingest(json!({"source": "riot", "riot_roster": {"left": [{"name": "Derke", "agent": "Omen"}], "right": []}})).unwrap();
    assert_eq!(t.app.shown.lock().state["players"][1]["name"], "Derke");
    t.app.ingest(json!({"source": "riot", "agent_select": {"active": true, "players": [
        {"team": "left", "slot": 1, "agent": "Jett", "locked": true, "name": "TenZ"}]}})).unwrap();
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "players": [
        {"team": "defenders", "slot": 1, "agent": "Sage"}]}})).unwrap();
    let v = t.app.agent_select.view(&[]);
    assert_eq!((v["players"]["left"][0]["agent"].as_str(), v["players"]["left"][0]["name"].as_str()), (Some("Jett"), Some("TenZ")));
    assert_eq!(v["players"]["right"][0]["agent"], "Sage");
    assert!(t.app.app_info()["riot"]["received"].as_f64().unwrap() < 5.0);
}
