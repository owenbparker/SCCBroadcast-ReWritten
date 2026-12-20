//! Port of apps/codhud/codhud/config.py: settings for the CoD HUD, saved to
//! config.json in data/codhud.
//!
//! Every position is in 1920x1080 screen pixels: the game's picture is scaled
//! to that size before it's read, whatever resolution it runs at. Settings
//! from older builds (the row glow, the score box gradient, the BO7 title)
//! are dropped when the file is loaded (as the Python does: only what this
//! build has is kept).

use parking_lot::Mutex;
use scc_core::pyjson::{dumps_indent, py_str};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const FOLDER: &str = "codhud";

/// Where everything is: the data folder (config.json, logos, maps,
/// scoreboards, certs) and the web folder (pages, pictures).
#[derive(Clone, Debug)]
pub struct Dirs {
    pub data: PathBuf,
    pub web: PathBuf,
}

impl Dirs {
    pub fn new(data: PathBuf, web: PathBuf) -> Dirs {
        Dirs { data, web }
    }
    /// The usual ones (data/codhud, apps/codhud/web).
    pub fn default_dirs() -> Dirs {
        Dirs { data: scc_core::paths::part_data(FOLDER), web: scc_core::paths::part_web(FOLDER) }
    }
    /// `CONFIG_PATH`.
    pub fn config_path(&self) -> PathBuf {
        self.data.join("config.json")
    }
    /// `LOGO_DIR`: team logos added from the control panel (served as logos/...).
    pub fn logos(&self) -> PathBuf {
        self.data.join("logos")
    }
    /// `mapbans.ART_DIR`: map pictures added on the Map bans page.
    pub fn art(&self) -> PathBuf {
        self.data.join("maps")
    }
    /// `mapbans.BUILTIN_ART_DIR`.
    pub fn builtin_art(&self) -> PathBuf {
        self.web.join("mapbans").join("maps")
    }
    /// The end-of-game scoreboards the reader saw (`ScoreboardSaver`).
    pub fn scoreboards(&self) -> PathBuf {
        self.data.join("scoreboards")
    }
}

pub const SPEC_YS: [i64; 4] = [115, 145, 179, 209];
/// Each scoreboard row's name (after the row number), and the spectated
/// player's name on the player card at the bottom right.
pub const NAME_YS: [i64; 4] = [99, 131, 163, 195];

fn rows(xs: &[i64], ys: &[i64], extra: &[(&str, Value)]) -> Value {
    let mut out = Vec::new();
    for &x in xs {
        for &y in ys {
            let mut o = Map::new();
            o.insert("x".into(), json!(x));
            o.insert("y".into(), json!(y));
            o.insert("enabled".into(), json!(true));
            for (k, v) in extra {
                o.insert((*k).into(), v.clone());
            }
            out.push(Value::Object(o));
        }
    }
    Value::Array(out)
}

/// `DEFAULTS`.
pub fn defaults() -> Value {
    json!({
        // Not the League (8777, and 8779 for its player cams) or VALORANT (8778)
        // HUD's port, so they can all run at once.
        "http_host": "127.0.0.1",
        "http_port": 8780,
        // The same over https (0: http_port + 10, i.e. 8790).
        "https_port": 0,
        "allow_network": false,
        "overlay_screen": 0,
        "observer_url": "",
        "capture": {"mode": "window", "window_title": "Call of Duty", "screen": 0, "poll_ms": 33},
        "detector": {"enabled": true,
                     "pixel1": {"x": 960, "y": 57, "color": "#23252D", "tolerance": 1},
                     "pixel2": {"enabled": true, "x": 1500, "y": 80, "color": "#333540", "tolerance": 1},
                     "pixel3": {"x": 420, "y": 80, "color": "#333540", "tolerance": 1},
                     "score_box_only": true},
        "spectated": {"idle_color": "#14151B", "tolerance": 2, "pixels": rows(&[444, 1664], &SPEC_YS, &[])},
        "names": {"enabled": true,
                  "rows": rows(&[113, 1337], &NAME_YS, &[("w", json!(338)), ("h", json!(28))]),
                  "card": {"x": 1418, "y": 900, "w": 298, "h": 54}},
        "match": {
            "left": {"name": "FUEL ESPORTS", "tricode": "FUEL", "logo": "", "wins": 0, "color": "#0B6B3A"},
            "right": {"name": "ST. CLAIR SAINTS", "tricode": "SCC", "logo": "assets/logos/st-clair-saints.png",
                      "wins": 0, "color": "#B8191C"},
            "best_of": 5,
        },
        "global": {"follow": true},
        "overlay": {"plates": true, "logos": true, "pips": true, "cam": true, "sponsor": true,
                    "colour": "#00542C", "global_colour": false, "global_accent": "",
                    "layout": {"v": 2, "cover_x": 727, "cover_top": 59, "cover_w": 88, "cover_h": 88,
                               "logo_size": 80, "logo_y": 63,
                               "best_of_w": 124, "best_of_h": 28, "best_of_y": 19, "best_of_text": 20,
                               "pip_y": 28, "pip_size": 12,
                               "cam_x": 1205, "cam_y": 896, "cam_w": 208, "cam_h": 130}},
        "fonts": {"name": "Gotham"},
        "sponsors": {"logos": []},
        "cams": {"enabled": true, "assign": {}, "links": [], "hidden": []},
        "postgame": {"enabled": true},
        "gameflow": {"mode": "auto", "map": ""},
        "map_bans": {"game": "mw4", "pools": null, "custom": [], "team_a": "left",
                     "bo3": {"steps": []}, "bo5": {"steps": []}, "bo7": {"steps": []},
                     "results": {}, "tournament_logo": "", "tournament_logo_wide": ""},
        "tournament_logo_kinds": {"mapbans": "square"},
        "gfx_engine": {"url": "", "name": "", "connected": false},
    })
}

