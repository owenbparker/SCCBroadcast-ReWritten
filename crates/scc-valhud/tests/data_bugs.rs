//! Port of apps/valhud/tests/test_data_bugs.py: the HUD app's tests (the
//! overnight data bug hunt). The reader's tests in that file are in
//! scc-valreader/tests/data_bugs.rs.
mod common;

use common::*;
use scc_valhud::agentselect::{map_name, AgentSelect};
use scc_valhud::{config, game, riotclient, series};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn names_of(t: &T, n: usize) -> Vec<String> {
    t.app.shown.lock().state["players"].as_array().unwrap().iter().take(n).map(|p| p["name"].as_str().unwrap().to_string()).collect()
}

fn state(t: &T) -> Value {
    t.app.shown.lock().state.clone()
}

fn by_seat(t: &T) -> BTreeMap<(String, i64), String> {
    state(t)["players"].as_array().unwrap().iter()
        .map(|p| ((p["team"].as_str().unwrap().to_string(), p["slot"].as_i64().unwrap()), p["name"].as_str().unwrap().to_string()))
        .collect()
}

fn select_view(t: &T) -> Value {
    t.app.agent_select.view(&[])["players"].clone()
}

#[test]
fn locked_pick_kept_through_empty_readings() {
    let s = AgentSelect::new();
    let first = || s.with_players(|p| p["left"][0].clone());
    s.apply(&json!({"active": true, "players": [{"team": "left", "slot": 1, "agent": "Killjoy", "locked": true}]}), "riot").unwrap();
    s.apply(&json!({"players": [{"team": "left", "slot": 1, "agent": "", "locked": false}]}), "riot").unwrap();
    s.apply(&json!({"players": [{"team": "left", "slot": 1, "agent": "Mystery", "locked": true}]}), "riot").unwrap();
    assert_eq!(first(), json!({"agent": "Killjoy", "locked": true, "name": ""}));
    s.apply(&json!({"players": [{"team": "left", "slot": 1, "agent": "Cypher", "locked": true}]}), "screen").unwrap();
    assert_eq!(first()["agent"], "Cypher");
    s.apply(&json!({"players": [{"team": "left", "slot": 1, "agent": "", "locked": false}]}), "control panel").unwrap();
    assert_eq!(first()["agent"], "");
    s.apply(&json!({"players": [{"team": "left", "slot": 2, "agent": "Jett", "locked": false}]}), "screen").unwrap();
    s.apply(&json!({"players": [{"team": "left", "slot": 2, "agent": "", "locked": false}]}), "screen").unwrap();
    assert_eq!(s.with_players(|p| p["left"][1]["agent"].clone()), "");
}

#[test]
fn summit_is_a_map_everywhere() {
    assert_eq!(map_name("SUMMIT"), "Summit");
    assert_eq!(riotclient::map_from_id(&json!("/Game/Maps/Plummet/Plummet")), "Summit");
    let web = config::web_dir();
    assert!(web.join("hud/Resources/Maps/Summit.png").is_file());
    assert!(web.join("reader_refs/select/maps/Summit.png").is_file());
}

#[test]
fn riot_map_list_learns_new_maps() {
    riotclient::learn_maps(&json!({"data": [{"displayName": "Summit", "mapUrl": "/Game/Maps/NewCode/NewCode"},
                                            {"displayName": "Gauntlet", "mapUrl": "/Game/Maps/AbilityDraft/AbilityDraft"}]}));
    assert_eq!(riotclient::map_from_id(&json!("/Game/Maps/NewCode/NewCode")), "Summit");
    assert_eq!(riotclient::map_from_id(&json!("/Game/Maps/AbilityDraft/AbilityDraft")), "");
}

