//! Port of apps/lolhud/lolhud/config.py: settings for the HUD, saved to
//! config.json in data/lolhud.
//!
//! Everything here can be changed from the control panel while the app runs.

use parking_lot::Mutex;
use scc_core::signal::Signal;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "lolhud";

/// `DATA_DIR`: data/lolhud.
pub fn data_dir() -> PathBuf {
    scc_core::paths::part_data(FOLDER)
}

/// `WEB_DIR`: apps/lolhud/web in the resources.
pub fn web_dir() -> PathBuf {
    scc_core::paths::part_web(FOLDER)
}

/// Where the app's folders are (`DATA_DIR`, `WEB_DIR` and the folders under them).
#[derive(Clone, Debug)]
pub struct Dirs {
    pub data: PathBuf,
    pub web: PathBuf,
}

impl Dirs {
    pub fn new(data: PathBuf, web: PathBuf) -> Dirs {
        Dirs { data, web }
    }
    /// The app's real folders.
    pub fn default_dirs() -> Dirs {
        Dirs::new(data_dir(), web_dir())
    }
    /// `LOGO_DIR`: uploaded logos (served as assets/logos/...).
    pub fn logos(&self) -> PathBuf {
        self.data.join("logos")
    }
    /// `PROFILE_DIR`: imported HUD profiles.
    pub fn profiles(&self) -> PathBuf {
        self.data.join("profiles")
    }
    /// `MEDIA_DIR`: background videos.
    pub fn media(&self) -> PathBuf {
        self.data.join("media")
    }
    /// `SPONSOR_DIR`: uploaded sponsor logos (served as sponsors/...).
    pub fn sponsors(&self) -> PathBuf {
        self.data.join("sponsors")
    }
    /// `BUNDLED_LOGO_DIR` (app.py): the logos shipped with the app.
    pub fn bundled_logos(&self) -> PathBuf {
        self.web.join("assets").join("logos")
    }
    pub fn config_path(&self) -> PathBuf {
        self.data.join("config.json")
    }

