//! Port of apps/owhud/owhud/config.py: settings for the Overwatch HUD, saved
//! to config.json in data/owhud. Everything here can be changed from the
//! control panel while the app runs.

use scc_core::store::JsonStore;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "owhud";

/// `STYLES`: the overlay's designs.
pub const STYLES: [(i64, &str); 3] = [(1, "SCC 1"), (2, "SCC 2"), (3, "SCC 3")];
/// `STAT_KEYS`.
pub const STAT_KEYS: [&str; 5] = ["kills", "assists", "deaths", "damage", "healing"];

/// `PLAYER`: a player's post-game stats, empty.
pub fn player() -> Value {
    json!({"name": "", "hero": "", "kills": 0, "assists": 0, "deaths": 0, "damage": 0, "healing": 0})
}

/// Where everything is: the data folder (config.json, logos, maps, heroes)
/// and the web folder (pages, pictures).
#[derive(Clone, Debug)]
pub struct Dirs {
    pub data: PathBuf,
    pub web: PathBuf,
}

impl Dirs {
    pub fn new(data: PathBuf, web: PathBuf) -> Dirs {
        Dirs { data, web }
    }
    /// The usual ones (data/owhud, apps/owhud/web).
    pub fn default_dirs() -> Dirs {
        Dirs { data: scc_core::paths::part_data(FOLDER), web: scc_core::paths::part_web(FOLDER) }
    }
    /// `CONFIG_PATH`.
    pub fn config_path(&self) -> PathBuf {
        self.data.join("config.json")
    }
    /// `LOGO_DIR`: uploaded team and tournament logos (served as logos/...).
    pub fn logos(&self) -> PathBuf {
        self.data.join("logos")
    }
    /// `maps.ART_DIR`: the graphic's own map pictures (with the name on them).
    pub fn art(&self) -> PathBuf {
        self.web.join("maps")
    }
    /// `maps.UPLOAD_DIR`: pictures added in the control panel (served as /map-art/...).
    pub fn uploads(&self) -> PathBuf {
        self.data.join("maps")
    }
    /// `heroes.PICTURE_DIR`.
    pub fn heroes(&self) -> PathBuf {
        self.data.join("heroes")
    }
}

/// `DEFAULTS`.
pub fn defaults() -> Value {
    let stats: Vec<Value> = (0..5).map(|_| player()).collect();
    json!({
        // Not the League (8777, 8779), VALORANT (8778), CoD (8780), Rocket League
        // (8781), Smash (8784) HUD's or the GFX Engine's (8782, 8783) ports.
        "http_host": "127.0.0.1",
        "http_port": 8785,
        "allow_network": false,
        // Which screen "Show HUD on game" covers (0 = the main one).
        "overlay_screen": 0,
        // Observer Client: the GFX PC's HUD address, shown over the game on this PC.
        "observer_url": "",
        // The teams: name, short name, logo ("logos/x.png"), colour and season record.
        "left": {"name": "TEAM 1", "short": "", "logo": "", "color": "#ba0aba", "record": "0-0"},
        "right": {"name": "TEAM 2", "short": "", "logo": "", "color": "#ba0aba", "record": "0-0"},
        // The series: first to 2, 3 or 4 maps.
        "first_to": 3,
        // The overlay (/overlay): which design (STYLES), and what it shows.
        "overlay": {"style": 1, "logos": true, "records": true, "slashes": true, "accent": "#ff7c01", "y": 0},
        "tournament_logo": "",
        "tournament_logo_wide": "",
        "tournament_logo_kinds": {"overlay": "square", "mapbans": "square"},
        // The line under it on the map bans (e.g. "NACE VARSITY - WEEK 1").
        "info": "",
        // Map bans (see maps.rs).
        "map_bans": {"rules": "owcs", "team_a": "left", "pool": null, "steps": [], "results": [], "bg": true},
        // Post-game stats: each team's 5 players.
        "stats": {"left": stats.clone(), "right": stats},
        // Where the lobby host's Workshop logs are (none: Documents\Overwatch\Workshop).
        "workshop_dir": "",
        // Read each map's stats from the newest log as soon as the map ends.
        "workshop_auto": true,
        // Read the stats off the game's scoreboard whenever it's on screen (Tab).
        "screen_read": {"on": true, "window_title": "Overwatch", "screen": 0},
        // The SCC GFX Engine this HUD sends its series to.
        "gfx_engine": {"url": "", "name": "", "connected": false},
    })
}

/// `Config(path)`: the saved file merged over the defaults.
pub fn open(path: &Path) -> JsonStore {
    JsonStore::open(path, defaults(), &[])
}

/// `web_file(rel)`: path on disk for a URL path: uploaded logos (logos/...),
/// else the web folder. Paths that climb out are refused.
pub fn web_file(dirs: &Dirs, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    match rel.strip_prefix("logos/") {
        Some(r) => scc_core::paths::safe_join(&dirs.logos(), r),
        None => scc_core::paths::safe_join(&dirs.web, rel),
    }
}
