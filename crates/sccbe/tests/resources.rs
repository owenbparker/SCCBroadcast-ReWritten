//! Ports of tests/test_colorpick.py and tests/test_shared.py: the resource
//! folder the Rust app serves (the Python app's web pages) has what the
//! app's window and parts rely on; and the window API has the eyedropper.

use sccbe::eyedrop;
use sccbe::winframe::{WindowApi, METHODS};

fn res() -> &'static std::path::Path {
    scc_core::paths::resource_root()
}

fn read(rel: &str) -> Vec<u8> {
    std::fs::read(res().join(rel)).unwrap_or_else(|e| panic!("{}: {}", rel, e))
}

#[test]
fn colorpick_copies_match_and_pages_load_it() {
    assert_eq!(read("apps/gfxengine/web/colorpick.js"), read("apps/hudbuilder/web/colorpick.js"));
    for page in ["apps/gfxengine/web/control.html", "apps/hudbuilder/web/app.html"] {
        assert!(String::from_utf8_lossy(&read(page)).contains("colorpick.js"), "{}", page);
    }
    let js = String::from_utf8_lossy(&read("web/winframe.js")).into_owned();
    assert!(js.contains("sccbeEyedrop"));
    assert!(js.contains("win_eyedrop"));
}

#[test]
fn colorref() {
    assert_eq!(eyedrop::colorref_hex(0x0033_2211).as_deref(), Some("#112233"));
    assert_eq!(eyedrop::colorref_hex(0).as_deref(), Some("#000000"));
    assert_eq!(eyedrop::colorref_hex(0x00FF_FFFF).as_deref(), Some("#ffffff"));
    assert_eq!(eyedrop::colorref_hex(0xFFFF_FFFF), None);
}

struct NoWindow;
impl sccbe::winframe::FrameWindow for NoWindow {
    fn maximize(&self) {}
    fn restore(&self) {}
    fn minimize(&self) {}
    fn destroy(&self) {}
    fn move_to(&self, _x: i32, _y: i32) {}
}

#[test]
fn window_api_has_the_eyedropper() {
    let api = WindowApi::new(Box::new(NoWindow), None, (1100, 680));
    for name in ["win_eyedrop", "win_eyedrop_peek", "win_eyedrop_cancel", "win_eyedrop_ok"] {
        assert!(METHODS.contains(&name));
        assert!(api.call(name, &[]).is_ok(), "{}", name);
    }
    if !cfg!(windows) {
        assert_eq!(api.call("win_eyedrop", &[]).unwrap(), serde_json::Value::Null);
        assert_eq!(api.call("win_eyedrop_ok", &[]).unwrap(), serde_json::json!(false));
    }
}

#[test]
fn engine_link_pages_are_the_same_file() {
    let src = read("scc_shared/enginelink.js");
    for hud in ["codhud", "lolhud", "owhud", "r6hud", "eafchud", "rlhud", "smashhud", "valhud"] {
        assert_eq!(read(&format!("apps/{}/web/enginelink.js", hud)), src, "{}", hud);
    }
}