/// `_merge(base, extra)`: dicts merged key by key, anything else replaced.
pub fn merge(base: &Value, extra: &Value) -> Value {
    scc_core::store::merge(base, extra, &[])
}

/// Python's name for a JSON value's type (error messages).
pub fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `int(key)` of a path part, with Python's error.
fn index_of(key: &str, len: usize, assign: bool) -> Result<usize, String> {
    let t = key.trim();
    let digits = t.strip_prefix(['-', '+']).unwrap_or(t);
    if digits.is_empty() || !digits.replace('_', "").chars().all(|c| c.is_ascii_digit()) || digits.starts_with('_') || digits.ends_with('_') {
        return Err(format!("invalid literal for int() with base 10: {}", crate::py::repr_str(key)));
    }
    let n: i128 = t.replace('_', "").parse().map_err(|_| format!("invalid literal for int() with base 10: {}", crate::py::repr_str(key)))?;
    let i = if n < 0 { len as i128 + n } else { n };
    if i < 0 || i >= len as i128 {
        return Err(if assign { "list assignment index out of range".into() } else { "list index out of range".into() });
    }
    Ok(i as usize)
}

fn step<'a>(node: &'a mut Value, key: &str) -> Result<&'a mut Value, String> {
    match node {
        Value::Array(a) => {
            let i = index_of(key, a.len(), false)?;
            Ok(&mut a[i])
        }
        Value::Object(o) => o.get_mut(key).ok_or_else(|| crate::py::repr_str(key)),
        Value::String(_) => Err("string indices must be integers, not 'str'".into()),
        other => Err(format!("'{}' object is not subscriptable", type_name(other))),
    }
}

/// `set_path(data, path, value)`: data with the setting at "a.b.0.c" set to
/// value (in place here; the Python returns a copy). Errors are the
/// Python's (`KeyError`, `IndexError`, `ValueError`, `TypeError` texts).
pub fn set_path(data: &mut Value, path: &str, value: Value) -> Result<(), String> {
    let keys: Vec<&str> = path.split('.').collect();
    let mut node = data;
    for key in &keys[..keys.len() - 1] {
        node = step(node, key)?;
    }
    let last = keys[keys.len() - 1];
    match node {
        Value::Array(a) => {
            let i = index_of(last, a.len(), true)?;
            a[i] = value;
        }
        Value::Object(o) => {
            o.insert(last.to_string(), value);
        }
        Value::String(s) => {
            // (`last in node`: a substring; then assigning into a str fails)
            if s.contains(last) {
                return Err("'str' object does not support item assignment".into());
            }
        }
        other => return Err(format!("argument of type '{}' is not iterable", type_name(other))),
    }
    Ok(())
}

/// `Config`: the settings with the defaults merged in, saved after every
/// change. `version` goes up with each change (the overlay's stream sends
/// the new look).
pub struct Config {
    pub path: PathBuf,
    data: Mutex<Value>,
    version: AtomicU64,
    defaults: Value,
}

impl Config {
    /// `Config(path)`: only what this build has is kept of a saved file;
    /// the old score box placement (layout v1) is replaced; port 8779 moves
    /// to 8780 (saved at once).
    pub fn open(path: &Path) -> Config {
        let defaults = defaults();
        let mut data = defaults.clone();
        let mut save_now = false;
        if path.exists() {
            let saved = std::fs::read_to_string(path)
                .ok()
                .and_then(|t| scc_core::pyjson::loads(t.trim_start_matches('\u{feff}')).ok())
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            let kept: Map<String, Value> =
                saved.as_object().unwrap().iter().filter(|(k, _)| defaults.get(k.as_str()).is_some()).map(|(k, v)| (k.clone(), v.clone())).collect();
            data = merge(&defaults, &Value::Object(kept));
            if let Some(m) = data.get_mut("match").and_then(Value::as_object_mut) {
                for side in ["left", "right"] {
                    if let Some(team) = m.get_mut(side).and_then(Value::as_object_mut) {
                        team.retain(|k, _| defaults["match"]["left"].get(k.as_str()).is_some());
                    }
                }
                m.retain(|k, _| defaults["match"].get(k.as_str()).is_some());
            }
            let saved_layout = saved.get("overlay").and_then(|o| o.get("layout")).cloned().unwrap_or(Value::Null);
            let has_layout = scc_core::pyjson::truthy(&saved_layout);
            if has_layout && saved_layout.get("v") != Some(&defaults["overlay"]["layout"]["v"]) {
                data["overlay"]["layout"] = defaults["overlay"]["layout"].clone();
            }
            // (v1.0.20's BEST OF text, 24px, was a bit big)
            if has_layout && saved_layout.get("best_of_text").and_then(Value::as_f64) == Some(24.0) {
                data["overlay"]["layout"]["best_of_text"] = defaults["overlay"]["layout"]["best_of_text"].clone();
            }
            // The first builds used 8779, which the League HUD's player cam page uses.
            if data.get("http_port").and_then(Value::as_f64) == Some(8779.0) {
                data["http_port"] = json!(8780);
                save_now = true;
            }
        }
        let c = Config { path: path.to_path_buf(), data: Mutex::new(data), version: AtomicU64::new(0), defaults };
        if save_now {
            let _ = c.save();
        }
        c
    }

