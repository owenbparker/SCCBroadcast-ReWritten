//! Ports of tests/test_shell.py (SettingsTests: roles) and
//! tests/test_perf.py (OwnProgramTests): the shell's settings decide what
//! runs and how. Nothing actually starts here (the parts are faked).

use sccbe::app::Shell;
use sccbe::config::Settings;
use sccbe::parts;
use serde_json::json;
use std::sync::atomic::Ordering;

fn shell_with(dir: &std::path::Path, saved: Option<serde_json::Value>) -> std::sync::Arc<Shell> {
    let path = dir.join("settings.json");
    if let Some(s) = saved {
        std::fs::write(&path, s.to_string()).unwrap();
    }
    Shell::new(Settings::open(&path))
}

#[test]
fn settings_decide() {
    let tmp = tempfile::tempdir().unwrap();
    std::env::set_var("SCCBE_DATA", tmp.path());
    let p = |k| parts::by_key(k);

    // new install: VALORANT as its own program, nothing else
    let d = tmp.path().join("new");
    std::fs::create_dir_all(&d).unwrap();
    let sh = shell_with(&d, None);
    assert!(sh.separate(p("val")));
    assert!(!sh.separate(p("lol")));
    assert!(!sh.separate(p("engine")));

    // existing settings keep everything
    let d = tmp.path().join("old");
    std::fs::create_dir_all(&d).unwrap();
    let saved = json!({"setup_done": true, "role": "hud", "name": "Owen", "separate_huds": false,
                       "parts": {"engine": false, "val": true, "lol": true}, "control_pc": "http://10.0.0.5:8782",
                       "other_networks": ["10.230.2.0/24"], "something_newer": {"kept": 1}});
    let sh = shell_with(&d, Some(saved.clone()));
    let s = sh.settings.get();
    for (k, v) in saved.as_object().unwrap() {
        if k == "parts" {
            for (pk, pv) in v.as_object().unwrap() {
                assert_eq!(&s["parts"][pk], pv);
            }
        } else {
            assert_eq!(&s[k], v, "{}", k);
        }
    }
    assert!(sh.separate(p("val")));
    assert!(!sh.separate(p("lol")));

    // switched off stays off; every game HUD on its own wins
    let d = tmp.path().join("off");
    std::fs::create_dir_all(&d).unwrap();
    let sh = shell_with(&d, Some(json!({"setup_done": true, "own_program": {"val": false}})));
    assert!(!sh.separate(p("val")));
    let d = tmp.path().join("all");
    std::fs::create_dir_all(&d).unwrap();
    let sh = shell_with(&d, Some(json!({"setup_done": true, "separate_huds": true, "own_program": {"val": false}})));
    assert!(sh.separate(p("val")));
    assert!(sh.separate(p("lol")));

    // roles (test_shell.py test_roles)
    for part in parts::all() {
        part.fake.store(true, Ordering::SeqCst);
    }
    let d = tmp.path().join("roles");
    std::fs::create_dir_all(&d).unwrap();
    let sh = shell_with(&d, None);
    sh.setup(&json!({"role": "hud", "parts": {"val": true}, "control_pc": "10.0.0.5"})).unwrap();
    let s = sh.settings.get();
    assert_eq!(s["setup_done"], true);
    assert_eq!(s["parts"]["engine"], false);
    assert_eq!(s["parts"]["val"], true);
    assert_eq!(s["control_pc"], "http://10.0.0.5:8782");
    assert_eq!(sh.engine_base(), ("http://10.0.0.5:8782".to_string(), true));
    assert_eq!(parts::by_key("val").unwrap().status(), "on");
    assert!(sh.setup(&json!({"role": "bogus"})).unwrap_err().contains("Unknown role"));
    for part in parts::all() {
        part.stop();
        part.fake.store(false, Ordering::SeqCst);
    }
}
