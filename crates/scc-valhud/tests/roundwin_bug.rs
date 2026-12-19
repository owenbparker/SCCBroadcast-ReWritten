//! Port of apps/valhud/tests/test_roundwin_bug.py: the round win bug picker
//! (Control > Round win bug).
use scc_valhud::config;
use serde_json::json;

#[test]
fn default_keeps_the_hud_own() {
    assert_eq!(config::defaults()["round_win"], json!({"bug": "own", "intro": "", "outro": "", "test": 0}));
}

#[test]
fn old_config_gets_the_default() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("config.json");
    std::fs::write(&path, json!({"hud_design": "scc2027", "left": {"name": "Kept"}}).to_string()).unwrap();
    let cfg = config::open(&path).get();
    assert_eq!(cfg["round_win"]["bug"], "own");
    assert_eq!(cfg["left"]["name"], "Kept");
}

#[test]
fn partial_update_keeps_the_rest() {
    let d = tempfile::tempdir().unwrap();
    let c = config::open(&d.path().join("config.json"));
    c.update(&json!({"round_win": {"bug": "cen"}})).unwrap();
    c.update(&json!({"round_win": {"intro": "#00ff88"}})).unwrap();
    assert_eq!(c.get()["round_win"], json!({"bug": "cen", "intro": "#00ff88", "outro": "", "test": 0}));
}

#[test]
fn cen_assets_and_bugs() {
    let web = config::web_dir().join("scc2027");
    for f in ["roundwin-cen-bg.png", "roundwin-cen-logo.png"] {
        assert!(web.join("assets").join(f).exists(), "{f}");
    }
    let js = std::fs::read_to_string(web.join("scc2027.js")).unwrap();
    for bug in ["own:", "scc2027:", "cen:"] {
        assert!(js.contains(bug));
    }
}
