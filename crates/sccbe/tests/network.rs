//! Port of tests/test_network.py (the shell's side: netpeers' own parsing
//! and scanning are scc-shared's tests): saved networks in the shell
//! settings, Check another PC, game HUDs opened to other PCs once.

use sccbe::config::Settings;
use sccbe::{network, parts};
use serde_json::json;

fn read(p: &std::path::Path) -> String {
    std::fs::read_to_string(p).unwrap()
}

#[test]
fn network_settings() {
    let tmp = tempfile::tempdir().unwrap();
    std::env::set_var("SCCBE_DATA", tmp.path());

    // saved in the shell settings (where every part reads them)
    let path = scc_shared::netpeers::settings_path().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let s = Settings::open(&path);
    network::add_other(&s, &json!("10.230.2.x")).unwrap();
    network::add_other(&s, &json!("10.230.2.0/24")).unwrap(); // (not twice)
    network::add_other(&s, &json!("STREAM-PC")).unwrap();
    assert_eq!(s.get()["other_networks"], json!(["10.230.2.0/24", "STREAM-PC"]));
    assert_eq!(scc_shared::netpeers::entries(), ["10.230.2.0/24", "STREAM-PC"]);
    network::remove_other(&s, "STREAM-PC").unwrap();
    assert_eq!(scc_shared::netpeers::entries(), ["10.230.2.0/24"]);
    assert!(network::add_other(&s, &json!("10.0.0.0/8")).is_err());

    // check another PC says what's wrong
    // (the sports' ports are only there on a PC that shows them)
    std::env::set_var("SCCBE_SPORTS", "0");
    let r = network::check("127.0.0.1").unwrap();
    assert_eq!(r["results"].as_array().unwrap().len(), network::PORTS.iter().filter(|p| !(8804..=8809).contains(&p.0)).count());
    assert!(!network::ports_text().contains("8804"));
    std::env::set_var("SCCBE_SPORTS", "1");
    let r = network::check("127.0.0.1").unwrap();
    assert_eq!(r["results"].as_array().unwrap().len(), network::PORTS.len());
    assert!(network::ports_text().contains("8804"));
    assert!(["ok", "not_running", "partly", "blocked"].contains(&r["verdict"].as_str().unwrap()));
    assert!(!r["summary"].as_str().unwrap().is_empty());
    assert!(network::check("10.230.2.0/24").is_err());

    // ports for IT
    let text = network::ports_text();
    for p in [8771, 8782, 8778, 8788, 8783] {
        assert!(text.contains(&p.to_string()));
    }

    // a game HUD is opened once, keeping its settings (and their order)
    let s = Settings::open(tmp.path().join("open").join("settings.json"));
    let folder = tmp.path().join("valhud");
    std::fs::create_dir_all(&folder).unwrap();
    let cfg = folder.join("config.json");
    std::fs::write(&cfg, r#"{"allow_network": false, "left": {"name": "SCC"}, "http_port": 8778}"#).unwrap();
    let val = parts::by_key("val").unwrap();
    assert!(network::open_once(&s, val).unwrap());
    let data: serde_json::Value = serde_json::from_str(&read(&cfg)).unwrap();
    assert_eq!(data, json!({"allow_network": true, "left": {"name": "SCC"}, "http_port": 8778}));
    assert!(read(&cfg).find("allow_network").unwrap() < read(&cfg).find("left").unwrap());
    std::fs::write(&cfg, r#"{"allow_network": false, "left": {"name": "SCC"}, "http_port": 8778}"#).unwrap();
    assert!(!network::open_once(&s, val).unwrap()); // switched back to this PC only: it stays that way
    assert!(read(&cfg).contains("\"allow_network\": false"));
    assert_eq!(s.get()["network_opened"], json!(["val"]));

    // not the engine or tools, and a broken file is left alone
    let s = Settings::open(tmp.path().join("open2").join("settings.json"));
    assert!(!network::open_once(&s, parts::by_key("engine").unwrap()).unwrap());
    assert!(!network::open_once(&s, parts::by_key("builder").unwrap()).unwrap());
    std::fs::write(&cfg, "{broken").unwrap();
    assert!(!network::open_once(&s, val).unwrap_or(false));
    assert_eq!(read(&cfg), "{broken");

    // a new HUD gets it too
    std::fs::remove_file(&cfg).unwrap();
    assert!(network::open_once(&s, val).unwrap());
    assert_eq!(serde_json::from_str::<serde_json::Value>(&read(&cfg)).unwrap(), json!({"allow_network": true}));
}
