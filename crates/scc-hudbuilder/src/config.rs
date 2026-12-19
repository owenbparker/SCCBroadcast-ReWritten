//! Port of apps/hudbuilder/hudbuilder/config.py: HUD Builder's settings
//! (data/hudbuilder/config.json, `indent=2`), the HUDs' folder beside it and
//! the web folder (served unchanged from the resources).

use scc_core::store::JsonStore;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "hudbuilder";

/// `DATA_DIR`: data/hudbuilder.
pub fn data_dir() -> PathBuf {
    scc_core::paths::part_data(FOLDER)
}

/// `WEB_DIR`: apps/hudbuilder/web in the resources (the game HUDs' hudedit.js too).
pub fn web_dir() -> PathBuf {
    scc_core::paths::part_web(FOLDER)
}

/// `HUDS_DIR`: data/hudbuilder/huds.
pub fn huds_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("huds")
}

pub fn defaults() -> Value {
    json!({
        // Not a port any other SCC app uses (HUDs 8777-8798, GFX Engine 8782/8783).
        "http_host": "127.0.0.1",
        "http_port": 8800,
        // Other PCs on the network can show the HUDs (OBS / vMix on another PC)
        // and use their control panels.
        "allow_network": false,
        // The SCC GFX Engine the game data comes from; "" = the one on this PC.
        "engine_url": "",
    })
}

/// `Config(path)`: the saved file merged over the defaults (a broken file:
/// the defaults, the file left as it is).
pub fn open(path: &Path) -> JsonStore {
    JsonStore::open(path, defaults(), &[])
}

/// `web_file(rel)`: path on disk for a URL path in the web folder (None if it
/// climbs out or isn't a file).
pub fn web_file(web: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    let p = scc_core::paths::safe_join(web, rel)?;
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}
