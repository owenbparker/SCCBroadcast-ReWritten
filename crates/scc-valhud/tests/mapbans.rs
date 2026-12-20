//! Port of apps/valhud/tests/test_mapbans.py: the veto (pool, Bo1/Bo3 order,
//! the decider) and the map bans routes.
mod common;

use common::*;
use scc_valhud::{config, mapbans};
use serde_json::{json, Value};

fn cfg(map_bans: Value) -> Value {
    scc_core::store::merge(&config::defaults(), &json!({"map_bans": map_bans}), &[])
}

fn pairs(steps: &[Value]) -> Vec<(String, Value)> {
    steps.iter().map(|s| (s["action"].as_str().unwrap().to_string(), s["team"].clone())).collect()
}

#[test]
fn default_pool_is_the_vct_pool() {
    let (pool, team_a) = mapbans::settings(&cfg(json!({})));
    assert_eq!(pool, mapbans::VCT_POOL.to_vec());
    assert_eq!(team_a, "left");
    assert_eq!(mapbans::VCT_POOL.len(), 7);
}

#[test]
fn bo3_order() {
    let steps = mapbans::steps(&cfg(json!({"team_a": "right"})), "3");
    let want: Vec<(String, Value)> = [("ban", json!("right")), ("ban", json!("left")), ("pick", json!("right")), ("pick", json!("left")),
                                      ("ban", json!("right")), ("ban", json!("left")), ("decider", Value::Null)]
        .into_iter().map(|(a, t)| (a.to_string(), t)).collect();
    assert_eq!(pairs(&steps), want);
    let sides: Vec<Value> = steps.iter().map(|s| s["side_team"].clone()).collect();
    assert_eq!(sides, vec![Value::Null, Value::Null, json!("left"), json!("right"), Value::Null, Value::Null, json!("right")]);
}

#[test]
fn bo1_order() {
    let steps = mapbans::steps(&cfg(json!({})), "1");
    let want: Vec<(String, Value)> = (0..3).flat_map(|_| [("ban".to_string(), json!("left")), ("ban".to_string(), json!("right"))]).collect();
    assert_eq!(pairs(&steps[..6]), want);
    assert_eq!((steps[6]["action"].as_str(), steps[6]["side_team"].as_str()), (Some("decider"), Some("left")));
}

#[test]
fn decider_is_the_last_map_left() {
    let chosen = ["Abyss", "Bind", "Corrode", "Haven", "Lotus", "Summit"];
    let mut st: Vec<Value> = chosen.iter().map(|m| json!({"map": m})).collect();
    st.push(json!({"side": "attack"}));
    let steps = mapbans::steps(&cfg(json!({"bo1": {"steps": st}})), "bo1");
    assert_eq!(steps[6]["map"], "Sunset");
    assert_eq!(steps[6]["auto"], true);
    assert_eq!(steps[6]["side"], "attack");
    let st: Vec<Value> = chosen[..5].iter().map(|m| json!({"map": m})).collect();
    let steps = mapbans::steps(&cfg(json!({"bo1": {"steps": st}})), "bo1");
    assert_eq!(steps[6]["map"], "");
}

#[test]
fn any_map_can_be_in_the_pool() {
    let (pool, _) = mapbans::settings(&cfg(json!({"pool": ["Split", "Ascent", "Nowhere"]})));
    assert_eq!(pool, vec!["Ascent", "Split"]);
}

#[test]
fn map_bans_endpoints() {
    let port = free_port();
    let t = app_with(json!({"http_port": port, "https_port": free_port()}));
    t.app.map_art.hold_downloads(); // (no downloads in tests)
    scc_valhud::server::start(&t.app).unwrap();
    let s = post(port, "/api/config", &json!({"map_bans": {"team_a": "right", "bo3": {
        "steps": [{"map": "Abyss"}, {"map": "Bind"}, {"map": "Haven", "side": "defence"}]}}}));
    assert_eq!(s["map_bans"]["bo3"][2]["map"], "Haven");
    let v = get(port, "/api/map-bans?bo=3").json();
    assert_eq!(v["steps"][2]["team"], "right");
    assert_eq!(v["steps"][0]["art"], "/map-art/Abyss");
    assert!(get_follow(port, "/map-bans?bo=1").1.text().contains("MAP BANS"));
    for m in ["Abyss", "Ascent", "Haven"] {
        let r = get(port, &format!("/map-art/{m}"));
        assert!(r.status == 200 && !r.body.is_empty(), "{m}");
    }
    let snap = t.app.engine_snapshot();
    let ids: Vec<&str> = snap["hud"]["graphics"].as_array().unwrap().iter().map(|g| g["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"map-bans-bo1"));
    assert!(ids.contains(&"map-bans-bo3"));
}
