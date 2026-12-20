//! Port of apps/rlhud/rlhud/config.py: settings for the Rocket League HUD,
//! saved to config.json in data/rlhud. Everything here can be changed from
//! the control panel while the app runs.

use parking_lot::Mutex;
use scc_core::pyjson::truthy;
use serde_json::{json, Map, Value};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const FOLDER: &str = "rlhud";

/// `DATA_DIR`: data/rlhud.
pub fn data_dir() -> PathBuf {
    scc_core::paths::part_data(FOLDER)
}

/// `RESOURCE_DIR`: apps/rlhud in the resources.
pub fn resource_dir() -> PathBuf {
    scc_core::paths::part_resources(FOLDER)
}

/// `WEB_DIR`: apps/rlhud/web.
pub fn web_dir() -> PathBuf {
    resource_dir().join("web")
}

/// The GFX Engine's own SCC replay stinger (its starter project).
pub fn builtin_stinger_dir() -> PathBuf {
    scc_core::paths::part_resources("gfxengine").join("starter").join("assets").join("stingers")
}

/// Where a HUD keeps what (`LOGO_DIR`, `SPONSOR_DIR`, `STINGER_DIR`).
#[derive(Clone, Debug)]
pub struct Dirs {
    pub data: PathBuf,
    pub web: PathBuf,
    pub builtin_stingers: PathBuf,
}

impl Dirs {
    pub fn new(data: PathBuf, web: PathBuf, builtin_stingers: PathBuf) -> Dirs {
        Dirs { data, web, builtin_stingers }
    }
    /// The usual folders (data/rlhud, apps/rlhud/web, the engine's stingers).
    pub fn usual() -> Dirs {
        Dirs::new(data_dir(), web_dir(), builtin_stinger_dir())
    }
    /// Uploaded team logos (served as logos/...).
    pub fn logos(&self) -> PathBuf {
        self.data.join("logos")
    }
    /// Uploaded sponsor logos (served as sponsors/...).
    pub fn sponsors(&self) -> PathBuf {
        self.data.join("sponsors")
    }
    /// The uploaded replay stinger (served as stingers/...).
    pub fn stingers(&self) -> PathBuf {
        self.data.join("stingers")
    }
    pub fn config_path(&self) -> PathBuf {
        self.data.join("config.json")
    }
}

pub fn defaults() -> Value {
    json!({
        // Not the League (8777, 8779), VALORANT (8778) or CoD (8780) HUD's ports.
        "http_host": "127.0.0.1",
        "http_port": 8781,
        // The same over https (http_port + 10 when not set): VDO.Ninja cam links on another PC.
        "https_port": null,
        "allow_network": false,
        // Rocket League's Stats API: read the game on this PC (GFX), at this address.
        "stats_api": {"read": false, "host": "127.0.0.1", "port": 49123, "web_port": 49124},
        // Observer client: the GFX PC whose HUD to show and send the game to.
        "observer_url": "",
        "overlay_screen": 0,
        // The teams: blue (left) and orange (right), as the game has them. A team
        // on its side's colour (SIDE_COLOURS) shows the colour of whichever side
        // it's on; another colour goes with the team.
        "left": {"name": "TEAM FALCONS", "tricode": "FLCN", "region": "MENA2", "logo": "", "color": "#1BA9F5", "wins": 2},
        "right": {"name": "NRG", "tricode": "NRG", "region": "NA1", "logo": "", "color": "#F26522", "wins": 1},
        // Read from the game (series.rs): which team is on Blue / Orange
        // (sides), and a game won for the team whose colour won it (wins).
        "auto_series": {"sides": true, "wins": true},
        // The game last given a win ({"match": MatchGuid, "side", "at"}): not counted twice.
        "last_game_won": {},
        // The players seen with each team (by team name), for telling which side it's on.
        "lineups": {},
        "best_of": 7,
        // The scorebug's header: the event (shown with the team names) and the stage.
        "event": "ROCKET LEAGUE 2026 WORLD CHAMPIONSHIP",
        "stage": "PLAYOFFS | QUARTERFINAL",
        // The scorebug: "auto", "compact" or "expanded".
        "scorebug": "auto",
        // Player names to show instead of the in-game ones: {"in-game name": "shown name"}.
        "names": {},
        // Sponsor logos under the blue team's boost list, in turn, each for this many seconds.
        "sponsors": [],
        // Those of them the GFX Engine says keep their colours where the design draws them white.
        "sponsor_colour": [],
        "sponsor_seconds": 8,
        "show": {"players": true, "sponsors": true, "target": true, "boost": true, "events": true, "goal_cams": true, "replay_cams": true},
        // Player cams: SCC Player Cam (by in-game name), or a link typed beside a
        // player's in-game name, which wins; "hidden": in-game names whose cam isn't shown.
        "cams": {"on": true, "links": [], "hidden": []},
        // The overlay made in the GFX Engine (Composer > Add to a HUD).
        "look": {"use": true},
        // The built-in design at /overlay: "classic", "gerrit2026" or "newgerrit".
        "design": "newgerrit",
        // NEW GERRIT's replay stinger (see replaystinger.rs).
        "replay_stinger": {"src": "", "name": "", "cut": null, "on": true},
        // Stats to CSV (scc-rlcsv): written as the game sends them, into this folder.
        "csv_export": {"on": true, "folder": ""},
        // The SCC GFX Engine this HUD sends its game and series to.
        "gfx_engine": {"url": "", "name": "", "connected": false},
    })
}