#[test]
fn screen_fills_the_team_the_riot_client_lacks() {
    let t = app_with(json!({"attack_first": "left"}));
    t.app.ingest(json!({"source": "riot", "agent_select": {"active": true, "players": [
        {"team": "left", "slot": 1, "agent": "Killjoy", "locked": true, "name": "RiotName"}]}})).unwrap();
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "players": [
        {"team": "attackers", "slot": 1, "agent": "Jett", "locked": true, "name": "ScreenL"},
        {"team": "defenders", "slot": 1, "agent": "Sova", "locked": true, "name": "ScreenR"}]}})).unwrap();
    let v = select_view(&t);
    assert_eq!((v["left"][0]["agent"].as_str(), v["left"][0]["name"].as_str()), (Some("Killjoy"), Some("RiotName")));
    assert_eq!((v["right"][0]["agent"].as_str(), v["right"][0]["name"].as_str()), (Some("Sova"), Some("ScreenR")));
}

#[test]
fn last_maps_players_dont_name_the_cards() {
    let t = app();
    t.app.ingest(json!({"source": "screen", "players": [{"team": "left", "slot": 1, "agent": "Killjoy", "name": "LastMap"}]})).unwrap();
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "players": [
        {"team": "defenders", "slot": 1, "agent": "Killjoy", "locked": true}]}})).unwrap();
    t.app.refresh(true);
    let v = t.app.snapshot()["agent_select"]["players"].clone();
    assert_eq!(v["right"][0]["agent"], "Killjoy");
    assert_eq!(v["right"][0]["name"], "");
}

#[test]
fn agent_select_turned_round_by_names() {
    let t = app_with(json!({"attack_first": "left", "left": {"name": "York"}, "right": {"name": "Saints"}}));
    {
        let mut core = t.app.core.lock();
        core.rosters.names.insert("york".into(), ["yorkone", "yorktwo", "yorkthree"].iter().map(|s| s.to_string()).collect());
        core.rosters.names.insert("saints".into(), ["saintone", "sainttwo"].iter().map(|s| s.to_string()).collect());
    }
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "players": [
        {"team": "defenders", "slot": 1, "agent": "Killjoy", "locked": true, "name": "YorkOne"},
        {"team": "defenders", "slot": 2, "agent": "Omen", "locked": true, "name": "YorkTwo"},
        {"team": "attackers", "slot": 1, "agent": "Jett", "locked": true, "name": "SaintOne"}]}})).unwrap();
    assert_eq!(t.app.config.get()["attack_first"], "right");
    let v = select_view(&t);
    assert_eq!(v["left"][0]["name"], "YorkOne");
    assert_eq!(v["right"][0]["name"], "SaintOne");
}

#[test]
fn attack_first_from_the_top_bar() {
    let t = app_with(json!({"attack_first": "left"}));
    for _ in 0..6 {
        t.app.ingest(json!({"source": "screen", "match": {"attackers": "right", "score": {"left": 2, "right": 1}, "round": 4}})).unwrap();
    }
    assert_eq!(t.app.config.get()["attack_first"], "right");
    for _ in 0..6 {
        t.app.ingest(json!({"source": "screen", "match": {"attackers": "left", "score": {"left": 8, "right": 6}, "round": 15}})).unwrap();
    }
    assert_eq!(t.app.config.get()["attack_first"], "right");
}

#[test]
fn riot_roster_turned_round_by_agents() {
    let t = app_with(json!({"attack_first": "left"}));
    let mut players: Vec<Value> = ["Jett", "Sova", "Omen"].iter().enumerate().map(|(i, a)| json!({"team": "left", "slot": i + 1, "agent": a})).collect();
    players.extend(["Raze", "Viper", "Sage"].iter().enumerate().map(|(i, a)| json!({"team": "right", "slot": i + 1, "agent": a})));
    t.app.ingest(json!({"source": "screen", "players": players})).unwrap();
    t.app.ingest(json!({"source": "riot", "riot_roster": {
        "left": [{"name": "R1", "agent": "Raze"}, {"name": "R2", "agent": "Viper"}, {"name": "R3", "agent": "Sage"}],
        "right": [{"name": "L1", "agent": "Jett"}, {"name": "L2", "agent": "Sova"}, {"name": "L3", "agent": "Omen"}]}})).unwrap();
    let by = by_seat(&t);
    assert_eq!(by[&("left".to_string(), 1)], "L1");
    assert_eq!(by[&("right".to_string(), 3)], "R3");
}

