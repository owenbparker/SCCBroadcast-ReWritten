//! Port of apps/valhud/tests/test_observer_parts.py: each observer PC turns
//! the player cams, side bars and scoreboard on or off in its own
//! HUD-on-the-game window (saved on that PC only). The Python's FakeWindow
//! is a pretend window host here (scc_core::window::set_host).
use parking_lot::Mutex;
use scc_core::store::JsonStore;
use scc_core::window::{self, Rect, WindowHost, WindowSpec};
use scc_valhud::overlay_window::{hide_query, OverlayWindow};
use serde_json::{json, Map, Value};
use std::sync::Arc;

#[derive(Default)]
struct FakeHost {
    loaded: Mutex<Vec<String>>,
}

impl WindowHost for FakeHost {
    fn open(&self, spec: WindowSpec) {
        self.loaded.lock().push(spec.url);
    }
    fn close(&self, _id: &str) {}
    fn is_open(&self, _id: &str) -> bool {
        true
    }
    fn monitors(&self) -> Vec<Rect> {
        vec![(0, 0, 1920, 1080)]
    }
    fn eval(&self, _id: &str, _js: &str) {}
    fn quit(&self) {}
}

fn store(data: Value) -> (tempfile::TempDir, Arc<JsonStore>) {
    let d = tempfile::tempdir().unwrap();
    let s = JsonStore::open(d.path().join("config.json"), Value::Object(Map::new()), &[]);
    s.update(&data).unwrap();
    (d, Arc::new(s))
}

fn shown(cams: bool, sides: bool, board: bool) -> Map<String, Value> {
    json!({"cams": cams, "sides": sides, "board": board}).as_object().unwrap().clone()
}

#[test]
fn all_shown_by_default_and_hide_query() {
    let (_d, cfg) = store(json!({}));
    let ow = OverlayWindow::new_with(cfg, 8788, scc_core::log::get("valhud"), false);
    assert_eq!(ow.shown(), shown(true, true, true));
    assert!(!ow.target().contains("hide="));
    assert_eq!(hide_query(&shown(true, true, true)), "");
    assert_eq!(hide_query(&shown(false, true, false)), "&hide=cams,board");
}

#[test]
fn toggle_saves_and_reloads_only_this_window() {
    let host = Arc::new(FakeHost::default());
    window::set_host(Some(host.clone()));
    let (_d, cfg) = store(json!({"observer_url": "http://10.0.0.5:8778", "observer_show": {"cams": true, "sides": true, "board": true}}));
    let ow = OverlayWindow::new_with(cfg.clone(), 8788, scc_core::log::get("valhud"), true);
    *ow.url.lock() = Some("http://10.0.0.5:8778".into());
    *ow.secure_url.lock() = Some("https://10.0.0.5:8788".into());
    ow.open();
    host.loaded.lock().clear();
    ow.set(None, None, None, Some(&json!({"sides": false}))).unwrap();
    assert_eq!(cfg.get()["observer_show"], json!({"cams": true, "sides": false, "board": true}));
    assert_eq!(*host.loaded.lock(), vec!["https://10.0.0.5:8788/overlay?fit=1&hide=sides".to_string()]);
    ow.set(None, None, None, Some(&json!({"sides": false}))).unwrap(); // no change: no reload
    assert_eq!(host.loaded.lock().len(), 1);
    ow.set(None, None, None, Some(&json!({"board": false, "cams": false, "junk": false}))).unwrap();
    assert!(cfg.get()["observer_show"].get("junk").is_none());
    assert!(host.loaded.lock().last().unwrap().ends_with("&hide=cams,sides,board"));
    assert!(ow.is_open()); // (open=None leaves the window as it is)
    window::set_host(None);
}

#[test]
fn saved_without_the_desktop_app() {
    let (_d, cfg) = store(json!({}));
    let ow = OverlayWindow::new_with(cfg, 8788, scc_core::log::get("valhud"), false);
    ow.set(None, None, None, Some(&json!({"cams": false}))).unwrap();
    assert_eq!(ow.shown()["cams"], false);
    assert!(ow.set(Some(true), None, None, None).is_err());
}
