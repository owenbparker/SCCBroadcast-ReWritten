//! Port of apps/valhud/tests/test_series.py: the series moving on by itself
//! (maps from Map Bans, won maps, clearing, timeouts back, kills, aces,
//! first kills) and maps set by hand (ManualMapsTests).
mod common;

use scc_core::store::JsonStore;
use scc_valhud::config::{self, Dirs};
use scc_valhud::demo::DemoGame;
use scc_valhud::game;
use scc_valhud::series::{self, Series};
use serde_json::{json, Map, Value};
use std::sync::Arc;

fn state(left: i64, right: i64) -> Value {
    let mut s = game::empty_state();
    s["connected"] = json!(true);
    s["match"]["score"] = json!({"left": left, "right": right});
    s["players"][0]["name"] = json!("Bolt");
    s
}

struct S {
    _tmp: tempfile::TempDir,
    cfg: Arc<JsonStore>,
    series: Series,
}

fn setup() -> S {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = Arc::new(config::open(&tmp.path().join("config.json")));
    let series = Series::new(cfg.clone(), scc_core::log::get("valhud-test"));
    S { _tmp: tmp, cfg, series }
}

fn fmap(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

impl S {
    fn watch(&mut self, s: Value, fields: &Map<String, Value>) -> Value {
        self.series.watch(&s, fields).unwrap_or(s)
    }
    fn up(&self, v: Value) {
        self.cfg.update(&v).unwrap();
    }
    fn get(&self) -> Value {
        self.cfg.get()
    }
}

fn names(maps: &Value, key: &str) -> Vec<String> {
    maps.as_array().unwrap().iter().map(|m| m[key].as_str().unwrap_or("").to_string()).collect()
}

fn steps(maps: &[&str]) -> Value {
    Value::Array(maps.iter().map(|m| json!({"map": m})).collect())
}

#[test]
fn map_winner() {
    assert_eq!(series::map_winner(12, 12), None);
    assert_eq!(series::map_winner(13, 12), None);
    assert_eq!(series::map_winner(13, 11), Some("left"));
    assert_eq!(series::map_winner(5, 13), Some("right"));
    assert_eq!(series::map_winner(15, 13), Some("left"));
    assert_eq!(series::map_winner(14, 13), None);
}

#[test]
fn maps_from_bans() {
    let mut t = setup();
    t.up(json!({"best_of": 3, "map_bans": {"team_a": "left", "bo3": {"steps": steps(&["Abyss", "Bind", "Haven", "Lotus", "Corrode", "Summit", ""])}}}));
    t.series.sync_maps();
    let maps = t.get()["maps"].clone();
    assert_eq!(names(&maps, "name"), ["Haven", "Lotus", "Sunset"]);
    assert_eq!(names(&maps, "picked_by"), ["left", "right", ""]);
}

#[test]
fn demo_match_maps_follow_map_bans() {
    let tmp = tempfile::tempdir().unwrap();
    let store = config::open(&tmp.path().join("config.json"));
    store.update(&json!({"best_of": 3, "output_dir": tmp.path().join("out").to_string_lossy(),
                         "map_bans": {"team_a": "left", "bo3": {"steps": steps(&["Abyss", "Bind", "Corrode", "Haven", "Lotus", "Summit", ""])}}})).unwrap();
    let app = scc_valhud::app::HudApp::new(store, Dirs::new(tmp.path().to_path_buf(), config::web_dir()),
                                           Some(DemoGame::new(4.0, Some(1), "left", "Ascent", 5)));
    app.refresh(true);
    let maps = app.config.get()["maps"].clone();
    app.stop();
    assert_eq!(names(&maps, "name"), ["Corrode", "Haven", "Sunset"]);
    assert_eq!(names(&maps, "picked_by"), ["left", "right", ""]);
}

#[test]
fn a_won_map_and_the_next_agent_select() {
    let mut t = setup();
    t.up(json!({"best_of": 3, "current_map": 0}));
    let fields = fmap(json!({"LEFT P1 K": 20}));
    for (l, r) in [(10, 11), (11, 11), (12, 11)] {
        t.watch(state(l, r), &fields);
    }
    assert_eq!(t.get()["left"]["wins"], 0);
    let shown = t.watch(state(13, 11), &fields);
    let cfg = t.get();
    assert_eq!(cfg["left"]["wins"], 1);
    assert_eq!(cfg["maps"][0]["winner"], "left");
    assert_eq!(cfg["maps"][0]["score"], json!({"left": 13, "right": 11}));
    assert_eq!(shown["players"][0]["name"], "Bolt");
    // The GFX Engine saves it: the map's own score, winner and stats.
    let end = t.series.game_end.clone().unwrap();
    assert_eq!((&end["score"], &end["winner"], &end["fields"]["LEFT P1 K"]), (&json!({"left": 13, "right": 11}), &json!("left"), &json!(20)));
    t.watch(state(13, 11), &fields);
    assert_eq!(t.series.game_end.as_ref().unwrap()["key"], end["key"]); // (one game)
    assert_eq!(t.get()["left"]["wins"], 1);
    t.series.won_at -= series::CLEAR_AFTER;
    let shown = t.watch(state(13, 11), &fmap(json!({"LEFT P1 K": 0})));
    assert_eq!(shown["players"][0]["name"], "");
    assert_eq!(t.series.stats, Some(fields.clone()));
    assert!(t.series.agent_select_started());
    assert_eq!(t.get()["current_map"], 1);
    assert!(t.series.stats.is_none());
    assert_eq!(t.watch(state(0, 0), &fields)["players"][0]["name"], "Bolt");
}

#[test]
fn timeouts_back_to_two_when_a_game_is_over() {
    let mut t = setup();
    t.up(json!({"best_of": 3, "current_map": 0, "timeouts": {"left": 0, "right": 1}, "timeout_call": "right"}));
    for (l, r) in [(12, 11), (13, 11)] {
        t.watch(state(l, r), &Map::new());
    }
    let cfg = t.get();
    assert_eq!((cfg["timeouts"].clone(), cfg["timeout_call"].clone()), (json!({"left": 2, "right": 2}), json!("")));
    t.series.agent_select_started();
    t.up(json!({"timeouts": {"left": 1, "right": 0}}));
    t.watch(state(0, 0), &Map::new());
    for (l, r) in [(11, 12), (11, 13)] {
        t.watch(state(l, r), &Map::new());
    }
    assert_eq!(t.get()["timeouts"], json!({"left": 2, "right": 2}));
}

#[test]
fn timeouts_back_at_a_new_match() {
    let mut t = setup();
    t.up(json!({"best_of": 1, "current_map": 0}));
    t.watch(state(12, 11), &Map::new());
    t.watch(state(13, 11), &Map::new());
    t.up(json!({"timeouts": {"left": 1, "right": 0}, "tech_pause": true}));
    assert!(t.series.agent_select_started());
    let cfg = t.get();
    assert_eq!((cfg["timeouts"].clone(), cfg["tech_pause"].clone()), (json!({"left": 2, "right": 2}), json!(false)));
}

#[test]
fn sudden_death_overtime() {
    let mut t = setup();
    t.up(json!({"best_of": 3, "current_map": 0}));
    for (l, r) in [(12, 12), (12, 13)] {
        t.watch(state(l, r), &Map::new());
    }
    assert_eq!(t.get()["right"]["wins"], 0);
    t.series.agent_select_started();
    let cfg = t.get();
    assert_eq!(cfg["maps"][0]["winner"], "right");
    assert_eq!(cfg["maps"][0]["score"], json!({"left": 12, "right": 13}));
    assert_eq!((cfg["right"]["wins"].clone(), cfg["current_map"].clone()), (json!(1), json!(1)));
}

#[test]
fn a_misread_score_wins_nothing() {
    let mut t = setup();
    t.watch(state(3, 2), &Map::new());
    t.watch(state(13, 2), &Map::new());
    assert_eq!(t.get()["left"]["wins"], 0);
}

#[test]
fn round_kills() {
    let mut t = setup();
    let mut s = state(0, 0);
    s["match"]["phase"] = json!("combat");
    s["players"][0]["kills"] = json!(4);
    t.series.round_kills(&mut s);
    assert_eq!(s["players"][0]["round_kills"], 0);
    s["players"][0]["kills"] = json!(6);
    t.series.round_kills(&mut s);
    assert_eq!(s["players"][0]["round_kills"], 2);
    s["match"]["score"] = json!({"left": 1, "right": 0});
    s["match"]["round"] = json!(2);
    s["match"]["phase"] = json!("buy");
    t.series.round_kills(&mut s);
    assert_eq!(s["players"][0]["round_kills"], 0);
}

#[test]
fn spent_in_the_buy_phase() {
    let mut t = setup();
    let mut s = state(1, 0);
    s["match"]["phase"] = json!("buy");
    s["match"]["round"] = json!(2);
    s["players"][0]["credits"] = json!(3900);
    t.series.round_kills(&mut s);
    assert_eq!(s["players"][0]["spent"], 0);
    s["players"][0]["credits"] = json!(400);
    t.series.round_kills(&mut s);
    assert_eq!(s["players"][0]["spent"], 3500);
    s["players"][0]["credits"] = json!(1400);
    t.series.round_kills(&mut s);
    assert_eq!(s["players"][0]["spent"], 2500);
    s["match"]["phase"] = json!("combat");
    t.series.round_kills(&mut s);
    assert_eq!(s["players"][0]["spent"], 0);
}

#[test]
fn ace() {
    let mut t = setup();
    let mut s = state(0, 0);
    s["match"]["phase"] = json!("combat");
    s["match"]["round"] = json!(1);
    s["players"][6]["kills"] = json!(1);
    t.series.round_kills(&mut s);
    assert!(s["match"].get("ace").is_none());
    s["players"][2]["kills"] = json!(5);
    t.series.round_kills(&mut s);
    assert_eq!(s["match"]["ace"], json!({"team": "left", "slot": 3, "round": 1, "n": 1}));
    s["match"]["phase"] = json!("end");
    t.series.round_kills(&mut s);
    assert_eq!(s["match"]["ace"]["slot"], 3);
    s["match"]["round"] = json!(2);
    s["match"]["phase"] = json!("buy");
    t.series.round_kills(&mut s);
    assert!(s["match"].get("ace").is_none());
    t.up(json!({"team_size": 2}));
    s["match"]["phase"] = json!("combat");
    t.series.round_kills(&mut s);
    s["players"][6]["kills"] = json!(3);
    t.series.round_kills(&mut s);
    assert_eq!(s["match"]["ace"], json!({"team": "right", "slot": 2, "round": 2, "n": 2}));
}

#[test]
fn first_kills() {
    let mut t = setup();
    let mut s = state(0, 0);
    let mut step = |t: &mut S, phase: &str, k1: Option<i64>, k6: Option<i64>, rnd: Option<i64>| -> (Value, Map<String, Value>) {
        s["match"]["phase"] = json!(phase);
        if let Some(r) = rnd {
            s["match"]["round"] = json!(r);
        }
        if let Some(k) = k1 {
            s["players"][0]["kills"] = json!(k);
        }
        if let Some(k) = k6 {
            s["players"][5]["kills"] = json!(k);
        }
        t.series.round_kills(&mut s);
        (s.clone(), game::fields(&s, &t.get()))
    };
    step(&mut t, "buy", None, None, Some(1));
    step(&mut t, "combat", None, None, None);
    step(&mut t, "combat", None, Some(1), None);
    step(&mut t, "combat", Some(1), Some(2), None);
    let (st, _) = step(&mut t, "buy", None, None, Some(2));
    assert_eq!((st["players"][0]["first_kills"].clone(), st["players"][5]["first_kills"].clone()), (json!(0), json!(1)));
    step(&mut t, "combat", None, None, None);
    let (_, f) = step(&mut t, "combat", Some(2), None, None);
    step(&mut t, "combat", None, Some(3), None);
    assert_eq!((f["LEFT P1 FK"].clone(), f["RIGHT P1 FK"].clone()), (json!(1), json!(1)));
    step(&mut t, "buy", None, None, Some(3));
    step(&mut t, "combat", Some(3), Some(4), None);
    let (_, f) = step(&mut t, "buy", None, None, Some(4));
    assert_eq!((f["LEFT P1 FK"].clone(), f["RIGHT P1 FK"].clone()), (json!(1), json!(1)));
    let (_, f) = step(&mut t, "buy", Some(0), Some(0), Some(1));
    assert_eq!((f["LEFT P1 FK"].clone(), f["RIGHT P1 FK"].clone()), (json!(0), json!(0)));
}

// ---- ManualMapsTests

fn manual() -> S {
    let t = setup();
    t.up(json!({"best_of": 3, "current_map": 1, "maps": [
        {"name": "Haven", "picked_by": "left", "winner": "right", "score": {"left": 9, "right": 13}},
        {"name": "Lotus", "picked_by": "right", "winner": "", "score": null},
        {"name": "Sunset", "picked_by": "", "winner": "", "score": null}],
        "right": {"wins": 1}}));
    t
}

impl S {
    fn edit(&self, maps: Vec<Value>, current: Option<Value>) -> Value {
        let changes = series::edit_maps(&self.get(), &maps, current.as_ref());
        self.up(changes);
        self.get()
    }
    fn maps(&self) -> Vec<Value> {
        self.get()["maps"].as_array().unwrap().clone()
    }
}

fn set(m: &mut Value, v: Value) {
    for (k, x) in v.as_object().unwrap() {
        m[k] = x.clone();
    }
}

#[test]
fn fixing_a_wrong_result_moves_the_series_score() {
    let t = manual();
    let mut maps = t.maps();
    set(&mut maps[0], json!({"score": {"left": 14, "right": 12}, "winner": "left", "manual": true}));
    let cfg = t.edit(maps, None);
    assert_eq!(cfg["maps"][0]["score"], json!({"left": 14, "right": 12}));
    assert_eq!(cfg["maps"][0]["manual"], true);
    assert_eq!((cfg["left"]["wins"].clone(), cfg["right"]["wins"].clone()), (json!(1), json!(0)));
}

#[test]
fn a_missed_map_typed_in() {
    let t = manual();
    let mut maps = t.maps();
    set(&mut maps[1], json!({"score": {"left": "13", "right": "7"}, "winner": "left", "manual": true}));
    let cfg = t.edit(maps, None);
    assert_eq!(cfg["maps"][1]["score"], json!({"left": 13, "right": 7}));
    assert_eq!((cfg["left"]["wins"].clone(), cfg["right"]["wins"].clone()), (json!(1), json!(1)));
    let f = game::fields(&game::empty_state(), &cfg);
    assert_eq!((f["MAP 2 NAME"].clone(), f["MAP 2 SCORE LEFT"].clone(), f["MAP 2 SCORE RIGHT"].clone()), (json!("Lotus"), json!(13), json!(7)));
    assert_eq!(f["MAP 2 WINNER"], cfg["left"]["tricode"]);
    assert_eq!(f["MAP 3 SCORE LEFT"], "");
}

#[test]
fn remove_and_reorder() {
    let t = manual();
    let maps = t.maps();
    let cfg = t.edit(vec![maps[1].clone(), maps[0].clone()], Some(json!(0)));
    assert_eq!(names(&cfg["maps"], "name"), ["Lotus", "Haven"]);
    assert_eq!(cfg["current_map"], 0);
    assert_eq!(cfg["right"]["wins"], 1);
    let cfg = t.edit(vec![cfg["maps"][0].clone()], None);
    assert_eq!(cfg["right"]["wins"], 0);
}

#[test]
fn the_reader_leaves_a_manual_map_alone() {
    let mut t = manual();
    let mut maps = t.maps();
    set(&mut maps[1], json!({"score": {"left": 13, "right": 11}, "winner": "left", "manual": true}));
    t.edit(maps, None);
    for (l, r) in [(11, 12), (12, 12), (12, 13), (12, 14)] {
        t.watch(state(l, r), &Map::new());
    }
    let cfg = t.get();
    assert_eq!(cfg["maps"][1]["winner"], "left");
    assert_eq!(cfg["maps"][1]["score"], json!({"left": 13, "right": 11}));
    assert_eq!((cfg["left"]["wins"].clone(), cfg["right"]["wins"].clone()), (json!(1), json!(1)));
    assert!(t.series.won_at != 0.0);
    let mut maps = t.maps();
    maps[1].as_object_mut().unwrap().remove("manual");
    set(&mut maps[1], json!({"winner": "", "score": null}));
    t.edit(maps, None);
    t.series = Series::new(t.cfg.clone(), scc_core::log::get("valhud-test"));
    for (l, r) in [(12, 12), (12, 13), (12, 14)] {
        t.watch(state(l, r), &Map::new());
    }
    let cfg = t.get();
    assert_eq!(cfg["maps"][1]["winner"], "right");
    assert_eq!(cfg["maps"][1]["score"], json!({"left": 12, "right": 14}));
}

#[test]
fn map_bans_keep_a_manual_map() {
    let mut t = manual();
    let mut maps = t.maps();
    set(&mut maps[0], json!({"name": "Bind", "manual": true}));
    t.edit(maps, None);
    t.up(json!({"map_bans": {"team_a": "left", "bo3": {"steps": steps(&["Abyss", "Ascent", "Haven", "Lotus", "Corrode", "Summit", ""])}}}));
    t.series.sync_maps();
    assert_eq!(t.get()["maps"][0]["name"], "Bind");
    assert_eq!(t.get()["maps"][0]["score"], json!({"left": 9, "right": 13}));
}

#[test]
fn clean_map() {
    let m = series::clean_map(&json!({"name": "Pearl", "winner": "up", "score": {"left": "x"}, "picked_by": 3}));
    assert_eq!(m, json!({"name": "Pearl", "picked_by": "", "winner": "", "score": null}));
    assert_eq!(series::clean_map(&json!({"score": {"left": "", "right": ""}}))["score"], Value::Null);
}
