//! Port of the HUD app's tests in apps/valhud/tests/test_end_stats.py
//! (SummaryAppTests), test_steady_cams_select.py (CamSeatTests,
//! test_app_replies_with_known_names) and test_timeouts.py (AppTests,
//! TechPauseTests' app tests). Their reader tests are scc-valreader's.
mod common;

use common::*;
use scc_valhud::cams::{match_players, SeatMemory};
use scc_valhud::{config, game};
use serde_json::{json, Map, Value};

fn fields(t: &T) -> Map<String, Value> {
    t.app.shown.lock().fields.clone()
}

// ---- SummaryAppTests

#[test]
fn final_numbers_replace_the_live_ones() {
    let t = app();
    t.app.ingest(json!({"source": "screen", "players": [
        {"team": "left", "slot": 1, "name": "csuf | carley", "kills": 17, "deaths": 11, "assists": 5},
        {"team": "left", "slot": 2, "name": "korosu", "kills": 15, "deaths": 8, "assists": 2},
        {"team": "right", "slot": 1, "name": "SCC abruX", "kills": 4, "deaths": 13, "assists": 3}]})).unwrap();
    let f = fields(&t);
    t.app.core.lock().series.stats = Some(f);
    let mut changed = t.app.summary_reading(&[
        json!({"name": "carley", "kills": 18, "deaths": 11, "assists": 5, "first_bloods": 1}),
        json!({"name": "korosu", "kills": 15, "deaths": 8, "assists": 3, "first_bloods": null}),
        json!({"name": "SCC abruX", "kills": 4, "deaths": 1, "assists": 3}),
        json!({"name": "nobody", "kills": 30, "deaths": 1, "assists": 1})]);
    changed.sort();
    assert_eq!(changed, vec![("left".to_string(), 1), ("left".to_string(), 2)]);
    let s = t.app.core.lock().series.stats.clone().unwrap();
    assert_eq!((s["LEFT P1 K"].clone(), s["LEFT P1 FK"].clone(), s["LEFT P2 A"].clone(), s["RIGHT P1 D"].clone()),
               (json!(18), json!(1), json!(3), json!(13)));
    let f = fields(&t);
    assert_eq!((f["LEFT P1 K"].clone(), f["LEFT P2 A"].clone()), (json!(18), json!(3)));
    assert_eq!(t.app.engine_snapshot()["fields"]["LEFT P1 K"], 18);
}

#[test]
fn names_that_could_be_two_players_are_left() {
    let t = app();
    t.app.ingest(json!({"source": "screen", "players": [{"team": "left", "slot": 1, "name": "Panda", "kills": 3},
                                                        {"team": "left", "slot": 2, "name": "Pandb", "kills": 3}]})).unwrap();
    assert!(t.app.summary_reading(&[json!({"name": "Pandc", "kills": 4})]).is_empty());
}

// ---- CamSeatTests

#[test]
fn cam_keeps_its_seat_through_a_misread_name() {
    let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut mem = SeatMemory::new();
    let players = vec![json!({"team": "left", "slot": 1, "name": "Juwan"}), json!({"team": "left", "slot": 2, "name": "Bolt"})];
    assert_eq!(match_players(&ids(&["Juwan#NA1"]), &players, Some(&mut mem), Some(0.0))["Juwan#NA1"]["slot"], 1);
    let misread = vec![json!({"team": "left", "slot": 1, "name": "Jvw"}), json!({"team": "left", "slot": 2, "name": "Bolt"})];
    assert_eq!(match_players(&ids(&["Juwan#NA1"]), &misread, Some(&mut mem), Some(5.0))["Juwan#NA1"]["slot"], 1);
    assert_eq!(match_players(&ids(&["Juwan#NA1", "Jvw#EU"]), &misread, Some(&mut mem), Some(6.0))["Jvw#EU"]["slot"], 1);
    assert!(!match_players(&ids(&["Juwan#NA1", "Jvw#EU"]), &misread, Some(&mut mem), Some(6.0)).contains_key("Juwan#NA1"));
    assert!(!match_players(&ids(&["Juwan#NA1"]), &misread, Some(&mut SeatMemory::new()), Some(5.0)).contains_key("Juwan#NA1"));
    let mut mem2 = SeatMemory::new();
    match_players(&ids(&["Juwan#NA1"]), &players, Some(&mut mem2), Some(0.0));
    assert!(!match_players(&ids(&["Juwan#NA1"]), &misread, Some(&mut mem2), Some(60.0)).contains_key("Juwan#NA1"));
}

