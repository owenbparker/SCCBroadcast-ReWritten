//! Port of each part's appearance.py (one identical copy in every HUD, HUD
//! Builder and the HUD Manager; the GFX Engine's differs): the control
//! panel's Appearance setting (look + highlight colour), saved in
//! `appearance.json` next to the part's other settings.
//!
//! ```text
//! GET  /api/appearance  -> {"look": "studio", "accent": ""}
//! POST /api/appearance  {"look": "glass"} or {"accent": "#ff9f0a"} ("" = the look's own colour)
//! ```
//!
//! A part's handler: `if let Some(r) = appearance::handle(&req, &data_dir) { return r; }`.

use parking_lot::Mutex;
use regex::Regex;
use scc_core::http::{Req, Resp};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const LOOKS: [&str; 4] = ["studio", "graphite", "daylight", "glass"];

fn lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

pub fn default() -> Value {
    json!({"look": "studio", "accent": ""})
}

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("appearance.json")
}

/// The saved appearance, tidied.
pub fn load(data_dir: &Path) -> Value {
    let saved = std::fs::read_to_string(file(data_dir))
        .ok()
        .and_then(|t| scc_core::pyjson::loads(&t).ok())
        .filter(Value::is_object)
        .unwrap_or(json!({}));
    let mut a = default();
    for (k, v) in saved.as_object().unwrap() {
        a[k] = v.clone();
    }
    clean(&a)
}

/// Only a known look and a "#rrggbb" accent (lower case) are kept.
pub fn clean(a: &Value) -> Value {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^#[0-9a-fA-F]{6}$").unwrap());
    let look = match a.get("look").and_then(Value::as_str) {
        Some(l) if LOOKS.contains(&l) => l.to_string(),
        _ => "studio".to_string(),
    };
    let accent = match a.get("accent") {
        Some(Value::String(s)) if re.is_match(s) => s.to_lowercase(),
        _ => String::new(),
    };
    json!({"look": look, "accent": accent})
}

/// Saves a change ({"look"} and/or {"accent"}; other keys ignored).
pub fn save(data_dir: &Path, change: &Value) -> std::io::Result<Value> {
    let _g = lock().lock();
    let mut a = load(data_dir);
    if let Some(c) = change.as_object() {
        for (k, v) in c {
            if k == "look" || k == "accent" {
                a[k] = v.clone();
            }
        }
    }
    let a = clean(&a);
    scc_core::safefile::write_json_plain(&file(data_dir), &a, Some(2))?;
    Ok(a)
}

fn reply(v: &Value, status: u16) -> Resp {
    Resp::new(status)
        .header("Content-Type", "application/json")
        .header("Cache-Control", "no-store")
        .body(scc_core::pyjson::dumps(v))
}

/// Answers /api/appearance (GET/POST); None for anything else.
pub fn handle(req: &Req, data_dir: &Path) -> Option<Resp> {
    if req.path != "/api/appearance" || !(req.method == "GET" || req.method == "POST") {
        return None;
    }
    let (out, status) = if req.method == "POST" && !crate::remoteaccess::is_local(&req.client) {
        (json!({"error": "Appearance can only be changed on this PC"}), 403)
    } else if req.method == "POST" {
        let body = if req.body.is_empty() { Ok(Value::Object(Map::new())) } else { req.json() };
        match body {
            Ok(b) => {
                let b = if b.is_object() { b } else { json!({}) };
                match save(data_dir, &b) {
                    Ok(a) => (a, 200),
                    Err(e) => (json!({"error": e.to_string()}), 400),
                }
            }
            Err(e) => (json!({"error": e}), 400),
        }
    } else {
        (load(data_dir), 200)
    };
    Some(reply(&out, status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_and_tidied() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load(d.path()), default());
        assert_eq!(save(d.path(), &json!({"look": "glass", "x": 1})).unwrap(), json!({"look": "glass", "accent": ""}));
        assert_eq!(save(d.path(), &json!({"accent": "#FF9F0A"})).unwrap(), json!({"look": "glass", "accent": "#ff9f0a"}));
        assert_eq!(save(d.path(), &json!({"look": "neon", "accent": "red"})).unwrap(), default());
        let mut r = Req::new("POST", "/api/appearance", r#"{"look": "daylight"}"#);
        r.client = "10.0.0.2".into();
        assert_eq!(handle(&r, d.path()).unwrap().status, 403);
        r.client = "127.0.0.1".into();
        assert_eq!(handle(&r, d.path()).unwrap().status, 200);
        assert_eq!(load(d.path())["look"], "daylight");
        assert!(handle(&Req::new("GET", "/api/other", ""), d.path()).is_none());
    }
}
