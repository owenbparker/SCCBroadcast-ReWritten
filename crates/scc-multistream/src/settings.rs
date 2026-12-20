//! Port of apps/multistream/multistream/settings.py: the saved settings
//! (data/multistream/config.json): each platform's stream key and whether
//! it's on. That's all Multistream needs: no logins, no platform APIs. Paste
//! a key, switch the platform on, and it goes live when OBS / vMix starts
//! streaming.
//!
//! Stream keys are kept here in plain text, on this PC only; the control
//! panel is only reachable from this PC.
//!
//! Older versions also kept logins, stream profiles and stream info here;
//! those are left in the file untouched (never thrown away), just no longer
//! used.

use crate::log::log;
use parking_lot::Mutex;
use regex::Regex;
use scc_core::pyjson::{py_str, truthy};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

// Video modes for a destination.
pub const COPY: &str = "copy"; // OBS's stream as it is (no re-encode, almost no CPU)
pub const CROP: &str = "crop"; // the middle of OBS's 16:9 picture as 9:16, re-encoded
pub const VERTICAL: &str = "vertical"; // OBS's second, vertical output (stream key "vertical")
pub const ENCODE: &str = "encode"; // OBS's picture as it is, re-encoded at a lower bitrate
pub const VIDEO_MODES: [&str; 4] = [COPY, CROP, VERTICAL, ENCODE];
pub const REENCODED: [&str; 2] = [CROP, ENCODE];

pub struct Platform {
    pub key: &'static str,
    pub name: &'static str,
    pub server: &'static str,
    /// the platform's server never changes, so its stream key is all it needs.
    pub fixed: bool,
    pub video: Option<&'static str>,
    pub help: &'static str,
}

/// `PLATFORMS` (in its order).
pub static PLATFORMS: [Platform; 6] = [
    Platform { key: "youtube", name: "YouTube", server: "rtmp://a.rtmp.youtube.com/live2", fixed: true, video: None,
               help: "YouTube Studio > Create > Go live > Stream > Stream key (use a reusable key)" },
    Platform { key: "twitch", name: "Twitch", server: "rtmp://live.twitch.tv/app", fixed: true, video: None,
               help: "Twitch Creator Dashboard > Settings > Stream > Primary Stream key" },
    Platform { key: "x", name: "X", server: "", fixed: false, video: None,
               help: "X Media Studio > Producer > Sources > Create source: copy its RTMP URL and Stream key" },
    Platform { key: "tiktok", name: "TikTok", server: "", fixed: false, video: Some(CROP),
               help: "TikTok LIVE Center > Go LIVE > Stream key: copy the Server URL and Stream key (they can change every time you go live)" },
    Platform { key: "facebook", name: "Facebook", server: "rtmps://live-api-s.facebook.com:443/rtmp/", fixed: true, video: None,
               help: "Facebook Live Producer > Streaming software > Stream key (turn on \"Use a persistent stream key\")" },
    Platform { key: "custom", name: "RTMP", server: "", fixed: false, video: None,
               help: "Any RTMP or RTMPS server (Kick, Trovo, a second YouTube channel...) and its stream key" },
];
pub const DEFAULT_ORDER: [&str; 5] = ["youtube", "twitch", "x", "tiktok", "facebook"];

/// `PLATFORMS.get(key)` (only a string can be a key).
pub fn platform(key: &Value) -> Option<&'static Platform> {
    key.as_str().and_then(platform_str)
}

pub fn platform_str(key: &str) -> Option<&'static Platform> {
    PLATFORMS.iter().find(|p| p.key == key)
}

fn custom() -> &'static Platform {
    &PLATFORMS[5]
}

/// Python's `str.strip()` (its whitespace includes \x1c-\x1f).
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c))
}

/// `str(x or "")`
fn str_or_empty(v: &Value) -> String {
    if truthy(v) {
        py_str(v)
    } else {
        String::new()
    }
}