fn two_maps() -> Value {
    json!([{"name": "Lotus", "winner": ""}, {"name": "Bind", "winner": ""}])
}

#[test]
fn next_maps_score_brings_the_hud_back() {
    let t = app_with(json!({"maps": two_maps(), "current_map": 0}));
    t.app.ingest(json!({"source": "screen", "match": {"score": {"left": 12, "right": 10}}})).unwrap();
    t.app.ingest(json!({"source": "screen", "match": {"score": {"left": 13, "right": 10}}})).unwrap();
    assert_eq!(t.app.config.get()["maps"][0]["winner"], "left");
    t.app.core.lock().series.won_at -= series::CLEAR_AFTER + 1.0;
    t.app.refresh(true);
    assert!(t.app.core.lock().series.cleared);
    t.app.ingest(json!({"source": "screen", "match": {"score": {"left": 0, "right": 0}},
                        "players": [{"team": "left", "slot": 1, "agent": "Jett"}]})).unwrap();
    assert!(t.app.core.lock().series.cleared);
    {
        let mut core = t.app.core.lock();
        let low = core.series.low.unwrap();
        core.series.low = Some((low.0 - 20.0, low.1));
    }
    t.app.refresh(true);
    assert!(!t.app.core.lock().series.cleared);
    assert_eq!(t.app.config.get()["current_map"], 1);
    assert_eq!(state(&t)["players"][0]["agent"], "Jett");
}

#[test]
fn riot_id_wins_over_a_read_name() {
    let t = app_with(json!({"player_names": {"left": ["", "Typed", "", "", ""], "right": ["", "", "", "", ""]}}));
    t.app.ingest(json!({"source": "screen", "players": [{"team": "left", "slot": 1, "agent": "Jett", "name": "chr"},
                                                        {"team": "left", "slot": 2, "agent": "Sova", "name": "x"}]})).unwrap();
    t.app.ingest(json!({"source": "riot", "riot_roster": {"left": [{"name": "chronicle", "agent": "Jett"},
                                                                   {"name": "RiotSova", "agent": "Sova"}], "right": []}})).unwrap();
    assert_eq!(names_of(&t, 2), ["chronicle", "Typed"]);
}

#[test]
fn side_pick_sets_who_attacks_first() {
    let steps = json!([{"map": "Abyss"}, {"map": "Bind"}, {"map": "Haven", "side": "defence"},
                       {"map": "Lotus", "side": "defence"}, {"map": "Sunset"}, {"map": "Corrode"}, {"side": "attack"}]);
    let t = app_with(json!({"best_of": 3, "attack_first": "left", "map_bans": {"team_a": "left", "pool": null, "bo3": {"steps": steps}}}));
    t.app.refresh(true);
    let cfg = t.app.config.get();
    let names: Vec<&str> = cfg["maps"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Haven", "Lotus", "Summit"]);
    assert_eq!(cfg["attack_first"], "left");
    t.app.config.update(&json!({"current_map": 1})).unwrap();
    t.app.refresh(true);
    assert_eq!(t.app.config.get()["attack_first"], "right");
    t.app.config.update(&json!({"current_map": 2})).unwrap();
    t.app.refresh(true);
    assert_eq!(t.app.config.get()["attack_first"], "left");
    t.app.config.update(&json!({"attack_first": "right"})).unwrap();
    t.app.refresh(true);
    assert_eq!(t.app.config.get()["attack_first"], "right");
}

#[test]
fn riot_readings_turned_to_this_pcs_setting() {
    let t = app_with(json!({"attack_first": "right"}));
    t.app.ingest(json!({"source": "riot", "agent_select": {"active": true, "attack_first": "left", "players": [
        {"team": "left", "slot": 1, "agent": "Killjoy", "locked": true, "name": "RedPlayer"}]}})).unwrap();
    assert_eq!(select_view(&t)["right"][0]["name"], "RedPlayer");
    t.app.ingest(json!({"source": "riot", "attack_first": "left",
                        "riot_roster": {"left": [{"name": "RedPlayer", "agent": "Killjoy"}], "right": []}})).unwrap();
    assert_eq!(t.app.core.lock().riot_roster.as_ref().unwrap()["right"][0]["name"], "RedPlayer");
}

#[test]
fn exact_name_beats_an_earlier_close_one() {
    let players = vec![json!({"team": "left", "slot": 1, "name": "Leafy"}), json!({"team": "left", "slot": 2, "name": "Leaf"})];
    let got = scc_valhud::cams::match_players(&["Leafy1#NA1".to_string(), "Leafy#NA1".to_string()], &players, None, None);
    assert_eq!(got["Leafy#NA1"]["slot"], 1);
}

fn three_maps() -> Value {
    json!([{"name": "Lotus", "winner": ""}, {"name": "Bind", "winner": ""}, {"name": "Haven", "winner": ""}])
}

#[test]
fn agent_select_on_the_next_map_moves_on() {
    let t = app_with(json!({"maps": three_maps(), "current_map": 0}));
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "map": "Bind", "players": []}})).unwrap();
    let cfg = t.app.config.get();
    assert_eq!(cfg["current_map"], 1);
    let names: Vec<&str> = cfg["maps"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Lotus", "Bind", "Haven"]);
    t.app.agent_select.clear();
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "map": "Sunset", "players": []}})).unwrap();
    assert_eq!(t.app.config.get()["maps"][1]["name"], "Sunset");
}

