//! Port of apps/eafchud/tests/test_eafc.py: cams by team, the cam boxes and
//! HALF TIME, what the engine gets.

use scc_eafchud::app::{page, EafcApp};
use scc_eafchud::config;
use serde_json::{json, Value};
use std::sync::Arc;

struct T {
    app: Arc<EafcApp>,
    _dir: tempfile::TempDir,
}

impl Drop for T {
    fn drop(&mut self) {
        self.app.stop();
    }
}

fn setup(left: Value, right: Value) -> T {
    let dir = tempfile::tempdir().unwrap();
    let store = config::open(&dir.path().join("config.json"));
    let app = EafcApp::new(store, dir.path().to_path_buf(), config::web_dir());
    app.engine.stop();
    app.config.update(&json!({"left": left, "right": right})).unwrap();
    T { app, _dir: dir }
}

fn app_tests() -> T {
    setup(json!({"name": "St. Clair Saints", "player": "Hyper"}), json!({"name": "Fuel", "player": ""}))
}

fn cam(t: &T, peer: &str, team: &str, name: &str) -> Value {
    t.app
        .cam_post("/api/cam/poll", &json!({"id": peer, "team": team, "name": name, "label": "Cam", "wait": 0}), None)
        .unwrap()
}

fn fields(t: &T) -> Value {
    t.app.engine_snapshot()["fields"].clone()
}

#[test]
fn no_cams_no_boxes() {
    let t = app_tests();
    let f = fields(&t);
    assert_eq!((f["cam_left_has"].as_str(), f["cam_right_has"].as_str()), (Some(""), Some("")));
}

#[test]
fn one_team_joins_only_its_box() {
    let t = app_tests();
    let r = cam(&t, "c1", "fuel", "Max");
    assert_eq!(r["side"], "right");
    let names: Vec<&str> = r["teams"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["St. Clair Saints", "Fuel"]);
    let f = fields(&t);
    assert_eq!((f["cam_left_has"].as_str(), f["cam_right_has"].as_str()), (Some(""), Some("1")));
    assert_eq!(f["right_typed"], "Max");
    assert_eq!(t.app.cams.publishers()[0]["team"], "Fuel"); // (kept as Global has it)
}

#[test]
fn half_time_swaps_the_cams_not_the_teams() {
    let t = app_tests();
    cam(&t, "c1", "St. Clair Saints", "Hyper");
    t.app.half_time(None).unwrap();
    let f = fields(&t);
    assert_eq!((f["cam_left_has"].as_str(), f["cam_right_has"].as_str()), (Some(""), Some("1")));
    assert_eq!((f["cam_left_team"].as_str(), f["cam_right_team"].as_str()), (Some("Fuel"), Some("St. Clair Saints")));
    assert_eq!(f["left_team"], "St. Clair Saints"); // (the bug's top team is still Global left)
    assert_eq!(f["half"], "1");
    t.app.half_time(None).unwrap();
    let f = fields(&t);
    assert_eq!((f["cam_left_has"].as_str(), f["half"].as_str()), (Some("1"), Some("")));
}

#[test]
fn cam_follows_its_team_when_global_swaps() {
    let t = app_tests();
    cam(&t, "c1", "Fuel", "");
    t.app.config.update(&json!({"left": {"name": "Fuel"}, "right": {"name": "St. Clair Saints"}})).unwrap();
    let cfg = t.app.cfg();
    assert_eq!(t.app.box_cam("left", &cfg, None)["id"], "c1");
}

#[test]
fn name_typed_here_wins_and_hidden_cam() {
    let t = app_tests();
    cam(&t, "c1", "Fuel", "Max");
    t.app.set_name("right", Some(&json!("Maxwell"))).unwrap();
    assert_eq!(fields(&t)["right_typed"], "Maxwell");
    t.app.set_name("right", Some(&json!(""))).unwrap();
    assert_eq!(fields(&t)["right_typed"], "Max");
    t.app.set_hidden("right", true).unwrap();
    assert_eq!(fields(&t)["cam_right_has"], "");
    t.app.set_hidden("right", false).unwrap();
    assert_eq!(fields(&t)["cam_right_has"], "1");
}

#[test]
fn a_team_not_playing_shows_nowhere() {
    let t = app_tests();
    let r = cam(&t, "c1", "Someone Else", "");
    assert!(r["side"].is_null());
    let cfg = t.app.cfg();
    assert!(t.app.box_cam("left", &cfg, None).is_null());
    assert!(t.app.box_cam("right", &cfg, None).is_null());
}