/// `int(x)` of a JSON value: Err(("ValueError" | "TypeError", message)).
pub fn py_int(v: &Value) -> Result<i64, (&'static str, String)> {
    match v {
        Value::Bool(b) => Ok(*b as i64),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(u) = n.as_u64() {
                Ok(u.min(i64::MAX as u64) as i64)
            } else {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if f.is_nan() {
                    Err(("ValueError", "cannot convert float NaN to integer".into()))
                } else if f.is_infinite() {
                    Err(("OverflowError", "cannot convert float infinity to integer".into()))
                } else {
                    Ok(f.trunc() as i64)
                }
            }
        }
        Value::String(s) => {
            let t = py_strip(s);
            let (neg, digits) = match t.strip_prefix('-') {
                Some(r) => (true, r),
                None => (false, t.strip_prefix('+').unwrap_or(t)),
            };
            let ok = !digits.is_empty()
                && !digits.starts_with('_')
                && !digits.ends_with('_')
                && !digits.contains("__")
                && digits.chars().all(|c| c.is_ascii_digit() || c == '_');
            if !ok {
                return Err(("ValueError", format!("invalid literal for int() with base 10: {}", py_repr_str(s))));
            }
            let clean: String = digits.chars().filter(|c| *c != '_').collect();
            let n: i128 = clean.parse().unwrap_or(i128::MAX);
            let n = if neg { -n } else { n };
            Ok(n.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
        }
        Value::Null => Err(("TypeError", "int() argument must be a string, a bytes-like object or a real number, not 'NoneType'".into())),
        Value::Array(_) => Err(("TypeError", "int() argument must be a string, a bytes-like object or a real number, not 'list'".into())),
        Value::Object(_) => Err(("TypeError", "int() argument must be a string, a bytes-like object or a real number, not 'dict'".into())),
    }
}

