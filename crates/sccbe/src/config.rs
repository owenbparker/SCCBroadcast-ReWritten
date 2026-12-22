//! Port of sccbe/config.py: where things are, and this PC's settings
//! (data/shell/settings.json).
//!
//! In the built app (`C:\SCC Broadcast Engine RS` by default, or the folder
//! chosen in Setup):
//!
//! ```text
//! SCCBroadcastEngine.exe
//! _internal/            the resources (replaced on every update)
//!     web/              the top bar, Home and Settings pages
//!     apps/<part>/      each part's own files (its web folder, ...)
//! data/                 everything that's yours (kept by updates)
//!     shell/            this file's settings
//!     gfxengine/ ...    each part's files
//! ```

use parking_lot::Mutex;
use scc_core::pyjson;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// `APP_DIR`: the folder holding the exe (and `data/`).
pub fn app_dir() -> PathBuf {
    scc_core::paths::app_dir()
}

/// `DATA_DIR`: `SCCBE_DATA`, else `<app dir>/data`.
pub fn data_dir() -> PathBuf {
    scc_core::paths::data_root()
}

/// `WEB_DIR`.
pub fn web_dir() -> PathBuf {
    scc_core::paths::shell_web()
}

/// `SHELL_DIR`.
pub fn shell_dir() -> PathBuf {
    data_dir().join("shell")
}

/// `SETTINGS_PATH`.
pub fn settings_path() -> PathBuf {
    shell_dir().join("settings.json")
}

/// `FROZEN`: the built app (not `cargo run`). A release build counts as
/// built unless SCCBE_DEV is set; a debug build never does.
pub fn frozen() -> bool {
    if std::env::var_os("SCCBE_FROZEN").is_some() {
        return std::env::var("SCCBE_FROZEN").map(|v| v == "1").unwrap_or(false);
    }
    !cfg!(debug_assertions)
}

/// `ROLES`: what each kind of PC runs.
pub fn role(name: &str) -> Option<Value> {
    match name {
        "control" => Some(json!({"engine": true, "builder": true})),
        "hud" => Some(json!({"engine": false, "builder": false})),
        "stream" => Some(json!({"engine": false, "builder": false, "stream": true})),
        _ => None,
    }
}

/// `DEFAULTS`.
pub fn defaults() -> Value {
    json!({
        "http_port": 8770,
        "setup_done": false,
        "role": "control",
        "parts": {"engine": true, "builder": true, "stream": false,
                  "lol": false, "val": false, "cod": false, "rl": false, "smash": false, "ow": false, "r6": false, "eafc": false, "cs2": false, "bball": false, "football": false, "soccer": false, "baseball": false, "volley": false, "hockey": false},
        "control_pc": "",
        "control_pc_key": "",
        "separate_huds": false,
        "own_program": {"val": true},
        "background": "solid",
        "solid_colour": "#0c0c0e",
        "name": "",
        "other_networks": [],
        "network_opened": [],
    })
}

/// `_merge(base, extra)`: objects merged key by key.
pub fn merge(base: &Value, extra: &Value) -> Value {
    scc_core::store::merge(base, extra, &[])
}

/// `Settings`: the file merged over the defaults; every update saved whole
/// (`indent=2`, through `<file>.tmp`).
pub struct Settings {
    pub path: PathBuf,
    data: Mutex<Value>,
}

impl Settings {
    pub fn open(path: impl AsRef<Path>) -> Settings {
        let path = path.as_ref().to_path_buf();
        let mut data = defaults();
        if path.exists() {
            if let Ok(text) = std::fs::read_to_string(&path) {
                // (json.load: a broken file leaves the defaults; it isn't touched)
                if let Ok(v) = pyjson::loads(&text) {
                    if v.is_object() {
                        data = merge(&defaults(), &v);
                    }
                }
            }
        }
        Settings { path, data: Mutex::new(data) }
    }

    pub fn get(&self) -> Value {
        self.data.lock().clone()
    }

    /// One setting without copying everything.
    pub fn key(&self, k: &str) -> Value {
        self.data.lock().get(k).cloned().unwrap_or(Value::Null)
    }

    pub fn update(&self, changes: &Value) -> std::io::Result<Value> {
        let snapshot = {
            let mut d = self.data.lock();
            *d = merge(&d, changes);
            d.clone()
        };
        self.save(Some(&snapshot))?;
        Ok(snapshot)
    }