// --- OverlayTests ---------------------------------------------------------------

fn overlay_tests() -> T {
    setup(json!({"name": "St. Clair Saints"}), json!({"name": "Fuel"}))
}

#[test]
fn the_engine_is_offered_the_overlay_as_a_game_hud_graphic() {
    let t = overlay_tests();
    let hud = &t.app.engine_snapshot()["hud"];
    assert_eq!(hud["graphics"], json!([{"id": "hud", "name": "In-game HUD", "path": "/overlay", "kind": "overlay"}]));
}

#[test]
fn overlay_page_is_served() {
    let t = overlay_tests();
    assert_eq!(page("/overlay"), Some("overlay.html"));
    for f in ["overlay.html", "assets/cam_border.png", "assets/cam_border_mask.svg"] {
        assert!(config::web_file(&t.app.web_dir, &t.app.data_dir, f).is_some(), "{}", f);
    }
}

#[test]
fn event_and_stage_from_global() {
    let t = overlay_tests();
    let g = json!({"left": {"name": "St. Clair Saints"}, "right": {"name": "Fuel"}, "event": "NACE", "stage": "Grand Finals"});
    let offline = |_: &str| -> Result<Vec<u8>, String> { Err("offline".into()) };
    t.app.engine_apply_global(&g, &offline).unwrap();
    let cfg = t.app.cfg();
    assert_eq!((cfg["event"].as_str(), cfg["stage"].as_str()), (Some("NACE"), Some("Grand Finals")));
}

#[test]
fn cam_reports_are_logged_once() {
    let t = overlay_tests();
    t.app.cam_post("/api/cam/poll", &json!({"id": "c1", "team": "Fuel", "label": "Cam", "wait": 0}), None).unwrap();
    let before = t.app.log.since(0).last().map(|l| l["id"].as_u64().unwrap()).unwrap_or(0);
    for _ in 0..3 {
        t.app.cam_post("/api/cam/report", &json!({"id": "page", "cam": "c1", "box": "right", "state": "playing"}), None).unwrap();
    }
    let lines: Vec<String> = t
        .app
        .log
        .since(before)
        .iter()
        .map(|l| l["message"].as_str().unwrap().to_string())
        .filter(|m| m.contains("cam is playing"))
        .collect();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("Fuel's cam is playing in the right box"));
    assert!(t
        .app
        .cam_post("/api/cam/report", &json!({"id": "page", "cam": "c1", "box": "middle", "state": "playing"}), None)
        .is_err());
}

// --- more than the Python tests: the teams from Global, logos, rosters -----------

#[test]
fn global_teams_logos_and_player_one() {
    let t = overlay_tests();
    let g = json!({"left": {"name": "Saints", "short": "SAINTSXYZ", "color": "#ff0000", "logo_url": "http://e/l.png"},
                   "right": {"name": "Fuel", "logo_url": "http://e/bad.png"}});
    let fetch = |u: &str| -> Result<Vec<u8>, String> {
        if u.ends_with("/api/roster/links") {
            Ok(br#"{"sides": {"left": {"members": [{"name": "", "ign": ""}, {"name": "", "ign": "hyper"}]}}}"#.to_vec())
        } else if u.contains("bad") {
            Err("HTTP Error 404: Not Found".into())
        } else {
            Ok(b"\x89PNG....".to_vec())
        }
    };
    assert_eq!(t.app.engine_apply_global(&g, &fetch).unwrap(), "left: Saints, right: Fuel");
    let cfg = t.app.cfg();
    assert_eq!(cfg["left"]["short"], "SAINTSXY");
    assert_eq!(cfg["left"]["player"], "hyper");
    assert_eq!(cfg["left"]["logo"], "logos/engine-left-SAINTSXYZ.png");
    assert!(t.app.data_dir.join("logos/engine-left-SAINTSXYZ.png").is_file());
    assert_eq!(cfg["right"]["logo"], "");
    let none = |_: &str| -> Result<Vec<u8>, String> { Err("x".into()) };
    assert_eq!(
        t.app.engine_apply_global(&json!({"event": "E"}), &none).unwrap_err(),
        "The engine's Global configuration has no teams yet"
    );
    assert_eq!(t.app.cfg()["event"], "E");
}
