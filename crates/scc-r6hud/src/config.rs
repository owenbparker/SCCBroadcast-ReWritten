//! Port of apps/r6hud/r6hud/config.py: settings for the Rainbow Six Siege
//! HUD, saved to config.json in its data folder (data/r6hud).
//!
//! Every position is in 1920x1080 screen pixels: the game's picture is scaled
//! to that size before it's read, whatever resolution it runs at.

use parking_lot::Mutex;
use scc_core::pyjson::dumps_indent;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub use scc_codhud::config::{set_path, type_name};

pub const FOLDER: &str = "r6hud";

/// Where everything is: the data folder (config.json, logos, maps,
/// stats.json, certs) and the web folder (pages, pictures).
#[derive(Clone, Debug)]
pub struct Dirs {
    pub data: PathBuf,
    pub web: PathBuf,
    /// `RESOURCE_DIR` (bin/r6-dissect.exe is looked for in it).
    pub resources: PathBuf,
}

impl Dirs {
    pub fn new(data: PathBuf, web: PathBuf) -> Dirs {
        let resources = web.parent().map(Path::to_path_buf).unwrap_or_else(|| web.clone());
        Dirs { data, web, resources }
    }
    /// The usual ones (data/r6hud, apps/r6hud/web).
    pub fn default_dirs() -> Dirs {
        Dirs::new(scc_core::paths::part_data(FOLDER), scc_core::paths::part_web(FOLDER))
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
    /// `stats.STATS_PATH`.
    pub fn stats_path(&self) -> PathBuf {
        self.data.join("stats.json")
    }
}

/// `_box(x, y, w, h, enabled)`.
fn bx(x: i64, y: i64, w: i64, h: i64) -> Value {
    json!({"x": x, "y": y, "w": w, "h": h, "enabled": true})
}

/// `DEFAULTS`.
pub fn defaults() -> Value {
    json!({
        // Not another game HUD's port (League 8777/8779, VALORANT 8778, CoD 8780,
        // RL 8781, GFX Engine 8782, Smash 8784, Overwatch 8785), so they can all run.
        "http_host": "127.0.0.1",
        "http_port": 8786,
        // The same over https (0: http_port + 10, i.e. 8796).
        "https_port": 0,
        "allow_network": false,
        "overlay_screen": 0,
        "observer_url": "",
        "capture": {"mode": "window", "window_title": "Rainbow Six", "screen": 0, "poll_ms": 100},
        "reader": {"enabled": true,
                   "every_ms": 250,
                   "score_left": bx(846, 62, 58, 52),
                   "score_right": bx(1014, 62, 56, 52),
                   "timer": bx(912, 62, 94, 52),
                   "spectated": bx(760, 1000, 400, 50),
                   "scores": true,
                   "timer_on": false,
                   "names": true},
        "match": {
            "left": {"name": "FUEL ESPORTS", "tricode": "FUEL", "logo": "", "wins": 0, "color": "#2C8DC4"},
            "right": {"name": "ST. CLAIR SAINTS", "tricode": "SCC", "logo": "assets/logos/st-clair-saints.png",
                      "wins": 0, "color": "#E8702A"},
            "best_of": 3,
        },
        "global": {"follow": true},
        "event": "",
        "game": {"left": 0, "right": 0, "left_side": "attack", "swap_after": 6, "win": 7,
                 "ot_left_side": "", "map": "", "planted": false, "recorded": false},
        "overlay": {"topbar": true, "names": true, "scorebar": true, "maps": true, "round": true, "timer": true, "cam": true,
                    "sponsor": true,
                    "colour": "#E4002B", "colour2": "#120C0F", "global_colour": true,
                    "global_accent": "", "global_accent2": "",
                    "layout": {"v": 2, "bar_y": 58, "names_y": 56, "cam_x": 812, "cam_y": 878, "cam_w": 296, "cam_h": 166,
                               "cam_name": true}},
        "fonts": {"name": ""},
        "sponsors": {"logos": []},
        "cams": {"enabled": true, "assign": {}, "links": [], "hidden": [], "live": ""},
        "postgame": {"replay_dir": "", "auto": false, "ops_secs": 5,
                     "screen": true, "board_cols": "score,kills,assists,deaths"},
        "map_bans": {"pool": null, "custom": [], "team_a": "left",
                     "bo1": {"steps": []}, "bo3": {"steps": []}, "bo5": {"steps": []},
                     "results": {}, "picks": {}, "tournament_logo": "", "tournament_logo_wide": ""},
        "tournament_logo_kinds": {"topbar": "square"},
        "gfx_engine": {"url": "", "name": "", "connected": false},
    })
}

/// `_merge(base, extra)`: dicts merged key by key, anything else replaced.
pub fn merge(base: &Value, extra: &Value) -> Value {
    scc_core::store::merge(base, extra, &[])
}

fn xywh(b: &Value) -> [Value; 4] {
    ["x", "y", "w", "h"].map(|k| b.get(k).cloned().unwrap_or(Value::Null))
}

fn ints(v: [i64; 4]) -> [Value; 4] {
    v.map(|n| json!(n))
}

/// Python's `==` of two values (1 == 1.0, True == 1).
fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(_) | Value::Bool(_), Value::Number(_) | Value::Bool(_)) => num(a) == num(b),
        _ => a == b,
    }
}