    /// `web_file(rel)`: path on disk for a URL path like "assets/logos/x.png", or None.
    ///
    /// Uploaded logos live in LOGO_DIR (served as assets/logos/...); everything
    /// else comes from WEB_DIR. Paths that try to climb out are refused.
    pub fn web_file(&self, rel: &str) -> Option<PathBuf> {
        let rel = rel.replace('\\', "/");
        let rel = rel.trim_start_matches('/');
        let mut candidates: Vec<(PathBuf, &str)> = Vec::new();
        for (prefix, base) in
            [("assets/logos/", self.logos()), ("profiles/", self.profiles()), ("media/", self.media()), ("sponsors/", self.sponsors())]
        {
            if let Some(sub) = rel.strip_prefix(prefix) {
                candidates.push((base, sub));
            }
        }
        candidates.push((self.web.clone(), rel));
        for (base, sub) in candidates {
            if let Some(p) = normjoin(&base, sub) {
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        None
    }
}

/// `os.path.normpath(os.path.join(base, sub))`, when it stays under `base`
/// (strictly: `base` itself is refused).
pub fn normjoin(base: &Path, sub: &str) -> Option<PathBuf> {
    if sub.starts_with('/') {
        // (os.path.join with an absolute path: that path, outside base)
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for p in sub.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut out = base.to_path_buf();
    for p in parts {
        out.push(p);
    }
    Some(out)
}

pub fn defaults() -> Value {
    json!({
        "api_url": "https://127.0.0.1:2999/liveclientdata/allgamedata",
        "poll_interval": 1.0,
        "http_host": "127.0.0.1",
        "http_port": 8777,
        "https_port": 0,
        "allow_network": false,
        "companion_lan": false,
        "output_dir": "output",
        "left": {"name": "Team Left", "tricode": "SCC", "logo": "assets/logo_left.png", "wins": 0, "color": "#0a6d4c",
                 "cam_links": ["", "", "", "", ""]},
        "right": {"name": "Team Right", "tricode": "SCC", "logo": "assets/logo_right.png", "wins": 0, "color": "#bd1313",
                  "cam_links": ["", "", "", "", ""]},
        "logo_adjust": {},
        "best_of": 3,
        "profile": "scc-2026",
        "bg_video": DEFAULT_BG_VIDEO,
        "bg_speed": 1.0,
        "bg_tint": true,
        "bg_brightness": 1.0,
        "draft": {"read": false, "delay_on": true, "delay": 150, "score": true, "coaches": true, "spells": true,
                  "coach_left": "", "coach_right": "", "league_path": "",
                  "logo": "", "team_logos": true, "champ_names": true, "layout": "scc27",
                  "sponsor": "",
                  "bg_video": DEFAULT_BG_VIDEO, "bg_speed": 1.0, "bg_tint": true, "bg_brightness": 1.0,
                  "logo_adjust": {"event": {"scale": 1, "x": 0, "y": 0}, "left": {"scale": 1, "x": 0, "y": 0},
                                  "right": {"scale": 1, "x": 0, "y": 0}}},
        "gfx_engine": {"url": "", "name": "", "connected": false},
        "scoreboard": {"show": true},
        "fearless": {"show": true, "games": []},
        "sponsor_box": {"enabled": true, "rect": [0, 964, 304, 116], "sponsors": [], "seconds": 5,
                        "bg_video": "", "bg_image": "", "bg_speed": 1.0, "bg_tint": true, "bg_brightness": 1.0,
                        "logo_size": 0.75, "outline": false, "white": []},
        "overlay_screen": 0,
        "observer_url": "",
        "cams": {
            "enabled": true,
            "auto": true,
            "hold": 3.0,
            "delay": 150,
            "pin": {"left": 0, "right": 0},
            "director": false,
            "director_area": [120, 110, 1680, 690],
            "slots": {"left": [288, 821, 174, 259], "right": [1458, 821, 174, 259]},
        },
        "animations": {"first_blood": true},
        "strip_counters": {"dragons": true, "heralds": true, "grubs": true},
        "swap_sides": false,
        "gold_mode": "screen",
        "gold_ocr_boxes": {"blue": [804, 16, 54, 24], "red": [1106, 16, 54, 24]},
        "counter_ocr_boxes": {
            "blue": {"dragons": [517, 16, 26, 24], "heralds": [592, 16, 26, 24], "grubs": [662, 16, 26, 24],
                     "towers": [742, 16, 26, 24]},
            "red": {"towers": [1185, 16, 26, 24], "grubs": [1250, 16, 26, 24], "heralds": [1328, 16, 26, 24],
                    "dragons": [1407, 16, 26, 24]},
        },
        "screen_bars": true,
        "sidebar_bars": {"x": [31, 73], "hp_y": 209, "mana_y": 218, "step": 102.75},
        "manual_gold": {"left": 0, "right": 0},
        "gold_estimate_scale": 1.0,
        "passive_gold_start": 35,
        "gold_decimals": 1,
        "decimal_separator": ".",
        "timers": {
            "dragon_first": 300,
            "dragon_respawn": 300,
            "elder_respawn": 360,
            "grubs_first": 480,
            "grubs_waves": 1,
            "grubs_respawn": 240,
            "grubs_despawn": 885,
            "herald_first": 900,
            "herald_despawn": 1185,
            "baron_first": 1200,
            "baron_respawn": 360,
            "baron_buff": 180,
            "elder_buff": 150,
        },
        "next_dragon": "",
        "objective_timers": {"grubs": true, "dragon": true, "herald": true, "elder": true, "baron": true},
        "objective_timers_auto": false,
        "objective_timers_auto_count": 2,
    })
}

/// The background loop that ships with the app.
pub const DEFAULT_BG_VIDEO: &str = "profiles/scc-2026/bg_loop.mp4";

/// `_merge(base, extra)`.
pub fn merge(base: &Value, extra: &Value) -> Value {
    scc_core::store::merge(base, extra, &[])
}

/// Why the saved settings couldn't be read (the Python app doesn't start then).
#[derive(Debug)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ConfigError {}

/// `Config`: the settings in memory (deep copies handed out), saved whole on
/// every update with `json.dump(indent=2)`.
pub struct Config {
    pub path: PathBuf,
    data: Mutex<Value>,
    /// Bumped on every update (open pages and threads wait on it).
    pub changed: Signal,
    /// `output_dir()` relative to here.
    pub data_dir: PathBuf,
}

impl Config {
    /// `Config(path)`: the defaults, with the saved file merged over them.
    pub fn open(path: &Path, data_dir: &Path) -> Result<Config, ConfigError> {
        let mut data = defaults();
        if path.exists() {
            let text = std::fs::read_to_string(path).map_err(|e| ConfigError(e.to_string()))?;
            let text = text.trim_start_matches('\u{feff}');
            let mut saved = scc_core::pyjson::loads(text).map_err(|e| ConfigError(e.to_string()))?;
            if let Some(o) = saved.as_object_mut() {
                // Settings saved before the app shipped a loop have no video:
                // give them the default once (removing it afterwards sticks).
                let given = o.get("bg_default_given").map(scc_core::pyjson::truthy).unwrap_or(false);
                let has = o.get("bg_video").map(scc_core::pyjson::truthy).unwrap_or(false);
                if !given && !has {
                    o.insert("bg_video".into(), json!(DEFAULT_BG_VIDEO));
                }
            } else {
                return Err(ConfigError("'list' object has no attribute 'get'".into()));
            }
            data = merge(&defaults(), &saved);
        }
        data["bg_default_given"] = json!(true);
        Ok(Config { path: path.to_path_buf(), data: Mutex::new(data), changed: Signal::new(), data_dir: data_dir.to_path_buf() })
    }

    /// A copy of every setting.
    pub fn get(&self) -> Value {
        self.data.lock().clone()
    }

    /// Runs `f` on the settings without copying them.
    pub fn with<R>(&self, f: impl FnOnce(&Value) -> R) -> R {
        f(&self.data.lock())
    }

    /// One setting (Null when missing).
    pub fn key(&self, k: &str) -> Value {
        self.data.lock().get(k).cloned().unwrap_or(Value::Null)
    }

    /// `update(changes)`: merged in and saved; returns the new settings.
    pub fn update(&self, changes: &Value) -> std::io::Result<Value> {
        let snapshot = {
            let mut d = self.data.lock();
            scc_core::store::merge_into(&mut d, changes, &[]);
            d.clone()
        };
        self.changed.bump();
        self.save_value(&snapshot)?;
        Ok(snapshot)
    }

    pub fn save(&self) -> std::io::Result<()> {
        let snap = self.get();
        self.save_value(&snap)
    }

    fn save_value(&self, v: &Value) -> std::io::Result<()> {
        // One write at a time: two threads saving at once shared <path>.tmp,
        // and the second rename failed with "No such file" (a race the Python
        // has too). Serialising them changes nothing else.
        static WRITING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let _w = WRITING.lock();
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, scc_core::pyjson::dumps_indent(v, 2))?;
        std::fs::rename(&tmp, &self.path)
    }

    pub fn version(&self) -> u64 {
        self.changed.version()
    }

    /// `output_dir()`: absolute, or under DATA_DIR.
    pub fn output_dir(&self) -> PathBuf {
        let out = scc_core::pyjson::py_str(&self.key("output_dir"));
        let p = Path::new(&out);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.data_dir.join(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // (test_hud.py ConfigTests)
    #[test]
    fn update_merges_and_saves() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.json");
        let c = Config::open(&p, d.path()).unwrap();
        c.update(&json!({"left": {"name": "Fnatic"}, "best_of": 5})).unwrap();
        let again = Config::open(&p, d.path()).unwrap().get();
        assert_eq!(again["left"]["name"], "Fnatic");
        assert_eq!(again["left"]["tricode"], "SCC");
        assert_eq!(again["best_of"], 5);
    }

    #[test]
    fn default_background_loop() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.json");
        std::fs::write(&p, r#"{"bg_video": ""}"#).unwrap();
        let c = Config::open(&p, d.path()).unwrap();
        assert_eq!(c.get()["bg_video"], DEFAULT_BG_VIDEO);
        c.update(&json!({"bg_video": ""})).unwrap();
        assert_eq!(Config::open(&p, d.path()).unwrap().get()["bg_video"], "");
    }

    #[test]
    fn web_file_refuses_climbing() {
        let d = tempfile::tempdir().unwrap();
        let web = d.path().join("web");
        std::fs::create_dir_all(web.join("assets")).unwrap();
        std::fs::write(web.join("assets/a.png"), "x").unwrap();
        std::fs::create_dir_all(d.path().join("data/logos")).unwrap();
        std::fs::write(d.path().join("data/logos/l.png"), "x").unwrap();
        let dirs = Dirs::new(d.path().join("data"), web.clone());
        assert_eq!(dirs.web_file("assets/a.png"), Some(web.join("assets/a.png")));
        assert_eq!(dirs.web_file("/assets/logos/l.png"), Some(d.path().join("data/logos/l.png")));
        assert_eq!(dirs.web_file("../web/assets/a.png"), None);
        assert_eq!(dirs.web_file("assets/logos/../../config.json"), None);
    }
}
