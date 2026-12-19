//! Port of apps/valhud/tests/test_startpick.py: the start screen remembers
//! the last client and "Open this role next time". (The Python test serves
//! startpick.handle from a tiny server; here it's the HUD's own server,
//! which answers /start and /api/start with it.)
mod common;

use common::*;
use serde_json::json;

fn server() -> (T, u16) {
    let port = free_port();
    let t = app_with(json!({"http_port": port, "https_port": free_port()}));
    scc_valhud::server::start(&t.app).unwrap();
    (t, port)
}

fn start(port: u16, q: &str) -> (u16, Option<String>) {
    let r = get(port, &format!("/start{q}"));
    let loc = if r.status == 302 { r.header("location").map(str::to_string) } else { None };
    (r.status, loc)
}

#[test]
fn defaults_show_the_screen() {
    let (_t, port) = server();
    assert_eq!(get(port, "/api/start").json(), json!({"last": null, "auto": false}));
    assert_eq!(start(port, ""), (200, None));
}

#[test]
fn auto_opens_the_last_client() {
    let (t, port) = server();
    post(port, "/api/start", &json!({"last": "observer", "auto": true}));
    assert_eq!(start(port, ""), (302, Some("/observer".into())));
    post(port, "/api/start", &json!({"last": "gfx"}));
    assert_eq!(start(port, ""), (302, Some("/control".into())));
    assert!(t.dir.path().join("start.json").exists());
}

#[test]
fn change_client_link_always_shows_it() {
    let (_t, port) = server();
    post(port, "/api/start", &json!({"last": "gfx", "auto": true}));
    assert_eq!(start(port, "?pick=1"), (200, None));
}

#[test]
fn auto_without_a_last_client_shows_it() {
    let (_t, port) = server();
    post(port, "/api/start", &json!({"auto": true}));
    assert_eq!(start(port, ""), (200, None));
}

#[test]
fn bad_values_are_ignored() {
    let (_t, port) = server();
    assert_eq!(post(port, "/api/start", &json!({"last": "hacker", "auto": "yes", "x": 1})), json!({"last": null, "auto": false}));
}