/// `repr(s)` of a str (enough for error messages).
pub fn py_repr_str(s: &str) -> String {
    if s.contains('\'') && !s.contains('"') {
        format!("\"{}\"", s)
    } else {
        format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

fn random_hex6() -> String {
    use rand::Rng;
    let mut r = rand::rng();
    (0..6).map(|_| std::char::from_digit(r.random_range(0..16), 16).unwrap()).collect()
}

/// `new_destination(platform, **fields)`: `platform` as given (any JSON value).
pub fn new_destination_v(platform_v: &Value, fields: Option<&Map<String, Value>>) -> Value {
    let p = platform(platform_v).unwrap_or(custom());
    let id = if platform_v.as_str() == Some("custom") { json!(format!("rtmp-{}", random_hex6())) } else { platform_v.clone() };
    let plat = if platform(platform_v).is_some() { platform_v.clone() } else { json!("custom") };
    let mut d = Map::new();
    d.insert("id".into(), id);
    d.insert("platform".into(), plat);
    d.insert("name".into(), json!(p.name));
    d.insert("enabled".into(), json!(false));
    d.insert("server".into(), json!(p.server));
    d.insert("key".into(), json!(""));
    d.insert("video".into(), json!(p.video.unwrap_or(COPY)));
    d.insert("bitrate".into(), json!(6000));
    if let Some(f) = fields {
        for (k, v) in f {
            d.insert(k.clone(), v.clone());
        }
    }
    Value::Object(d)
}

pub fn new_destination(platform: &str, fields: Value) -> Value {
    new_destination_v(&json!(platform), fields.as_object())
}

/// `defaults()`
pub fn defaults() -> Value {
    json!({"destinations": DEFAULT_ORDER.iter().map(|p| new_destination(p, Value::Null)).collect::<Vec<_>>(),
           "lan": false,          // let other PCs on the network stream in
           "encoder": "auto"})    // for re-encoded (cropped) outputs
}

fn re(pat: &'static str, cell: &'static OnceLock<Regex>) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

fn rtmp_start(s: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(r"(?i)^rtmps?://", &R).is_match(s)
}

/// `split_url(text)`: a whole stream URL pasted as the key -> (server, key):
/// "rtmp://live.twitch.tv/app/live_123" -> ("rtmp://live.twitch.tv/app", "live_123").
pub fn split_url(text: &str) -> Option<(String, String)> {
    static R: OnceLock<Regex> = OnceLock::new();
    // (Python's \s also matches \x1c-\x1f)
    let r = re(r"(?i)^(rtmps?://[^/\s\x1c-\x1f]+(?::\d+)?/(?:[^\s\x1c-\x1f]*/)?)([^/\s\x1c-\x1f]+)$", &R);
    let m = r.captures(text)?;
    Some((m[1].trim_end_matches('/').to_string(), m[2].to_string()))
}

/// `clean_key(text)`: a stream key as pasted: no spaces, line breaks or
/// invisible characters (copying from a web page often brings some along).
pub fn clean_key(text: &Value) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    re(r"[\s\x1c-\x1f\x{200b}-\x{200d}\x{feff}]+", &R).replace_all(&str_or_empty(text), "").into_owned()
}

/// `clean_destination(d, old)`: a destination as sent by the control panel
/// -> a saved one. Err: the ValueError's message.
pub fn clean_destination(d: &Map<String, Value>, old: Option<&Value>) -> Result<Value, String> {
    let mut out = match old {
        Some(o) if o.is_object() => o.as_object().unwrap().clone(),
        _ => {
            let p = d.get("platform").map(str_or_empty).filter(|s| !s.is_empty()).unwrap_or_else(|| "custom".into());
            new_destination(&p, Value::Null).as_object().unwrap().clone()
        }
    };
    for field in ["name", "server"] {
        if let Some(v) = d.get(field) {
            out.insert(field.into(), json!(py_strip(&str_or_empty(v))));
        }
    }
    if let Some(k) = d.get("key") {
        let mut key = clean_key(k);
        let whole = if rtmp_start(&key) { split_url(&key) } else { None };
        if let Some((server, k2)) = whole {
            // The whole address pasted into the key box: keep the key, and the
            // server too where the platform's server isn't fixed.
            let fixed = out.get("platform").and_then(platform).map(|p| p.fixed).unwrap_or(false);
            if !fixed && !d.contains_key("server") {
                out.insert("server".into(), json!(server));
            }
            key = k2;
        } else if rtmp_start(&key) {
            return Err("That looks like the server address. Paste the stream key here (the server is already set)".into());
        }
        out.insert("key".into(), json!(key));
    }
    if let Some(e) = d.get("enabled") {
        out.insert("enabled".into(), json!(truthy(e)));
    }
    if let Some(v) = d.get("video") {
        if !v.as_str().map(|s| VIDEO_MODES.contains(&s)).unwrap_or(false) {
            return Err(format!("Unknown video mode: {}", py_str(v)));
        }
        out.insert("video".into(), v.clone());
    }
    if let Some(b) = d.get("bitrate") {
        match py_int(b) {
            Ok(n) => {
                out.insert("bitrate".into(), json!(n.clamp(500, 20000)));
            }
            Err(_) => return Err("Bitrate must be a number (kbps)".into()),
        }
    }
    let server = out.get("server").cloned().unwrap_or(Value::Null);
    if truthy(&server) && !rtmp_start(&py_str(&server)) {
        return Err("The server should start with rtmp:// or rtmps://".into());
    }
    if !truthy(out.get("name").unwrap_or(&Value::Null)) {
        let p = out.get("platform").and_then(platform).unwrap_or(custom());
        out.insert("name".into(), json!(p.name));
    }
    Ok(Value::Object(out))
}

/// `(d.get(k) or "").strip()`
fn text_of(d: &Value, k: &str) -> String {
    py_strip(&str_or_empty(d.get(k).unwrap_or(&Value::Null))).to_string()
}

/// `server_of(d)`: where it streams to: YouTube, Twitch and Facebook always
/// use their own server (only their stream key is asked for).
pub fn server_of(d: &Value) -> String {
    match d.get("platform").and_then(platform) {
        Some(p) if p.fixed => p.server.to_string(),
        _ => text_of(d, "server"),
    }
}

/// `missing(d)`: what a destination still needs before it can go live, or "".
pub fn missing(d: &Value) -> &'static str {
    if server_of(d).is_empty() {
        return "Paste the server URL and stream key";
    }
    if text_of(d, "key").is_empty() && d.get("platform").and_then(|p| p.as_str()) != Some("custom") {
        return "Paste the stream key";
    }
    ""
}

