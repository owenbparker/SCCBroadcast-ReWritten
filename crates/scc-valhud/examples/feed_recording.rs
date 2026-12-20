//! Feeds a recording's readings (events.jsonl, kind "reading") to a HudApp
//! one by one, printing the HUD after each: the end-to-end check against
//! the Python app (the same readings through valhud.app.HudApp.ingest).
//!
//!     cargo run -p scc-valhud --example feed_recording -- recordings/20261119-223552
use scc_valhud::app::HudApp;
use scc_valhud::config::{self, Dirs};
use scc_valhud::replay;
use serde_json::{json, Map, Value};

fn main() {
    let folder = std::env::args().nth(1).expect("a recording folder");
    let tmp = std::env::temp_dir().join(format!("valhud-feed-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let store = config::open(&tmp.join("config.json"));
    store.update(&json!({"output_dir": tmp.join("out").to_string_lossy()})).unwrap();
    let app = HudApp::new(store, Dirs::new(tmp.clone(), config::web_dir()), None);
    app.riot.stop();
    for (_, kind, data) in replay::load_events(std::path::Path::new(&folder)) {
        if kind != "reading" {
            continue;
        }
        let reply = app.ingest(data).unwrap_or_else(|e| json!({"error": e}));
        let c = app.config.get();
        let picked: Map<String, Value> = ["left", "right", "maps", "current_map", "attack_first", "timeouts", "timeout_call", "tech_pause", "player_names"]
            .iter()
            .map(|k| (k.to_string(), c.get(*k).cloned().unwrap_or(Value::Null)))
            .collect();
        let (game, fields) = {
            let s = app.shown.lock();
            (s.state.clone(), s.fields.clone())
        };
        let out = json!({"reply": reply, "game": game, "fields": fields, "config": picked, "select": app.agent_select.view(&[])});
        println!("{}", serde_json::to_string(&sorted(out)).unwrap());
    }
    app.stop();
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Keys sorted (`json.dumps(..., sort_keys=True)`).
fn sorted(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<(String, Value)> = m.into_iter().map(|(k, v)| (k, sorted(v))).collect();
            keys.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(keys.into_iter().collect())
        }
        Value::Array(a) => Value::Array(a.into_iter().map(sorted).collect()),
        x => x,
    }
}