#[test]
fn match_point_then_next_agent_select_wins_the_map() {
    let t = app_with(json!({"maps": two_maps(), "current_map": 0, "right": {"wins": 0}}));
    t.app.ingest(json!({"source": "screen", "match": {"score": {"left": 10, "right": 12}}})).unwrap();
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "players": []}})).unwrap();
    let cfg = t.app.config.get();
    assert_eq!(cfg["maps"][0]["winner"], "right");
    assert_eq!(cfg["maps"][0]["score"], json!({"left": 10, "right": 13}));
    assert_eq!(cfg["right"]["wins"], 1);
    assert_eq!(cfg["current_map"], 1);
}

#[test]
fn not_at_match_point_left_alone() {
    let t = app_with(json!({"maps": two_maps(), "current_map": 0}));
    t.app.ingest(json!({"source": "screen", "match": {"score": {"left": 12, "right": 12}}})).unwrap();
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "players": []}})).unwrap();
    assert_eq!(t.app.config.get()["maps"][0]["winner"], "");
}

#[test]
fn match_point_then_new_maps_score() {
    let t = app_with(json!({"maps": two_maps(), "current_map": 0}));
    t.app.ingest(json!({"source": "screen", "match": {"score": {"left": 12, "right": 11}}})).unwrap();
    t.app.ingest(json!({"source": "screen", "match": {"score": {"left": 0, "right": 0}}})).unwrap();
    assert_eq!(t.app.config.get()["maps"][0]["winner"], "");
    {
        let mut core = t.app.core.lock();
        let low = core.series.low.unwrap();
        core.series.low = Some((low.0 - 20.0, low.1));
    }
    t.app.refresh(true);
    let cfg = t.app.config.get();
    assert_eq!(cfg["maps"][0]["winner"], "left");
    assert_eq!(cfg["current_map"], 1);
}

