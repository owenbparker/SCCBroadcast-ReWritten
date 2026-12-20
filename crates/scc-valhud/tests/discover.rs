//! Port of apps/valhud/tests/test_discover.py: the observer client finds the
//! GFX PC's HUD on the network, not other observers.
mod common;

use common::*;
use scc_valhud::discover::find_huds;
use serde_json::{json, Value};

#[test]
fn finds_the_gfx_hud_not_observers() {
    let port = free_port();
    let t = app_with(json!({"http_port": port, "https_port": free_port()}));
    scc_valhud::server::start(&t.app).unwrap();
    let is_gfx = |state: &Value| state.get("game").is_some() && state["app"]["role"] != "observer";
    // "This PC" is 127.0.0.2: the HUD on 127.0.0.1 is on its network.
    let hits = find_huds(port, &is_gfx, 0.6, Some(vec!["127.0.0.2".into()]));
    let ips: Vec<&str> = hits.iter().map(|h| h["ip"].as_str().unwrap()).collect();
    assert_eq!(ips, ["127.0.0.1"]);
    assert_eq!(hits[0]["url"], format!("http://127.0.0.1:{port}"));
    t.app.modes.lock().role = Some("observer".into());
    t.app.forget_state();
    assert!(find_huds(port, &is_gfx, 0.6, Some(vec!["127.0.0.2".into()])).is_empty());
}