/// The sides' own colours (owen, 2026-12-03): Blue #1BA9F5 (left), Orange #F26522 (right).
pub fn side_colour(side: &str) -> &'static str {
    if side == "left" {
        "#1BA9F5"
    } else {
        "#F26522"
    }
}

/// A Colour box on one of these is "the side's colour", not the team's own:
/// the sides' colours, the HUD's first defaults, or empty.
pub const SIDE_LIKE: [&str; 5] = ["", "#1ba9f5", "#f26522", "#1d5fd6", "#d1892b"];

/// `is_side_colour(value)`.
pub fn is_side_colour(value: &Value) -> bool {
    let t = scc_core::util::s(value).trim().to_lowercase();
    SIDE_LIKE.contains(&t.as_str())
}

/// `_merge(base, extra)`: "names" replaced whole (at any depth), other dicts merged.
pub fn merge(base: &Value, extra: &Value) -> Value {
    scc_core::store::merge(base, extra, &["names"])
}

/// `Config`: the settings (a lock, a version, saved whole on each change).
pub struct Config {
    pub path: PathBuf,
    data: Mutex<Value>,
    version: AtomicU64,
}

impl Config {
    /// `Config(path)`: the saved file over the defaults (a broken one: the defaults).
    pub fn open(path: &Path) -> Config {
        let mut data = defaults();
        if path.exists() {
            let saved = std::fs::read_to_string(path).ok().and_then(|t| scc_core::pyjson::loads(&t).ok());
            if let Some(saved) = saved {
                data = merge(&defaults(), &saved);
            }
            // (a box on the HUD's first defaults, or on the other side's colour
            // from an older swap: the side's own colour now)
            for side in ["left", "right"] {
                if let Some(team) = data.get_mut(side).and_then(Value::as_object_mut) {
                    let c = team.get("color").cloned().unwrap_or(Value::Null);
                    if truthy(&c) && is_side_colour(&c) {
                        team.insert("color".into(), json!(side_colour(side)));
                    }
                }
            }
        }
        Config { path: path.to_path_buf(), data: Mutex::new(data), version: AtomicU64::new(0) }
    }

    /// A copy of the settings.
    pub fn get(&self) -> Value {
        self.data.lock().clone()
    }

    /// Runs `f` on the settings under the lock (no copy).
    pub fn with<R>(&self, f: impl FnOnce(&Value) -> R) -> R {
        f(&self.data.lock())
    }