/// `target_url(d)`: the full address FFmpeg pushes to: server + stream key.
pub fn target_url(d: &Value) -> String {
    let server = server_of(d);
    let key = text_of(d, "key");
    if key.is_empty() {
        return server;
    }
    format!("{}/{}", server.trim_end_matches('/'), key)
}

/// An error out of `Settings`: a ValueError (bad value) or an OSError (couldn't save).
#[derive(Debug)]
pub enum SettingsError {
    Value(String),
    Os(String),
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SettingsError::Value(s) | SettingsError::Os(s) => f.write_str(s),
        }
    }
}

pub struct Settings {
    pub path: PathBuf,
    data: Mutex<Value>,
}

impl Settings {
    /// `Settings(path)`. Err: the file holds JSON that isn't an object (the
    /// Python fails to start then too, with this AttributeError).
    pub fn new(path: &Path) -> Result<Settings, String> {
        let s = Settings { path: path.to_path_buf(), data: Mutex::new(defaults()) };
        s.load()?;
        Ok(s)
    }

    pub fn load(&self) -> Result<(), String> {
        if !self.path.is_file() {
            return Ok(());
        }
        let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let saved = match std::fs::read(&self.path) {
            Err(e) => {
                log(format!("Couldn't read {} ({}); using defaults", name, procs_err(&e, &self.path)), "warn");
                return Ok(());
            }
            Ok(b) => match String::from_utf8(b) {
                Err(e) => {
                    let pos = e.utf8_error().valid_up_to();
                    let byte = e.as_bytes()[pos];
                    log(format!("Couldn't read {} ('utf-8' codec can't decode byte 0x{:02x} in position {}: invalid start byte); using defaults", name, byte, pos), "warn");
                    return Ok(());
                }
                Ok(text) => {
                    // (json.load: a BOM is an error too)
                    match scc_core::pyjson::loads_error(&text) {
                        Some(msg) => {
                            log(format!("Couldn't read {} ({}); using defaults", name, msg), "warn");
                            return Ok(());
                        }
                        None => match scc_core::pyjson::loads(&text) {
                            Ok(v) => v,
                            Err(e) => {
                                log(format!("Couldn't read {} ({}); using defaults", name, e), "warn");
                                return Ok(());
                            }
                        },
                    }
                }
            },
        };
        let Some(saved) = saved.as_object() else {
            let t = match saved {
                Value::Array(_) => "list",
                Value::String(_) => "str",
                Value::Number(ref n) if n.is_f64() => "float",
                Value::Number(_) => "int",
                Value::Bool(_) => "bool",
                _ => "NoneType",
            };
            return Err(format!("AttributeError: '{}' object has no attribute 'items'", t));
        };
        let mut data = defaults();
        let dm = data.as_object_mut().unwrap();
        // (everything in the file is kept, even what this version doesn't use)
        for (k, v) in saved {
            if k != "destinations" {
                dm.insert(k.clone(), v.clone());
            }
        }
        if let Some(Value::Array(list)) = saved.get("destinations") {
            let dests: Vec<Value> = list
                .iter()
                .filter_map(|d| d.as_object())
                .filter(|d| truthy(d.get("id").unwrap_or(&Value::Null)))
                .map(|d| new_destination_v(d.get("platform").unwrap_or(&json!("custom")), Some(d)))
                .collect();
            dm.insert("destinations".into(), Value::Array(dests));
        }
        *self.data.lock() = data;
        Ok(())
    }