    pub fn defaults(&self) -> &Value {
        &self.defaults
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::SeqCst)
    }

    /// A copy of the settings.
    pub fn get(&self) -> Value {
        self.data.lock().clone()
    }

    /// Runs `f` on the settings under the lock (no copy: the readers' loops).
    pub fn with<R>(&self, f: impl FnOnce(&Value) -> R) -> R {
        f(&self.data.lock())
    }

    /// `get()[key]` (a copy of one setting).
    pub fn key(&self, key: &str) -> Value {
        self.data.lock().get(key).cloned().unwrap_or(Value::Null)
    }

    fn changed(&self, snapshot: &Value) -> std::io::Result<()> {
        self.version.fetch_add(1, Ordering::SeqCst);
        self.write(snapshot)
    }

    /// `update(changes)`: merged in and saved; returns the new settings.
    pub fn update(&self, changes: &Value) -> std::io::Result<Value> {
        let snapshot = {
            let mut d = self.data.lock();
            scc_core::store::merge_into(&mut d, changes, &[]);
            d.clone()
        };
        self.changed(&snapshot)?;
        Ok(snapshot)
    }

    /// `set(path, value)`: one setting ("a.b.0.c") set and saved.
    pub fn set(&self, path: &str, value: Value) -> Result<Value, String> {
        let snapshot = {
            let mut d = self.data.lock();
            let mut copy = d.clone();
            set_path(&mut copy, path, value)?;
            *d = copy.clone();
            copy
        };
        self.changed(&snapshot).map_err(|e| scc_shared::enginelink::py_oserror(&e))?;
        Ok(snapshot)
    }

    /// `replace(data)`: everything, merged over the defaults, saved.
    pub fn replace(&self, data: &Value) -> std::io::Result<Value> {
        let snapshot = merge(&self.defaults, data);
        *self.data.lock() = snapshot.clone();
        self.changed(&snapshot)?;
        Ok(snapshot)
    }

    /// `save()`: what's there now.
    pub fn save(&self) -> std::io::Result<()> {
        let snapshot = self.get();
        self.write(&snapshot)
    }

    fn write(&self, snapshot: &Value) -> std::io::Result<()> {
        // json.dump(snapshot, f, indent=2) to <path>.tmp, then os.replace.
        // One write at a time: two threads saving at once shared <path>.tmp,
        // and the second rename failed with "No such file" (a race the Python
        // has too). Serialising them changes nothing else.
        static WRITING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let _w = WRITING.lock();
        let tmp = PathBuf::from(format!("{}.tmp", self.path.display()));
        std::fs::write(&tmp, dumps_indent(snapshot, 2))?;
        std::fs::rename(&tmp, &self.path)
    }
}

/// `str(x)` for the log.
pub fn text(v: &Value) -> String {
    py_str(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_shape() {
        let d = defaults();
        assert_eq!(d["spectated"]["pixels"].as_array().unwrap().len(), 8);
        assert_eq!(d["spectated"]["pixels"][4], json!({"x": 1664, "y": 115, "enabled": true}));
        assert_eq!(d["names"]["rows"][2], json!({"x": 113, "y": 163, "enabled": true, "w": 338, "h": 28}));
    }

    #[test]
    fn set_path_errors() {
        let mut d = defaults();
        set_path(&mut d, "names.rows.2.w", json!(500)).unwrap();
        assert_eq!(d["names"]["rows"][2]["w"], 500);
        assert_eq!(set_path(&mut d, "nope.x", json!(1)).unwrap_err(), "'nope'");
        assert_eq!(set_path(&mut d, "names.rows.9.w", json!(1)).unwrap_err(), "list index out of range");
        assert_eq!(set_path(&mut d, "names.rows.x.w", json!(1)).unwrap_err(), "invalid literal for int() with base 10: 'x'");
        assert_eq!(set_path(&mut d, "http_port.x", json!(1)).unwrap_err(), "argument of type 'int' is not iterable");
        assert_eq!(set_path(&mut d, "http_port.x.y", json!(1)).unwrap_err(), "'int' object is not subscriptable");
        set_path(&mut d, "names.rows.-1.w", json!(7)).unwrap();
        assert_eq!(d["names"]["rows"][7]["w"], 7);
    }
}