    /// One setting (`get()[key]`), Null when missing.
    pub fn key(&self, key: &str) -> Value {
        self.data.lock().get(key).cloned().unwrap_or(Value::Null)
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::SeqCst)
    }

    /// `update(changes)`: merged in and saved; the new settings.
    pub fn update(&self, changes: &Value) -> std::io::Result<Value> {
        let snapshot = {
            let mut d = self.data.lock();
            scc_core::store::merge_into(&mut d, changes, &["names"]);
            self.version.fetch_add(1, Ordering::SeqCst);
            d.clone()
        };
        self.save_snapshot(&snapshot)?;
        Ok(snapshot)
    }

    /// `replace(key, value)`: one setting replaced whole.
    pub fn replace(&self, key: &str, value: Value) -> std::io::Result<Value> {
        let snapshot = {
            let mut d = self.data.lock();
            if !d.is_object() {
                *d = Value::Object(Map::new());
            }
            d.as_object_mut().unwrap().insert(key.into(), value);
            self.version.fetch_add(1, Ordering::SeqCst);
            d.clone()
        };
        self.save_snapshot(&snapshot)?;
        Ok(snapshot)
    }

    /// `save()`: what's there now.
    pub fn save(&self) -> std::io::Result<()> {
        let s = self.get();
        self.save_snapshot(&s)
    }

    fn save_snapshot(&self, snapshot: &Value) -> std::io::Result<()> {
        // One write at a time: two threads saving at once shared <path>.tmp,
        // and the second rename failed with "No such file" (a race the Python
        // has too). Serialising them changes nothing else.
        static WRITING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let _w = WRITING.lock();
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, scc_core::pyjson::dumps_indent(snapshot, 2))?;
        std::fs::rename(&tmp, &self.path)
    }
}

/// `os.path.normpath` (lexical: "." and ".." folded, no disk access).
pub fn normpath(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `web_file(rel)`: path on disk for a URL path (unquoted): uploaded logos
/// (logos/...), sponsors (sponsors/...), stingers (stingers/...), the
/// engine's built-in stinger (builtin-stinger/...), else the web folder.
/// Paths that climb out are refused.
pub fn web_file(dirs: &Dirs, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let mut rel = rel.trim_start_matches('/').to_string();
    let mut base = dirs.web.clone();
    // (as the Python: each prefix in turn, on what's left of the path)
    for (prefix, folder) in [
        ("logos/", dirs.logos()),
        ("sponsors/", dirs.sponsors()),
        ("stingers/", dirs.stingers()),
        ("builtin-stinger/", dirs.builtin_stingers.clone()),
    ] {
        if let Some(r) = rel.strip_prefix(prefix) {
            base = folder;
            rel = r.to_string();
        }
    }
    if rel.contains(':') && cfg!(windows) {
        return None;
    }
    let path = normpath(&base.join(&rel));
    let nbase = normpath(&base);
    if !path.starts_with(&nbase) || path == nbase || !path.is_file() {
        return None;
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_and_merge() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("old.json");
        std::fs::write(&p, r##"{"left": {"color": "#d1892b"}, "right": {"color": "#1d5fd6"}}"##).unwrap();
        let c = Config::open(&p).get();
        assert_eq!((c["left"]["color"].as_str(), c["right"]["color"].as_str()), (Some("#1BA9F5"), Some("#F26522")));
        std::fs::write(&p, r##"{"left": {"color": "#ff0000"}, "right": {"color": ""}}"##).unwrap();
        let c = Config::open(&p).get();
        assert_eq!((c["left"]["color"].as_str(), c["right"]["color"].as_str()), (Some("#ff0000"), Some("")));
        let cfg = Config::open(&d.path().join("config.json"));
        cfg.update(&json!({"names": {"A": "a"}})).unwrap();
        cfg.update(&json!({"names": {"B": "b"}, "left": {"name": "X"}})).unwrap();
        let c = cfg.get();
        assert_eq!(c["names"], json!({"B": "b"}));
        assert_eq!(c["left"]["tricode"], "FLCN");
        assert_eq!(cfg.version(), 2);
    }

    #[test]
    fn web_files() {
        let d = tempfile::tempdir().unwrap();
        let dirs = Dirs::new(d.path().join("data"), d.path().join("web"), d.path().join("st"));
        std::fs::create_dir_all(d.path().join("web/a")).unwrap();
        std::fs::write(d.path().join("web/a/x.html"), "x").unwrap();
        std::fs::create_dir_all(dirs.sponsors()).unwrap();
        std::fs::write(dirs.sponsors().join("s.png"), "x").unwrap();
        assert!(web_file(&dirs, "/a/x.html").is_some());
        assert!(web_file(&dirs, "/a/../../x").is_none());
        assert!(web_file(&dirs, "sponsors/s.png").is_some());
        // (the Python's quirk: each prefix on what's left)
        assert!(web_file(&dirs, "logos/sponsors/s.png").is_some());
        assert!(web_file(&dirs, "/a").is_none());
    }
}