    /// `save()`: config.json.tmp, then over config.json (indent 2, as
    /// Python's text mode writes it: CRLF on Windows).
    fn save(&self, data: &Value) -> Result<(), SettingsError> {
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let text = text_mode(&scc_core::pyjson::dumps_indent(data, 2));
        std::fs::write(&tmp, text).map_err(|e| SettingsError::Os(procs_err(&e, &tmp)))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| SettingsError::Os(procs_err(&e, &tmp)))?;
        Ok(())
    }

    pub fn snapshot(&self) -> Value {
        self.data.lock().clone()
    }

    /// `destinations()` (a copy).
    pub fn destinations(&self) -> Vec<Value> {
        self.data.lock().get("destinations").and_then(|d| d.as_array()).cloned().unwrap_or_default()
    }

    /// `snapshot().get(key)`
    pub fn get(&self, key: &str) -> Value {
        self.data.lock().get(key).cloned().unwrap_or(Value::Null)
    }

    /// `settings.data["destinations"] = ...` (the self-test's own settings).
    pub fn set_destinations(&self, dests: Vec<Value>) {
        self.data.lock()["destinations"] = Value::Array(dests);
    }

    /// `update_destination(d)`: add (no id or unknown id) or change one destination.
    pub fn update_destination(&self, d: &Map<String, Value>) -> Result<Value, SettingsError> {
        let mut data = self.data.lock();
        let want = d.get("id").cloned().unwrap_or(Value::Null);
        let new = {
            if !data["destinations"].is_array() {
                data["destinations"] = json!([]);
            }
            let dests = data["destinations"].as_array_mut().unwrap();
            let i = dests.iter().position(|x| x.get("id").unwrap_or(&Value::Null) == &want);
            match i {
                None => {
                    let new = clean_destination(d, None).map_err(SettingsError::Value)?;
                    dests.push(new.clone());
                    new
                }
                Some(i) => {
                    let new = clean_destination(d, Some(&dests[i])).map_err(SettingsError::Value)?;
                    dests[i] = new.clone();
                    new
                }
            }
        };
        self.save(&data)?;
        Ok(new)
    }

    /// `remove_destination(dest_id)`
    pub fn remove_destination(&self, dest_id: &Value) -> Result<(), SettingsError> {
        let mut data = self.data.lock();
        let kept: Vec<Value> = data["destinations"]
            .as_array()
            .map(|a| a.iter().filter(|d| d.get("id").unwrap_or(&Value::Null) != dest_id).cloned().collect())
            .unwrap_or_default();
        data["destinations"] = Value::Array(kept);
        self.save(&data)
    }

    /// `set(lan=..., encoder=...)`
    pub fn set(&self, values: &[(&str, Value)]) -> Result<(), SettingsError> {
        let mut data = self.data.lock();
        for (k, v) in values {
            if *k != "lan" && *k != "encoder" {
                return Err(SettingsError::Value(format!("Unknown setting: {}", k)));
            }
            data[*k] = v.clone();
        }
        self.save(&data)
    }
}

/// Text as Python's text mode writes it ("\n" is "\r\n" on Windows).
pub fn text_mode(s: &str) -> String {
    if cfg!(windows) {
        s.replace('\n', "\r\n")
    } else {
        s.to_string()
    }
}

/// `str(OSError)` with its file name.
pub fn procs_err(e: &std::io::Error, path: &Path) -> String {
    if e.raw_os_error().is_some() {
        format!("{}: '{}'", scc_shared::enginelink::py_oserror(e), path.display())
    } else {
        e.to_string()
    }
}