    pub fn save(&self, snapshot: Option<&Value>) -> std::io::Result<()> {
        let owned;
        let snap = match snapshot {
            Some(s) => s,
            None => {
                owned = self.get();
                &owned
            }
        };
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, pyjson::dumps_indent(snap, 2))?;
        scc_core::safefile::replace(&tmp, &self.path)
    }
}

/// `urlparse(text)` enough for the addresses typed in Settings:
/// (scheme, hostname lower-cased, port (Err: Python's ValueError text), the
/// rest) or None.
pub type UrlParts = (String, String, Result<Option<u16>, String>, String);
pub fn url_parts(text: &str) -> Option<UrlParts> {
    let (scheme, rest) = text.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let netloc = &rest[..end];
    let tail = rest[end..].to_string();
    let hostport = netloc.rsplit_once('@').map(|(_, h)| h).unwrap_or(netloc);
    let (host, port) = if let Some(r) = hostport.strip_prefix('[') {
        let (h, after) = r.split_once(']')?;
        let port = after.strip_prefix(':');
        (h.to_string(), port)
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (hostport.to_string(), None),
        }
    };
    let port = match port {
        Some("") | None => Ok(None),
        Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => match p.parse::<u64>() {
            Ok(n) if n <= 65535 => Ok(Some(n as u16)),
            _ => Err("Port out of range 0-65535".to_string()),
        },
        Some(p) => Err(format!("Port could not be cast to integer value as {}", crate::ros::py_repr(&serde_json::Value::String(p.to_string())))),
    };
    Some((scheme, host.to_ascii_lowercase(), port, tail))
}

/// `control_pc_url(text)`: the Control PC's GFX Engine as `http://host:port`
/// from whatever was typed.
pub fn control_pc_url(text: &str) -> Result<String, String> {
    let mut text = text.trim().to_string();
    if text.is_empty() {
        return Ok(String::new());
    }
    if !text.contains("://") {
        text = format!("http://{}", text);
    }
    let bad = || format!("That doesn't look like an address: {}", text);
    let Some((scheme, host, port, _)) = url_parts(&text) else { return Err(bad()) };
    if (scheme != "http" && scheme != "https") || host.is_empty() {
        return Err(bad());
    }
    let port = port?;
    let host = if host.contains(':') { format!("[{}]", host) } else { host };
    Ok(format!("{}://{}:{}", scheme, host, port.unwrap_or(8782)))
}

/// `web_file(rel)`: the file in the web folder for a URL path (None when it
/// climbs out or isn't there).
pub fn web_file(rel: &str) -> Option<PathBuf> {
    scc_core::paths::safe_join(&web_dir(), rel)
}

/// A `Map` from a JSON object (empty for anything else).
pub fn obj(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_pc_address() {
        assert_eq!(control_pc_url("192.168.2.40").unwrap(), "http://192.168.2.40:8782");
        assert_eq!(control_pc_url("192.168.2.40:9000").unwrap(), "http://192.168.2.40:9000");
        assert_eq!(control_pc_url("http://gfx-pc:8782/control#home").unwrap(), "http://gfx-pc:8782");
        assert_eq!(control_pc_url("").unwrap(), "");
        assert!(control_pc_url("ftp://x").is_err());
        assert_eq!(control_pc_url("HTTP://GFX:1").unwrap(), "http://gfx:1");
    }

    #[test]
    fn settings_save_and_merge() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s").join("settings.json");
        let s = Settings::open(&path);
        assert_eq!(s.get()["setup_done"], false);
        s.update(&json!({"parts": {"lol": true}, "name": "SCC"})).unwrap();
        let again = Settings::open(&path).get();
        assert_eq!(again["parts"]["lol"], true);
        assert_eq!(again["parts"]["engine"], true);
        assert_eq!(again["name"], "SCC");
        // (unknown keys kept)
        std::fs::write(&path, r#"{"something_newer": {"kept": 1}, "own_program": {"val": false}}"#).unwrap();
        let s = Settings::open(&path);
        assert_eq!(s.get()["something_newer"]["kept"], 1);
        assert_eq!(s.get()["own_program"]["val"], false);
    }
}