#[test]
fn scanned_names_follow_agents_and_end_at_agent_select() {
    use scc_valreader::reader::Side;
    let t = app();
    t.app.ingest(json!({"source": "screen", "players": [{"team": "left", "slot": 1, "agent": "Jett"},
                                                        {"team": "left", "slot": 2, "agent": "Sova"}]})).unwrap();
    // (the Python test replaces reader.scan_names and posts /api/reader/names)
    let mut names = BTreeMap::new();
    names.insert(Side::Left, BTreeMap::from([(1, "JettPlayer".to_string()), (2, "SovaPlayer".to_string())]));
    names.insert(Side::Right, BTreeMap::new());
    t.app.use_scanned_names(&names, &[]).unwrap();
    t.app.ingest(json!({"source": "screen", "players": [{"team": "left", "slot": 1, "agent": "Sova"},
                                                        {"team": "left", "slot": 2, "agent": "Jett"}]})).unwrap();
    assert_eq!(names_of(&t, 2), ["SovaPlayer", "JettPlayer"]);
    assert_eq!(t.app.config.get()["player_names"]["left"], json!(["", "", "", "", ""]));
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "players": []}})).unwrap();
    assert_eq!(t.app.config.get()["scanned_names"], json!([]));
}

#[test]
fn card_agent_beats_a_misread_name() {
    let t = app();
    t.app.ingest(json!({"source": "test", "match": {"attackers": "right"},
                        "players": [{"team": "right", "slot": 5, "agent": "Cypher", "name": "Gora46"},
                                    {"team": "left", "slot": 1, "agent": "Jett", "name": "Gora4"}]})).unwrap();
    t.app.ingest(json!({"source": "observer", "spectating": {"text": "Gora4", "agent": "Cypher", "side": "attackers"}})).unwrap();
    assert_eq!(state(&t)["match"]["observed"], json!({"team": "right", "slot": 5}));
}

#[test]
fn alive_and_credits_count_only_the_two() {
    let mut cfg = config::defaults();
    cfg["team_size"] = json!(2);
    let s = game::merge(&game::empty_state(), &json!({"players": [{"team": "left", "slot": 1, "health": 0, "credits": 1000},
                                                                  {"team": "left", "slot": 2, "credits": 2000}]}));
    let f = game::fields(&s, &cfg);
    assert_eq!(f["ALIVE LEFT"], 1);
    assert_eq!(f["CREDITS LEFT"], 3000);
}

#[test]
fn riot_map_only_doesnt_keep_the_hud_live() {
    let t = app();
    t.app.ingest(json!({"source": "riot", "riot_roster": {"left": [], "right": []}, "match": {"map": "Bind"}})).unwrap();
    let s = state(&t);
    assert_eq!(s["connected"], false);
    assert_eq!(s["match"]["map"], "Bind");
}

#[test]
fn two_maps_end_to_end() {
    let t = app_with(json!({"attack_first": "left", "left": {"name": "York"}, "right": {"name": "Saints"},
                            "maps": two_maps(), "current_map": 0}));
    let york = [("YorkA", "Killjoy"), ("YorkB", "Omen"), ("YorkC", "Jett")];
    let saints = [("SaintA", "Sova"), ("SaintB", "Raze"), ("SaintC", "Viper")];
    let sel = |l: &[(&str, &str)], r: &[(&str, &str)], af: &str, map: &str| {
        let mut players: Vec<Value> = l.iter().enumerate().map(|(i, (n, a))| json!({"team": "left", "slot": i + 1, "agent": a, "locked": true, "name": n})).collect();
        players.extend(r.iter().enumerate().map(|(i, (n, a))| json!({"team": "right", "slot": i + 1, "agent": a, "locked": true, "name": n})));
        json!({"source": "riot", "agent_select": {"active": true, "map": map, "attack_first": af, "players": players}})
    };
    t.app.ingest(sel(&saints, &york, "right", "Lotus")).unwrap();
    let v = select_view(&t);
    let names: Vec<&str> = v["left"].as_array().unwrap().iter().take(3).map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["YorkA", "YorkB", "YorkC"]);
    t.app.ingest(json!({"source": "screen", "agent_select": {"active": true, "players": [{"team": "attackers", "slot": 1, "agent": "", "locked": false}]}})).unwrap();
    assert_eq!(select_view(&t)["left"][0]["agent"], "Killjoy");
    t.app.ingest(json!({"source": "riot", "agent_select": {"active": false}})).unwrap();
    let mut players: Vec<Value> = york.iter().enumerate().map(|(i, (_, a))| json!({"team": "left", "slot": i + 1, "agent": a})).collect();
    players.extend(saints.iter().enumerate().map(|(i, (_, a))| json!({"team": "right", "slot": i + 1, "agent": a})));
    t.app.ingest(json!({"source": "screen", "players": players, "match": {"attackers": "left", "score": {"left": 0, "right": 0}}})).unwrap();
    let roster = |team: &[(&str, &str)]| Value::Array(team.iter().map(|(n, a)| json!({"name": n, "agent": a})).collect());
    t.app.ingest(json!({"source": "riot", "attack_first": "right", "riot_roster": {"left": roster(&saints), "right": roster(&york)}})).unwrap();
    let by = by_seat(&t);
    assert_eq!(by[&("left".to_string(), 1)], "YorkA");
    assert_eq!(by[&("right".to_string(), 3)], "SaintC");
    t.app.config.update(&json!({"timeouts": {"left": 1, "right": 0}, "tech_pause": true})).unwrap();
    t.app.ingest(json!({"source": "screen", "match": {"score": {"left": 12, "right": 11}}})).unwrap();
    t.app.ingest(sel(&saints, &york, "right", "Bind")).unwrap();
    let cfg = t.app.config.get();
    assert_eq!(cfg["maps"][0]["winner"], "left");
    assert_eq!(cfg["left"]["wins"], 1);
    assert_eq!(cfg["current_map"], 1);
    assert_eq!(cfg["timeouts"], json!({"left": 2, "right": 2}));
    assert_eq!(cfg["tech_pause"], false);
    assert_eq!(cfg["timeout_call"], "");
    assert_eq!(state(&t)["players"][0]["kills"], 0);
    assert_eq!(select_view(&t)["left"][0]["name"], "YorkA");
}

