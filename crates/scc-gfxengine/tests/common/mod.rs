//! Helpers shared by the ported test_gfx.py tests.
#![allow(dead_code)]

use scc_gfxengine::engine::{Engine, Paths};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// `dict(rows[1:])`.
pub fn table(rows: Vec<Vec<String>>) -> HashMap<String, String> {
    rows.into_iter().skip(1).map(|r| (r[0].clone(), r[1].clone())).collect()
}

/// `dict(table[1:])` for a table as JSON (`[[k, v], ...]`).
pub fn table_json(rows: &Value) -> HashMap<String, String> {
    rows.as_array()
        .unwrap()
        .iter()
        .skip(1)
        .map(|r| (r[0].as_str().unwrap_or("").to_string(), r[1].as_str().unwrap_or("").to_string()))
        .collect()
}

/// `ROOT` (apps/gfxengine in the resources).
pub fn root() -> std::path::PathBuf {
    scc_gfxengine::config::resource_dir()
}

/// `Engine(Settings(tmp/settings.json), tmp/workspaces, starter=..., library_dir=tmp/library, legacy_dir=tmp/none)`.
pub fn engine(tmp: &Path, starter: bool) -> Arc<Engine> {
    Engine::new(Paths {
        settings: tmp.join("settings.json"),
        data_dir: tmp.to_path_buf(),
        workspaces_dir: tmp.join("workspaces"),
        starter: if starter { Some(root().join("starter")) } else { None },
        library_dir: tmp.join("library"),
        legacy_dir: Some(tmp.join("none")),
    })
    .unwrap()
}

pub fn s(v: &str) -> String {
    v.to_string()
}