#[test]
fn app_spectating_held_through_a_bad_read() {
    let t = app_with(json!({"player_names": {"left": ["Ace", "Bolt", "", "", ""], "right": ["", "Grit", "", "", ""]}}));
    t.app.ingest(json!({"source": "test", "players": [{"team": "right", "slot": 2, "agent": "Sage"}]})).unwrap();
    assert_eq!(t.app.ingest(json!({"source": "observer", "spectating": {"text": "SCC Grit 100"}})).unwrap()["observed"], "Grit");
    assert_eq!(t.app.ingest(json!({"source": "observer", "spectating": {"text": "#%! 1OO"}})).unwrap()["observed"], "Grit");
    assert!(t.app.ingest(json!({"source": "observer", "spectating": {"text": ""}})).unwrap()["observed"].is_null());
}

#[test]
fn app_replies_with_known_names() {
    let t = app_with(json!({"left": {"name": "Saints"}, "team_igns": {"saints": "Juwan"},
                            "player_names": {"left": ["", "Bolt", "", "", ""], "right": ["", "", "", "", ""]}}));
    let reply = t.app.ingest(json!({"source": "screen", "agent_select": {"active": true}})).unwrap();
    let known = reply["known_names"].as_array().unwrap();
    assert!(known.contains(&json!("Juwan")));
    assert!(known.contains(&json!("Bolt")));
}

// ---- timeouts AppTests

fn active() -> Value {
    json!({"state": "active", "caller": "attackers", "seconds": 50})
}

