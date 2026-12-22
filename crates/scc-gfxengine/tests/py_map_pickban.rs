//! Port of apps/gfxengine/tests/test_map_pickban.py: the "Map Pick-Ban (New)"
//! SCC graphic (one group per map's pod, each flying in as one piece at its
//! own time). Its page side (runtime.js, composer.js) is the Python app's.

mod common;

use common::root;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const NAME: &str = "Map Pick-Ban (New)";

fn project() -> Value {
    scc_core::pyjson::loads(&std::fs::read_to_string(root().join("starter").join("project.json")).unwrap()).unwrap()
}

fn layers(project: &Value) -> Vec<Value> {
    let comp = project["compositions"].as_array().unwrap().iter().find(|c| c["name"] == NAME).unwrap();
    comp["layers"].as_array().unwrap().clone()
}

#[test]
fn pods_fly_in_one_by_one() {
    let mut pods: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for l in layers(&project()) {
        pods.entry(l["group"].as_str().unwrap().to_string()).or_default().push(l);
    }
    assert_eq!(pods.len(), 7);
    let mut starts: Vec<(i64, i64)> = vec![];
    for (g, ls) in &pods {
        let first = &ls[0]["anim"]["in"];
        assert_eq!(first["type"], "fly-up");
        assert!(ls.iter().all(|l| &l["anim"]["in"] == first), "{g}"); // (the pod moves as one piece)
        let x = ls.iter().map(|l| l["x"].as_f64().unwrap()).fold(f64::MAX, f64::min);
        starts.push((x as i64, first["delay"].as_i64().unwrap()));
    }
    starts.sort();
    assert!(starts.windows(2).all(|w| w[0].1 < w[1].1), "{starts:?}"); // left to right, one after another
}

#[test]
fn fields_and_files() {
    let project = project();
    let layers = layers(&project);
    let fields: BTreeSet<&str> = layers.iter().filter_map(|l| l["field"].as_str()).collect();
    for n in 1..8 {
        for f in [format!("Map {n}"), format!("Map {n} action"), format!("Map {n} picture")] {
            assert!(fields.contains(f.as_str()), "{f}");
        }
    }
    for l in &layers {
        for key in ["src", "mask"] {
            if let Some(src) = l.get(key).and_then(Value::as_str).filter(|s| s.starts_with("assets/")) {
                assert!(root().join("starter").join(src).is_file(), "{src}");
            }
        }
    }
    assert!(project["pack_new"].as_array().unwrap().contains(&json!(NAME)));
}

#[test]
fn page_knows_the_fly_ins() {
    let js = std::fs::read_to_string(root().join("web").join("runtime.js")).unwrap();
    for t in ["fly-up", "fly-down", "fly-left", "fly-right"] {
        assert!(js.contains(&format!("case \"{t}\"")), "{t}");
    }
}