#[test]
fn typed_name_of_another_seats_player_gives_way() {
    let t = app_with(json!({"player_names": {"left": ["YorkB", "Nick", "", "", ""], "right": ["", "", "", "", ""]}}));
    t.app.ingest(json!({"source": "screen", "players": [{"team": "left", "slot": 1, "agent": "Killjoy"},
                                                        {"team": "left", "slot": 2, "agent": "Omen"}]})).unwrap();
    t.app.ingest(json!({"source": "riot", "riot_roster": {"left": [{"name": "YorkA", "agent": "Killjoy"},
                                                                   {"name": "YorkB", "agent": "Omen"}], "right": []}})).unwrap();
    assert_eq!(names_of(&t, 2), ["YorkA", "Nick"]);
}

#[test]
fn rounds_added_as_the_score_goes_up() {
    let t = app_with(json!({"attack_first": "left"}));
    t.app.ingest(json!({"source": "screen", "match": {"attackers": "left", "phase": "combat", "score": {"left": 1, "right": 1},
                                                      "rounds": [{"winner": "left", "win_type": "Elimination"},
                                                                 {"winner": "right", "win_type": "Time"}]}})).unwrap();
    t.app.ingest(json!({"source": "screen", "match": {"spike": {"state": "planted"}}})).unwrap();
    t.app.ingest(json!({"source": "screen", "match": {"spike": {"state": "", "carrier": null}, "score": {"left": 2, "right": 1}}})).unwrap();
    let m = t.app.feed.state()["match"].clone();
    assert_eq!(m["rounds"].as_array().unwrap().len(), 3);
    assert_eq!((m["round_winner"].as_str(), m["win_type"].as_str()), (Some("left"), Some("Detonation")));
    let cfg = t.app.config.get();
    let live = t.app.feed.fetch(scc_valhud::source::live_timeout(&cfg));
    assert_eq!(game::fields(&live, &cfg)["ROUND WINNER"], "LEFT");
    t.app.ingest(json!({"source": "screen", "match": {"phase": "buy"}})).unwrap();
    assert_eq!(t.app.feed.state()["match"]["round_winner"], "left");
    t.app.ingest(json!({"source": "screen", "match": {"phase": "combat"}})).unwrap();
    assert_eq!(t.app.feed.state()["match"]["round_winner"], "");
}