fn with(mut v: Value, extra: Value) -> Value {
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn reading(timeout: Value) -> Value {
    json!({"source": "screen", "match": {"attackers": "right", "timeout": timeout}})
}

#[test]
fn timeout_card_and_one_used() {
    let t = app_with(json!({"left": {"name": "Saints", "tricode": "SCC"}, "right": {"name": "Rutgers", "tricode": "RUT"},
                            "timeouts": {"left": 2, "right": 2}}));
    t.app.ingest(reading(active())).unwrap();
    t.app.ingest(reading(active())).unwrap();
    let cfg = t.app.config.get();
    assert_eq!(cfg["timeout_call"], "right");
    assert_eq!(cfg["timeouts"], json!({"left": 2, "right": 1}));
    let f = fields(&t);
    assert_eq!((f["TIMEOUT"].clone(), f["TIMEOUT SIDE"].clone(), f["TIMEOUT TEAM"].clone(), f["TIMEOUT TRI-CODE"].clone()),
               (json!("ACTIVE"), json!("RIGHT"), json!("Rutgers"), json!("RUT")));
    assert_eq!((f["TIMEOUT SECONDS"].clone(), f["TIMEOUT TIMER"].clone(), f["TIMEOUTS RIGHT"].clone(), f["TIMEOUTS LEFT"].clone()),
               (json!(50), json!("0:50"), json!(1), json!(2)));
    t.app.ingest(reading(with(active(), json!({"seconds": 30})))).unwrap();
    assert_eq!(t.app.config.get()["timeouts"]["right"], 1);
    t.app.core.lock().timeouts.seen_at -= 10.0;
    t.app.ingest(reading(Value::Null)).unwrap();
    let cfg = t.app.config.get();
    assert_eq!((cfg["timeout_call"].clone(), cfg["timeouts"]["right"].clone()), (json!(""), json!(1)));
    assert_eq!(fields(&t)["TIMEOUT"], "");
}

#[test]
fn card_put_up_by_hand_first() {
    let t = app_with(json!({"timeouts": {"left": 2, "right": 1}, "timeout_call": "left"}));
    for _ in 0..2 {
        t.app.ingest(reading(with(active(), json!({"caller": "defenders"})))).unwrap();
    }
    let cfg = t.app.config.get();
    assert_eq!((cfg["timeout_call"].clone(), cfg["timeouts"].clone()), (json!("left"), json!({"left": 2, "right": 1})));
}

#[test]
fn none_left_stays_at_zero() {
    let t = app_with(json!({"timeouts": {"left": 0, "right": 0}}));
    for _ in 0..2 {
        t.app.ingest(reading(active())).unwrap();
    }
    assert_eq!(t.app.config.get()["timeouts"], json!({"left": 0, "right": 0}));
    assert_eq!(t.app.config.get()["timeout_call"], "right");
}

#[test]
fn timeouts_off() {
    let t = app_with(json!({"auto_timeouts": false, "timeouts": {"left": 2, "right": 2}}));
    for _ in 0..2 {
        t.app.ingest(reading(active())).unwrap();
    }
    let cfg = t.app.config.get();
    assert_eq!((cfg["timeout_call"].clone(), cfg["timeouts"].clone()), (json!(""), json!({"left": 2, "right": 2})));
    assert_eq!(fields(&t)["TIMEOUT SIDE"], "RIGHT");
}

#[test]
fn observer_pcs_readings_win() {
    let t = app_with(json!({"timeouts": {"left": 2, "right": 2}}));
    let obs = json!({"source": "observer", "spectating": {"text": "", "agent": null, "side": null},
                     "timeout": with(active(), json!({"caller": "defenders", "attackers": "right"}))});
    t.app.ingest(obs.clone()).unwrap();
    t.app.ingest(reading(Value::Null)).unwrap();
    t.app.ingest(obs).unwrap();
    let cfg = t.app.config.get();
    assert_eq!((cfg["timeout_call"].clone(), cfg["timeouts"]["left"].clone()), (json!("left"), json!(1)));
    for _ in 0..3 {
        t.app.ingest(reading(active())).unwrap();
    }
    assert_eq!(t.app.config.get()["timeouts"]["right"], 2);
    {
        let mut core = t.app.core.lock();
        core.observer_timeout_at -= 60.0;
        core.timeouts.seen_at -= 60.0;
    }
    t.app.ingest(reading(Value::Null)).unwrap();
    assert_eq!(t.app.config.get()["timeout_call"], "");
    for _ in 0..2 {
        t.app.ingest(reading(active())).unwrap();
    }
    assert_eq!(t.app.config.get()["timeout_call"], "right");
}

#[test]
fn fields_without_a_timeout() {
    let d = tempfile::tempdir().unwrap();
    let cfg = config::open(&d.path().join("c.json")).get();
    let f = game::fields(&game::empty_state(), &cfg);
    assert_eq!((f["TIMEOUT"].clone(), f["TIMEOUT SIDE"].clone(), f["TIMEOUTS LEFT"].clone(), f["TECH PAUSE"].clone()),
               (json!(""), json!(""), json!(2), json!("")));
}

// ---- TechPauseTests (the app's)

fn pause(on: bool) -> Value {
    json!({"source": "screen", "match": {"attackers": "left", "timeout": null, "tech_pause": on}})
}

#[test]
fn app_puts_the_banner_up_and_down() {
    let t = app();
    t.app.ingest(pause(true)).unwrap();
    assert_eq!(t.app.config.get()["tech_pause"], true);
    assert_eq!(fields(&t)["TECH PAUSE"], "1");
    t.app.ingest(pause(false)).unwrap();
    assert_eq!(t.app.config.get()["tech_pause"], false);
    t.app.ingest(json!({"source": "observer", "spectating": {"text": ""}, "timeout": null, "tech_pause": true})).unwrap();
    assert_eq!(t.app.config.get()["tech_pause"], true);
    t.app.ingest(json!({"source": "observer", "spectating": {"text": ""}, "timeout": null, "tech_pause": false})).unwrap();
    assert_eq!(t.app.config.get()["tech_pause"], false);
}

#[test]
fn app_leaves_one_put_up_by_hand_and_timeouts() {
    let t = app_with(json!({"tech_pause": true}));
    t.app.ingest(pause(false)).unwrap();
    assert_eq!(t.app.config.get()["tech_pause"], true);
    let t = app_with(json!({"timeout_call": "right"}));
    t.app.ingest(pause(true)).unwrap();
    assert_eq!(t.app.config.get()["tech_pause"], false);
    let t = app_with(json!({"auto_tech_pause": false}));
    t.app.ingest(pause(true)).unwrap();
    assert_eq!(t.app.config.get()["tech_pause"], false);
}

#[test]
fn banner_comes_down_when_readings_stop() {
    let t = app();
    t.app.ingest(pause(true)).unwrap();
    t.app.core.lock().tech_seen_at -= 20.0;
    t.app.refresh(true);
    assert_eq!(t.app.config.get()["tech_pause"], false);
}
