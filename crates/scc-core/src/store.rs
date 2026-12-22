//! A part's settings file with defaults merged in: every Python part's
//! `config.py` (`Config(path).get()`, `.update(change)`, `.version`).
//!
//! * Reading: the saved file merged over the defaults ([`merge`]: objects
//!   merged key by key, except keys listed as `flat`, which are replaced
//!   whole; unknown keys kept, so nothing the Rust app doesn't know is lost).
//! * Saving: the whole settings, `indent=2`, through `<file>.tmp`.
//! * Every change bumps [`JsonStore::version`] and wakes waiters.

use crate::signal::Signal;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// `_merge(base, extra)`: `extra` over a copy of `base`; objects merged key
/// by key unless their key is in `flat`.
pub fn merge(base: &Value, extra: &Value, flat: &[&str]) -> Value {
    let mut out = base.clone();
    merge_into(&mut out, extra, flat);
    out
}

/// In-place [`merge`].
pub fn merge_into(out: &mut Value, extra: &Value, flat: &[&str]) {
    let Some(extra) = extra.as_object() else { return };
    if !out.is_object() {
        *out = Value::Object(Map::new());
    }
    let o = out.as_object_mut().unwrap();
    for (k, v) in extra {
        if v.is_object() && o.get(k).map(Value::is_object).unwrap_or(false) && !flat.contains(&k.as_str()) {
            merge_into(o.get_mut(k).unwrap(), v, flat);
        } else {
            o.insert(k.clone(), v.clone());
        }
    }
}

pub struct JsonStore {
    pub path: PathBuf,
    defaults: Value,
    flat: Vec<String>,
    data: Mutex<Value>,
    pub changed: Arc<Signal>,
    indent: Option<usize>,
}

impl JsonStore {
    /// Loads `path` over `defaults` (missing = defaults; broken = the last
    /// good copy, the broken file kept beside it).
    pub fn open(path: impl AsRef<Path>, defaults: Value, flat: &[&str]) -> JsonStore {
        let path = path.as_ref().to_path_buf();
        let flat_s: Vec<String> = flat.iter().map(|s| s.to_string()).collect();
        let saved = crate::safefile::read_settings(&path).unwrap_or(Value::Object(Map::new()));
        let data = merge(&defaults, &saved, flat);
        JsonStore { path, defaults, flat: flat_s, data: Mutex::new(data), changed: Arc::new(Signal::new()), indent: Some(2) }
    }

    /// Saved with `json.dump(..., indent=n)` (None: one line).
    pub fn with_indent(mut self, indent: Option<usize>) -> Self {
        self.indent = indent;
        self
    }

    fn flat(&self) -> Vec<&str> {
        self.flat.iter().map(String::as_str).collect()
    }

    pub fn defaults(&self) -> &Value {
        &self.defaults
    }

    /// A copy of the settings.
    pub fn get(&self) -> Value {
        self.data.lock().clone()
    }

    /// One setting (`get()[key]`), Null when missing.
    pub fn key(&self, key: &str) -> Value {
        self.data.lock().get(key).cloned().unwrap_or(Value::Null)
    }

    /// Runs `f` on the settings under the lock (no copy).
    pub fn with<R>(&self, f: impl FnOnce(&Value) -> R) -> R {
        f(&self.data.lock())
    }

    /// `update(change)`: merged in, saved, version bumped. Returns the new
    /// settings.
    pub fn update(&self, change: &Value) -> std::io::Result<Value> {
        let out = {
            let mut d = self.data.lock();
            merge_into(&mut d, change, &self.flat());
            let out = d.clone();
            self.save_locked(&out)?;
            out
        };
        self.changed.bump();
        Ok(out)
    }

    /// Changes the settings with `f` (under the lock), then saves.
    pub fn modify<R>(&self, f: impl FnOnce(&mut Value) -> R) -> std::io::Result<R> {
        let r = {
            let mut d = self.data.lock();
            let r = f(&mut d);
            let snapshot = d.clone();
            self.save_locked(&snapshot)?;
            r
        };
        self.changed.bump();
        Ok(r)
    }

    /// Replaces everything (merged over the defaults again) and saves.
    pub fn replace(&self, all: &Value) -> std::io::Result<Value> {
        let out = merge(&self.defaults, all, &self.flat());
        {
            let mut d = self.data.lock();
            *d = out.clone();
            self.save_locked(&out)?;
        }
        self.changed.bump();
        Ok(out)
    }

    /// Saves what's there now.
    pub fn save(&self) -> std::io::Result<()> {
        let d = self.data.lock();
        self.save_locked(&d)
    }

    fn save_locked(&self, v: &Value) -> std::io::Result<()> {
        crate::safefile::write_json(&self.path, v, true, self.indent)
    }

    pub fn version(&self) -> u64 {
        self.changed.version()
    }

    pub fn wait(&self, timeout: Duration) -> u64 {
        self.changed.wait(timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merges_and_keeps_unknown() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.json");
        std::fs::write(&p, r#"{"a": {"x": 5}, "names": {"q": 1}, "mine": true}"#).unwrap();
        let s = JsonStore::open(&p, json!({"a": {"x": 1, "y": 2}, "names": {"z": 0}, "b": 3}), &["names"]);
        assert_eq!(s.get(), json!({"a": {"x": 5, "y": 2}, "names": {"q": 1}, "b": 3, "mine": true}));
        s.update(&json!({"a": {"y": 9}})).unwrap();
        assert_eq!(s.key("a"), json!({"x": 5, "y": 9}));
        let back: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(back["mine"], json!(true));
        assert_eq!(s.version(), 1);
    }

    /// A power cut can leave the settings half written: the last good copy
    /// is used, and the broken file isn't thrown away.
    #[test]
    fn half_written_settings_come_back() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.json");
        let defaults = json!({"left": {"name": "TEAM 1"}});
        JsonStore::open(&p, defaults.clone(), &[]).update(&json!({"left": {"name": "Alpha"}})).unwrap();
        assert_eq!(JsonStore::open(&p, defaults.clone(), &[]).get()["left"]["name"], "Alpha"); // (keeps the good copy)
        let text = std::fs::read_to_string(&p).unwrap();
        std::fs::write(&p, &text[..text.len() / 2]).unwrap();
        assert_eq!(JsonStore::open(&p, defaults, &[]).get()["left"]["name"], "Alpha");
        let aside = std::fs::read_dir(d.path()).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains(".broken-")).count();
        assert_eq!(aside, 1);
    }
}
