//! Port of apps/eafchud/eafchud/config.py: settings for the EA FC HUD, saved
//! to config.json in data/eafchud. Everything here can be changed from the
//! control panel while the app runs.

use scc_core::store::JsonStore;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "eafchud";

/// `DATA_DIR`: data/eafchud.
pub fn data_dir() -> PathBuf {
    scc_core::paths::part_data(FOLDER)
}

/// `WEB_DIR`: apps/eafchud/web in the resources.
pub fn web_dir() -> PathBuf {
    scc_core::paths::part_web(FOLDER)
}

/// `LOGO_DIR`: the teams' logos, from the GFX Engine (served as logos/...).
pub fn logo_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("logos")
}

pub fn defaults() -> Value {
    json!({
        // Not another HUD's port: League 8777, VALORANT 8778, CoD 8780, Rocket
        // League 8781, Smash 8784, Overwatch 8785, Rainbow Six 8786, the GFX
        // Engine 8782/8783.
        "http_host": "127.0.0.1",
        "http_port": 8789,
        // Players' Player Cams connect from their own PCs: on from the start.
        "allow_network": true,
        // The match's two teams, as the GFX Engine's Global has them ("left"
        // is the team on top of the score bug).
        "left": {"name": "", "short": "", "logo": "", "color": "", "player": ""},
        "right": {"name": "", "short": "", "logo": "", "color": "", "player": ""},
        // The tournament and its stage (Global's Event and Stage): the bug's top line.
        "event": "",
        "stage": "",
        // HALF TIME: the cams and the names under them swap sides on the overlay.
        "half": false,
        // A name typed here for a team's player (by team name, lower case).
        "names": {},
        // "on" shows the cams at all; "hidden": teams (lower case) whose cam is kept off air.
        "cams": {"on": true, "hidden": []},
        // The SCC GFX Engine this HUD sends to (scc_shared::enginelink).
        "gfx_engine": {"url": "", "name": "", "connected": false},
    })
}

/// `Config(path)`: the saved file merged over the defaults ("names" replaced
/// whole); a broken file is set aside as `<file>.broken`, never thrown away.
pub fn open(path: &Path) -> JsonStore {
    if path.exists() && scc_core::safefile::load_json(path).filter(Value::is_object).is_none() {
        let mut aside = path.as_os_str().to_owned();
        aside.push(".broken");
        let _ = std::fs::rename(path, PathBuf::from(aside));
    }
    JsonStore::open(path, defaults(), &["names"])
}

/// Path on disk for a URL path (already unquoted): the teams' logos
/// (logos/...), else the web folder. Paths that climb out are refused.
pub fn web_file(web: &Path, data_dir: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    match rel.strip_prefix("logos/") {
        Some(r) => scc_core::paths::safe_join(&logo_dir(data_dir), r),
        None => scc_core::paths::safe_join(web, rel),
    }
}
