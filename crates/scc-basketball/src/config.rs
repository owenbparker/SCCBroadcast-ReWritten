//! Settings for Basketball, saved to config.json in data/basketball, and the
//! rule sets a game can start from.

use crate::game::Rules;
use scc_core::store::JsonStore;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "basketball";
pub const PORT: u16 = 8804;

pub fn data_dir() -> PathBuf {
    scc_core::paths::part_data(FOLDER)
}

pub fn web_dir() -> PathBuf {
    scc_core::paths::part_web(FOLDER)
}

/// The rule sets, as (id, name, rules). Every number can be changed afterwards.
pub fn presets() -> [(&'static str, &'static str, Rules); 3] {
    [
        ("fiba", "FIBA", Rules::default()),
        (
            "ncaa_m",
            "NCAA men",
            Rules {
                periods: 2,
                period_secs: 1200,
                shot_secs: 30,
                shot_short_secs: 20,
                bonus_at: 7,
                double_bonus_at: 10,
                timeouts_first: 4,
                timeouts_second: -1,
                ot_timeouts_add: true,
                ..Rules::default()
            },
        ),
        (
            "ncaa_w",
            "NCAA women",
            Rules {
                shot_secs: 30,
                shot_short_secs: 20,
                bonus_at: 5,
                timeouts_first: 4,
                timeouts_second: -1,
                ot_timeouts_add: true,
                ..Rules::default()
            },
        ),
    ]
}

pub fn defaults() -> Value {
    json!({
        "http_host": "127.0.0.1",
        "http_port": PORT,
        // OBS / vMix on another PC show the scorebug: on from the start.
        "allow_network": true,
        // The two teams, as the GFX Engine's Global has them.
        "left": {"name": "", "short": "", "logo": "", "color": ""},
        "right": {"name": "", "short": "", "logo": "", "color": ""},
        "ruleset": "fiba",
        "rules": serde_json::to_value(Rules::default()).expect("rules"),
        // What the scorebug shows. (the shot clock needs someone on it: off to start with)
        "show": {"bug": true, "shot": false, "fouls": true, "timeouts": true, "possession": true, "logos": true},
        // Calling a timeout stops the clock.
        "timeout_stops_clock": true,
        "gfx_engine": {"url": "", "name": "", "connected": false},
    })
}

/// The saved file over the defaults; a broken file is set aside, never thrown away.
pub fn open(path: &Path) -> JsonStore {
    if path.exists() && scc_core::safefile::load_json(path).filter(Value::is_object).is_none() {
        let mut aside = path.as_os_str().to_owned();
        aside.push(".broken");
        let _ = std::fs::rename(path, PathBuf::from(aside));
    }
    JsonStore::open(path, defaults(), &[])
}
