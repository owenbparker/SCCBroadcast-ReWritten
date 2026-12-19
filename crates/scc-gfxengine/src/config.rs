//! Port of apps/gfxengine/gfxengine/config.py: where things live, and the
//! app's own settings (settings.json).
//!
//! The graphics themselves (compositions, transitions, data sources) and their
//! files are workspaces: `workspaces/<id>/project.json` and `assets/`, in the
//! data folder (`data/gfxengine`). Fonts are shared by every workspace, in
//! `library/fonts`.

use crate::py::g;
use parking_lot::Mutex;
use scc_core::safefile;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// Not the League (8777, 8779), VALORANT (8778), CoD (8780), RL (8781) HUDs'
/// or the HUD Manager's (8790) ports. Engines find each other on DISCOVERY_PORT.
pub const PORT: u16 = 8782;
pub const DISCOVERY_PORT: u16 = 8783;

/// `RESOURCE_DIR`: this part's files (`apps/gfxengine` in the resources).
pub fn resource_dir() -> PathBuf {
    scc_core::paths::part_resources("gfxengine")
}

/// `DATA_DIR`: `data/gfxengine` (SCCBE_DATA/gfxengine).
pub fn data_dir() -> PathBuf {
    scc_core::paths::part_data("gfxengine")
}

pub fn web_dir() -> PathBuf {
    resource_dir().join("web")
}

pub fn starter_dir() -> PathBuf {
    resource_dir().join("starter")
}

pub fn workspaces_dir() -> PathBuf {
    data_dir().join("workspaces")
}

/// (v1.0.1: one workspace)
pub fn legacy_workspace_dir() -> PathBuf {
    data_dir().join("workspace")
}

/// Shared by every workspace (fonts).
pub fn library_dir() -> PathBuf {
    data_dir().join("library")
}

pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

/// The settings and their defaults (see the Python for what each is).
pub fn defaults() -> Value {
    json!({
        "http_port": PORT,
        "allow_network": true,
        "network_address": "",
        "name": "",
        "network_key": "",
        "require_key": false,
        "engine_id": "",
        "engine_id_pc": "",
        "workspace": "",
        "camera_looks": [],
    })
}

/// `Settings`: settings.json, the defaults with the saved values over them
/// (every saved key kept, even ones this version doesn't know).
pub struct Settings {
    pub path: PathBuf,
    data: Mutex<Value>,
}

impl Settings {
    pub fn open(path: PathBuf) -> Settings {
        let mut data = defaults();
        if !path.exists() {
            data["require_key"] = json!(true); // (a new install: ask for the code from the start)
        }
        let log = crate::log();
        let saved = safefile::read_json_with(
            &path,
            Some(json!({})),
            &safefile::ReadOpts {
                keep_copy: true,
                what: Some("The GFX Engine settings"),
                log: Some(&log),
                ..Default::default()
            },
        )
        .unwrap_or_else(|| json!({}));
        if let (Some(d), Some(s)) = (data.as_object_mut(), saved.as_object()) {
            for (k, v) in s {
                d.insert(k.clone(), v.clone());
            }
        }
        Settings { path, data: Mutex::new(data) }
    }

    pub fn get(&self) -> Value {
        self.data.lock().clone()
    }

    /// One setting (no copy of the rest).
    pub fn key(&self, k: &str) -> Value {
        g(&self.data.lock(), k).clone()
    }

    /// `update(changes)`: only known keys are taken; saved with indent=2.
    pub fn update(&self, changes: &Value) -> std::io::Result<Value> {
        let snapshot = {
            let mut d = self.data.lock();
            let known = defaults();
            if let (Some(d), Some(c)) = (d.as_object_mut(), changes.as_object()) {
                for (k, v) in c {
                    if known.get(k).is_some() {
                        d.insert(k.clone(), v.clone());
                    }
                }
            }
            d.clone()
        };
        safefile::write_json(&self.path, &snapshot, true, Some(2))?;
        Ok(snapshot)
    }

    pub fn update_pairs(&self, pairs: &[(&str, Value)]) -> std::io::Result<Value> {
        let mut m = Map::new();
        for (k, v) in pairs {
            m.insert(k.to_string(), v.clone());
        }
        self.update(&Value::Object(m))
    }
}

/// base/rel on disk if it's a file inside base, else None.
pub fn safe_join(base: &Path, rel: &str) -> Option<PathBuf> {
    scc_core::paths::safe_join(base, rel)
}