fn num(v: &Value) -> f64 {
    match v {
        Value::Bool(b) => *b as i64 as f64,
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn same4(a: &[Value; 4], b: &[Value; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| py_eq(x, y))
}

/// `_upgrade(data)`: saved settings from an older version, brought up to
/// date (only what was never changed by hand).
pub fn upgrade(data: &mut Value) {
    let defaults = defaults();
    if let Some(lay) = data.get_mut("overlay").and_then(|o| o.get_mut("layout")).and_then(Value::as_object_mut) {
        let v = lay.get("v").cloned().unwrap_or(Value::Null);
        let v = if scc_core::pyjson::truthy(&v) { v } else { json!(1) };
        if matches!(v, Value::Number(_) | Value::Bool(_)) && num(&v) < 2.0 {
            // The webcam moved down a little (as on BLAST R6 broadcasts): only if it's still where it started.
            let have = ["cam_x", "cam_y", "cam_w", "cam_h"].map(|k| lay.get(k).cloned().unwrap_or(Value::Null));
            if same4(&have, &ints([812, 856, 296, 166])) {
                lay.insert("cam_y".into(), json!(878));
            }
            lay.insert("v".into(), json!(2));
        }
    }
    // The reading boxes: the first guesses (y 14) replaced by the measured spots, unless moved by hand.
    let old = [("score_left", [812, 14, 70, 52]), ("score_right", [1038, 14, 70, 52]), ("timer", [892, 14, 136, 52])];
    if let Some(rd) = data.get_mut("reader").and_then(Value::as_object_mut) {
        for (key, want) in old {
            if let Some(b) = rd.get_mut(key).and_then(Value::as_object_mut) {
                let have = xywh(&Value::Object(b.clone()));
                if same4(&have, &ints(want)) {
                    for k in ["x", "y", "w", "h"] {
                        b.insert(k.into(), defaults["reader"][key][k].clone());
                    }
                }
            }
        }
    }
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
    /// `Config(path)`: only what this build has is kept of a saved file
    /// (top level); an unreadable file is set aside as `.unreadable`.
    pub fn open(path: &Path) -> Config {
        let defaults = defaults();
        let mut data = defaults.clone();
        if path.exists() {
            let saved = match std::fs::read(path).ok().and_then(|b| String::from_utf8(b).ok()).and_then(|t| scc_core::pyjson::loads(&t).ok()) {
                Some(v) => v,
                None => {
                    // (never lose it: the unreadable file is kept beside the new one)
                    let _ = std::fs::rename(path, format!("{}.unreadable", path.display()));
                    json!({})
                }
            };
            let kept: Map<String, Value> = match &saved {
                Value::Object(o) => o.iter().filter(|(k, _)| defaults.get(k.as_str()).is_some()).map(|(k, v)| (k.clone(), v.clone())).collect(),
                _ => Map::new(),
            };
            data = merge(&defaults, &Value::Object(kept));
            upgrade(&mut data);
        }
        Config { path: path.to_path_buf(), data: Mutex::new(data), version: AtomicU64::new(0), defaults }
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
        // os.makedirs(dirname); json.dump(snapshot, f, indent=2) to <path>.tmp, then os.replace.
        if let Some(d) = self.path.parent() {
            if !d.as_os_str().is_empty() {
                std::fs::create_dir_all(d)?;
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_shape() {
        let d = defaults();
        assert_eq!(d["reader"]["timer"], json!({"x": 912, "y": 62, "w": 94, "h": 52, "enabled": true}));
        assert_eq!(d["http_port"], 8786);
    }
}
