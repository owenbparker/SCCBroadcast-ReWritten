//! Port of apps/smashhud/smashhud/config.py: settings for the Smash HUD,
//! saved to config.json in data/smashhud. Everything here can be changed
//! from the control panel while the app runs.

use scc_core::store::JsonStore;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "smashhud";

/// Where everything is: the data folder (config.json, sponsors, logos) and
/// the web folder (pages, pictures).
#[derive(Clone, Debug)]
pub struct Dirs {
    pub data: PathBuf,
    pub web: PathBuf,
}

impl Dirs {
    pub fn new(data: PathBuf, web: PathBuf) -> Dirs {
        Dirs { data, web }
    }
    /// The usual ones (data/smashhud, apps/smashhud/web).
    pub fn default_dirs() -> Dirs {
        Dirs { data: scc_core::paths::part_data(FOLDER), web: scc_core::paths::part_web(FOLDER) }
    }
    /// `CONFIG_PATH`.
    pub fn config_path(&self) -> PathBuf {
        self.data.join("config.json")
    }
    /// `SPONSOR_DIR`: uploaded sponsor logos (served as sponsors/...).
    pub fn sponsors(&self) -> PathBuf {
        self.data.join("sponsors")
    }
    /// `LOGO_DIR`: uploaded tournament logos (served as logos/...).
    pub fn logos(&self) -> PathBuf {
        self.data.join("logos")
    }
}

/// `DEFAULTS`.
pub fn defaults() -> Value {
    json!({
        // Not the League (8777, 8779), VALORANT (8778), CoD (8780), Rocket League
        // (8781) HUD's or the GFX Engine's (8782, 8783) ports.
        "http_host": "127.0.0.1",
        "http_port": 8784,
        "allow_network": false,
        // The crews: their name, and their players in the order they play (the
        // one on stage is shown on the scoreboard; none listed shows the crew's name).
        "left": {"name": "PLAYER 1", "short": "", "color": "#7200ff", "wins": 0, "players": [], "on_stage": 0},
        "right": {"name": "PLAYER 2", "short": "", "color": "#7200ff", "wins": 0, "players": [], "on_stage": 0},
        // Each crew's pool of stocks: how many it starts with and has left, and
        // how many stocks a game is played with.
        "crews": {"stocks": 12, "left": 12, "right": 12, "per_game": 3},
        "best_of": 3,
        "match": "Grand Finals",
        // The logo in the middle of the scoreboard ("logos/x.png"); none shows the Smash Class logo.
        "tournament_logo": "",
        // The GFX Engine's wide tournament logo, and which one the scoreboard shows.
        "tournament_logo_wide": "",
        "tournament_logo_kinds": {"scoreboard": "square"},
        // Its size (percent of the design's logo box) and how far it's moved up or down (pixels).
        "logo_size": 100,
        "logo_y": 0,
        // Sponsor logos in the box at the bottom, in turn, each for this many seconds.
        "sponsors": [],
        "sponsor_seconds": 8,
        "show": {"sponsors": true},
        // Reading the game: where the picture comes from, and the box around
        // each crew's stock icons ([x0, y0, x1, y1] as fractions of the picture).
        "reader": {"on": false, "source": {"kind": "device", "index": 0, "window": "", "screen": 0},
                   "boxes": {"left": null, "right": null}},
        // The SCC GFX Engine this HUD sends its game and series to.
        "gfx_engine": {"url": "", "name": "", "connected": false},
    })
}

/// `Config(path)`: the saved file merged over the defaults.
pub fn open(path: &Path) -> JsonStore {
    JsonStore::open(path, defaults(), &[])
}

/// `web_file(rel)`: path on disk for a URL path: uploaded sponsors
/// (sponsors/...) and tournament logos (logos/...), else the web folder.
/// Paths that climb out are refused.
pub fn web_file(dirs: &Dirs, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    // (each prefix in turn, as Python's loop: "sponsors/logos/x" is a logo)
    let (mut base, mut rel) = (dirs.web.clone(), rel);
    if let Some(r) = rel.strip_prefix("sponsors/") {
        (base, rel) = (dirs.sponsors(), r);
    }
    if let Some(r) = rel.strip_prefix("logos/") {
        (base, rel) = (dirs.logos(), r);
    }
    scc_core::paths::safe_join(&base, rel)
}
