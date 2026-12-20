//! apps/codhud/tests/test_cod.py: ConfigTests, PortTests, PrimaryColourTests.

use scc_codhud::app::primary_colour;
use scc_codhud::config::{defaults, set_path, Config};
use serde_json::{json, Value};

#[test]
fn old_settings_dropped() {
    // A config.json from an older build (the glow, gradient and BO7 title)
    // keeps what still applies and drops the rest.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.json");
    std::fs::write(
        &path,
        json!({"highlights": {"opacity": 0.3}, "scorebox": {}, "title": {"maps": true},
               "detector": {"enabled": false},
               "match": {"left": {"name": "FUEL", "record": "SEASON RECORD"}, "maps": [], "map_count": 7, "best_of": 7}})
        .to_string(),
    )
    .unwrap();
    let cfg = Config::open(&path).get();
    assert!(cfg.get("highlights").is_none());
    assert!(cfg.get("title").is_none());
    assert_eq!(cfg["detector"]["enabled"], false);
    assert_eq!(cfg["match"]["left"]["name"], "FUEL");
    assert!(cfg["match"]["left"].get("record").is_none());
    assert!(cfg["match"].get("maps").is_none());
    assert_eq!(cfg["match"]["best_of"], 7);
}

#[test]
fn set_path_works_on_a_copy() {
    let d = defaults();
    let mut cfg = d.clone();
    set_path(&mut cfg, "names.rows.2.w", json!(500)).unwrap();
    assert_eq!(cfg["names"]["rows"][2]["w"], 500);
    assert_eq!(d["names"]["rows"][2]["w"], 338);
}

#[test]
fn old_port_moves_off_the_league_cam_port() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.json");
    std::fs::write(&path, r#"{"http_port": 8779}"#).unwrap();
    assert_eq!(Config::open(&path).get()["http_port"], 8780);
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["http_port"], 8780);
    assert_eq!(defaults()["http_port"], 8780);
}

#[test]
fn primary_default_is_the_green() {
    assert_eq!(primary_colour(&defaults()), "#00542C");
}

#[test]
fn primary_own_and_global() {
    let mut cfg = defaults();
    cfg["overlay"]["colour"] = json!("#7a1fd6");
    assert_eq!(primary_colour(&cfg), "#7A1FD6");
    cfg["overlay"]["global_colour"] = json!(true);
    assert_eq!(primary_colour(&cfg), "#7A1FD6"); // (no Global colour seen yet)
    cfg["overlay"]["global_accent"] = json!("#ffc52a");
    assert_eq!(primary_colour(&cfg), "#FFC52A");
    cfg["overlay"]["colour"] = json!("nonsense");
    cfg["overlay"]["global_colour"] = json!(false);
    assert_eq!(primary_colour(&cfg), "#00542C");
}

#[test]
fn old_settings_keep_everything() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.json");
    let mut old = defaults();
    for k in ["colour", "global_colour", "global_accent"] {
        old["overlay"].as_object_mut().unwrap().remove(k);
    }
    old["match"]["left"]["name"] = json!("KEEP ME");
    old["overlay"]["plates"] = json!(false);
    std::fs::write(&path, old.to_string()).unwrap();
    let c = Config::open(&path).get();
    assert_eq!(c["match"]["left"]["name"], "KEEP ME");
    assert_eq!(c["overlay"]["plates"], false);
    assert_eq!(c["overlay"]["colour"], "#00542C");
}
