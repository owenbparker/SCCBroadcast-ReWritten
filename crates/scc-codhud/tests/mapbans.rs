//! apps/codhud/tests/test_mapbans.py: VetoTests and ArtTests (the CDL veto,
//! the picks board, map pictures). RouteTests is in tests/app.rs.

mod common;

use scc_codhud::config::{defaults, merge, Config, Dirs};
use scc_codhud::mapbans::{self, Art};
use serde_json::{json, Value};

fn cfg(map_bans: Value) -> Value {
    merge(&defaults(), &json!({"map_bans": map_bans}))
}

fn dirs(data: &std::path::Path) -> Dirs {
    Dirs::new(data.to_path_buf(), common::web())
}

fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(|s| s.as_str()).collect()
}

#[test]
fn current_pool_is_cdl_2027() {
    let pools = mapbans::pools(&cfg(json!({})));
    let get = |m: &str| pools.iter().find(|p| p.0 == m).unwrap().1.clone();
    assert_eq!(strs(&get("hp")), ["Lotus", "Lithium", "Munition", "Reactor U92", "Rooftops", "Sentry"]);
    assert_eq!(strs(&get("snd")), ["Coal", "Lotus", "Munition", "Reactor U92", "Rooftops", "Silkworm"]);
    assert_eq!(strs(&get("hij")), ["Lotus", "Lithium", "Munition"]);
    assert_eq!(mapbans::mode_name(&cfg(json!({})), "hij"), "Hijack");
    assert_eq!(mapbans::mode_name(&cfg(json!({"game": "bo7"})), "hij"), "Overload");
}

#[test]
fn bo5_order() {
    let steps = mapbans::steps(&cfg(json!({"team_a": "right"})), 5);
    let got: Vec<Value> = steps.iter().map(|s| json!([s["action"], s["team"], s["mode"], s["game"]])).collect();
    assert_eq!(
        Value::Array(got),
        json!([["ban", "right", "hp", null], ["ban", "left", "hp", null], ["pick", "right", "hp", 1], ["pick", "left", "hp", 4],
               ["ban", "left", "snd", null], ["ban", "right", "snd", null], ["pick", "left", "snd", 2], ["pick", "right", "snd", 5],
               ["ban", "right", "hij", null], ["ban", "left", "hij", null], ["decider", null, "hij", 3]])
    );
    let sides: Vec<&Value> = steps.iter().filter(|s| scc_core::pyjson::truthy(&s["game"])).map(|s| &s["side_team"]).collect();
    assert_eq!(sides, [&json!("left"), &json!("right"), &json!("right"), &json!("left"), &json!("left")]);
}

#[test]
fn bo3_and_bo7_decide_every_game() {
    for n in [3u8, 7] {
        let steps = mapbans::steps(&cfg(json!({})), n);
        let mut got: Vec<i64> = steps.iter().filter_map(|s| s["game"].as_i64()).collect();
        got.sort();
        assert_eq!(got, (1..=n as i64).collect::<Vec<_>>());
        let modes: Vec<String> = (1..=n as i64)
            .map(|i| steps.iter().find(|s| s["game"].as_i64() == Some(i)).unwrap()["mode"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(strs(&modes), mapbans::mode_order(n));
    }
}

#[test]
fn hijack_decider_is_the_map_left() {
    let mut steps: Vec<Value> = vec![json!({}); 8];
    steps.push(json!({"map": "Lotus"}));
    steps.push(json!({"map": "Munition"}));
    let c = cfg(json!({"bo5": {"steps": steps}}));
    let st = mapbans::steps(&c, 5);
    assert_eq!((&st[10]["map"], st[10].get("auto")), (&json!("Lithium"), Some(&json!(true))));
    let g = mapbans::games(&c, 5);
    assert_eq!(g[2]["map"], "Lithium");
    assert_eq!(g[2]["decider"], true);
}

#[test]
fn unknown_maps_are_dropped_and_custom_ones_kept() {
    let st = mapbans::steps(&cfg(json!({"bo5": {"steps": [{"map": "Nuketown"}, {"map": "Rust"}]}, "custom": ["Rust"]})), 5);
    assert_eq!(st[0]["map"], "");
    assert_eq!(st[1]["map"], "Rust");
}

#[test]
fn results_pick_the_winner() {
    let c = cfg(json!({"results": {"1": {"left": 250, "right": 201}, "2": {"left": 3, "right": 6},
                                   "3": {"left": 1, "right": 1, "winner": "right"}, "4": {"left": "x"}}}));
    let g = mapbans::games(&c, 5);
    let winners: Vec<&Value> = g.iter().map(|x| &x["winner"]).collect();
    assert_eq!(winners, [&json!("left"), &json!("right"), &json!("right"), &Value::Null, &Value::Null]);
    assert_eq!(g[3]["score"], json!({"left": null, "right": null}));
}

#[test]
fn view_puts_team_a_on_top() {
    let tmp = tempfile::tempdir().unwrap();
    let d = dirs(tmp.path());
    let art = Art { dirs: &d };
    let v = art.view(&cfg(json!({"team_a": "right", "bo5": {"steps": [{"map": "Lotus"}, {"map": "Sentry"}]}})), &json!(5), "#D50537");
    assert_eq!((&v["team_a"], &v["team_b"]), (&json!("right"), &json!("left")));
    assert_eq!(v["bans"][0]["team"], "right");
    assert_eq!(v["bans"][0]["cells"][0]["map"], "Lotus");
    assert_eq!(v["bans"][1]["cells"][0]["map"], "Sentry");
    assert_eq!(v["games"].as_array().unwrap().len(), 5);
    // A best of 7 has no Team B bans.
    let v7 = art.view(&cfg(json!({})), &json!(7), "#D50537");
    assert!(v7["bans"][1]["cells"].as_array().unwrap().iter().all(|c| c["none"] == true));
}

#[test]
fn old_config_gets_map_bans() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.json");
    let mut old = defaults();
    old.as_object_mut().unwrap().remove("map_bans");
    std::fs::write(&path, old.to_string()).unwrap();
    let c = Config::open(&path).get();
    assert_eq!(c["map_bans"]["game"], "mw4");
    assert!(c["map_bans"]["pools"].is_null());
}

#[test]
fn add_and_remove_a_picture() {
    let tmp = tempfile::tempdir().unwrap();
    let d = dirs(tmp.path());
    let art = Art { dirs: &d };
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let url = art.save(&json!("Reactor U92"), &json!(png)).unwrap();
    assert!(url.starts_with("/map-art/reactor-u92?v="), "{url}");
    let file = d.art().join("reactor-u92.png");
    assert!(file.is_file());
    assert_eq!(art.by_slug("reactor-u92"), Some(file.clone()));
    art.save(&json!("Reactor U92"), &json!("")).unwrap();
    assert!(!file.exists());
    // The pictures that come with the HUD stay.
    assert!(art.path("Den").is_some());
}
