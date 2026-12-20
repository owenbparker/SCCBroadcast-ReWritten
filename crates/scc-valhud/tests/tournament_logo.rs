//! Port of apps/valhud/tests/test_tournament_logo.py: the GFX Engine's
//! Global tournament logo comes into the VAL HUD.
mod common;

use common::*;
use serde_json::{json, Value};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

fn make_app() -> T {
    let t = app();
    t.app.riot.stop();
    t
}

#[test]
fn logo_saved_kept_and_cleared() {
    let t = make_app();
    let fetched = parking_lot::Mutex::new(Vec::<String>::new());
    let fetch = |u: &str| -> Result<Vec<u8>, String> {
        fetched.lock().push(u.to_string());
        Ok(PNG.to_vec())
    };
    let g = json!({"left": {"name": "Saints"}, "tournament_logo_url": "http://pc/assets/t.png"});
    t.app.engine_apply_global(&g, &fetch).unwrap();
    let logo = t.app.config.get()["tournament_logo"].as_str().unwrap().to_string();
    assert!(logo.starts_with("assets/logos/engine-tournament-") && logo.ends_with(".png"), "{logo}");
    assert!(t.dir.path().join("logos").join(logo.rsplit('/').next().unwrap()).is_file());
    t.app.engine_apply_global(&g, &fetch).unwrap();
    assert_eq!(fetched.lock().len(), 1);
    let mut g2 = g.clone();
    g2["tournament_logo_url"] = json!("http://pc/assets/u.png");
    t.app.engine_apply_global(&g2, &fetch).unwrap();
    assert_ne!(t.app.config.get()["tournament_logo"], Value::String(logo));
    g2["tournament_logo_url"] = json!("");
    t.app.engine_apply_global(&g2, &fetch).unwrap();
    assert_eq!(t.app.config.get()["tournament_logo"], "");
}

#[test]
fn wide_logo_preferred() {
    let t = make_app();
    let fetched = parking_lot::Mutex::new(Vec::<String>::new());
    let fetch = |u: &str| -> Result<Vec<u8>, String> {
        fetched.lock().push(u.to_string());
        Ok(PNG.to_vec())
    };
    t.app.engine_apply_global(&json!({"left": {"name": "Saints"}, "tournament_logo_url": "http://pc/sq.png",
                                       "tournament_logo_wide_url": "http://pc/wide.png"}), &fetch).unwrap();
    assert_eq!(*fetched.lock(), vec!["http://pc/wide.png".to_string()]);
}

#[test]
fn older_engine_leaves_it() {
    let t = make_app();
    t.app.config.update(&json!({"tournament_logo": "assets/logos/x.png"})).unwrap();
    t.app.engine_apply_global(&json!({"left": {"name": "Saints"}}), &|_u: &str| Ok(PNG.to_vec())).unwrap();
    assert_eq!(t.app.config.get()["tournament_logo"], "assets/logos/x.png");
}
