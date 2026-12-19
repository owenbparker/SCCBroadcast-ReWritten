//! Port of tests/test_ros.py ShareTests.test_send_over_the_network: a run of
//! show sent to another PC (127.0.0.1 on a spare port standing in for it).

use sccbe::ros::{starter_template, RunOfShow};
use sccbe::rosnet;
use std::sync::Arc;

#[test]
fn send_over_the_network() {
    let dir = tempfile::tempdir().unwrap();
    let a = RunOfShow::open(dir.path().join("a.json"));
    let b = Arc::new(RunOfShow::open(dir.path().join("b.json")));
    let t = a.save_template(&starter_template("val", 3));
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    rosnet::set_net_port(port);
    let server = rosnet::start(b.clone(), port, None).expect("listening");
    assert_eq!(rosnet::hello(&rosnet::address("127.0.0.1").unwrap(), 3.0).unwrap()["templates"], 0);
    let doc = a.export(None, "A").unwrap();
    let r = rosnet::send("127.0.0.1", &doc, "replace", 10.0).unwrap();
    assert_eq!(r["added"], serde_json::json!([t["name"]]));
    assert_eq!(b.data.lock()["received"]["names"], serde_json::json!([t["name"]]));
    let again = rosnet::send("http://127.0.0.1:8770/", &doc, "replace", 10.0).unwrap();
    assert_eq!(again["replaced"], serde_json::json!([t["name"]]));
    assert!(rosnet::send("127.0.0.1", &serde_json::json!({"format": "nope"}), "replace", 10.0).is_err());
    let r = ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .build()
        .new_agent()
        .post(&format!("http://127.0.0.1:{}/api/ros/receive", port))
        .header("Content-Type", "text/plain")
        .send(&b"x"[..])
        .unwrap();
    assert_eq!(r.status().as_u16(), 415);
    server.stop();
}
