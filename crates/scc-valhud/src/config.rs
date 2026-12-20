//! Port of apps/valhud/valhud/config.py: settings for the VALORANT HUD, saved
//! to config.json in data/valhud. Everything here can be changed from the
//! control panel while the app runs.

use scc_core::store::JsonStore;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

pub const FOLDER: &str = "valhud";

/// `DATA_DIR`: data/valhud.
pub fn data_dir() -> PathBuf {
    scc_core::paths::part_data(FOLDER)
}

/// `RESOURCE_DIR`: apps/valhud in the resources.
pub fn resource_dir() -> PathBuf {
    scc_core::paths::part_resources(FOLDER)
}

/// `WEB_DIR`: apps/valhud/web.
pub fn web_dir() -> PathBuf {
    scc_core::paths::part_web(FOLDER)
}

/// Where everything is: the data folder (settings, logos, sponsors, photos,
/// frames, recordings, certs) and the web folder (pages, pictures).
#[derive(Clone, Debug)]
pub struct Dirs {
    pub data: PathBuf,
    pub web: PathBuf,
}

impl Dirs {
    pub fn new(data: PathBuf, web: PathBuf) -> Dirs {
        Dirs { data, web }
    }
    /// The usual ones (data/valhud, apps/valhud/web).
    pub fn default_dirs() -> Dirs {
        Dirs { data: data_dir(), web: web_dir() }
    }
    /// `LOGO_DIR`: uploaded logos (served as assets/logos/...).
    pub fn logos(&self) -> PathBuf {
        self.data.join("logos")
    }
    /// `SPONSOR_DIR`: uploaded sponsor logos (served as sponsors/...).
    pub fn sponsors(&self) -> PathBuf {
        self.data.join("sponsors")
    }
    /// `PHOTO_DIR`: players' headshots from the GFX Engine's Teams tab (photos/...).
    pub fn photos(&self) -> PathBuf {
        self.data.join("photos")
    }
    pub fn config_path(&self) -> PathBuf {
        self.data.join("config.json")
    }
    /// `BUNDLED_LOGO_DIR`: logos shipped with the app.
    pub fn bundled_logos(&self) -> PathBuf {
        self.web.join("assets").join("logos")
    }
}

/// `DEFAULTS`.
pub fn defaults() -> Value {
    json!({
        // A different port from the League HUD (8777), so both can run at once.
        "http_host": "127.0.0.1",
        "http_port": 8778,
        // The same over https (0: http_port + 10, i.e. 8788), so VDO.Ninja cam
        // links play in the Observer Client's HUD window on another PC.
        "https_port": 0,
        // Let other PCs on your network read the overlay and data (changes can
        // still only be made on this PC).
        "allow_network": false,
        "output_dir": "output",
        // Read the match off the VALORANT spectator screen on this PC.
        "screen_reader": false,
        // Which window the reader reads (Control > Live data > Game window).
        "capture": {"title": "", "exe": "", "screen": 0},
        // How long live data (from /api/ingest) counts as current, in seconds.
        "live_timeout": 10,

        "left": {"name": "Team Left", "tricode": "SCC", "logo": "assets/logos/scc.png", "wins": 0, "color": "#2fc7a6"},
        "right": {"name": "Team Right", "tricode": "OPP", "logo": "assets/logo_right.png", "wins": 0, "color": "#e3475a"},
        "best_of": 3,
        // Players a team: 5, or 2 for skirmish streams.
        "team_size": 5,
        // 2v2 skirmish: each player's cam under their tab.
        "duo_cams": true,
        // The HUD's two side colours (the templates' teal and red).
        "defense_color": "#00ffcc",
        "attack_color": "#ff4e5d",
        // Which team attacks in the first half: "left" or "right".
        "attack_first": "left",
        // The maps of the series, in order; "winner" is "left", "right" or "".
        "maps": [{"name": "Ascent", "winner": ""}, {"name": "Bind", "winner": ""}, {"name": "Haven", "winner": ""}],
        "current_map": 0,
        "timeouts": {"left": 2, "right": 2},
        // A timeout card on screen: "", "left" or "right".
        "timeout_call": "",
        "tech_pause": false,
        // Tactical timeouts read off the screen.
        "auto_timeouts": true,
        // The Technical pause banner when the game's clock stops for 5 s.
        "auto_tech_pause": true,
        // Player names to show, per team, in slot order (overrides the feed).
        "player_names": {"left": ["", "", "", "", ""], "right": ["", "", "", "", ""]},
        // One player's in-game name a team, by team name (normalised).
        "team_igns": {},
        "auto_sides": true,
        // Names from Scan names, by team and agent: [{"team", "agent", "name"}].
        "scanned_names": [],
        // The HUD's look: "scc2027" or "default2026".
        "hud_design": "scc2027",
        // SCC 2027: the round win bug.
        "round_win": {"bug": "own", "intro": "", "outro": "", "test": 0},
        // SCC 2027: the text in the top right strip.
        "event_text": "",
        // SCC 2027: the GFX Engine's Global tournament logo.
        "tournament_logo": "",
        "show": {"timeouts": true, "scoreboard": false, "listen_in": "", "ace": true},
        "ace_pictures": {"left": "photo", "right": "photo"},
        // Player webcams (SCC Player Cam).
        "cams": {"enabled": true,
                 "name_font": "", "name_size": 18, "kda_font": "", "kda_size": 18,
                 "links": [],
                 "hidden": []},
        // The agent select overlay: "pro" or "champions".
        "agent_select": {"look": "pro"},
        // Map bans (see mapbans.rs).
        "map_bans": {"pool": null, "team_a": "left",
                     "bo1": {"steps": []}, "bo3": {"steps": []}},
        // Which screen the "HUD on the game" window covers (0 = main screen).
        "overlay_screen": 0,
        // Sponsor logos rotating in the top right of the HUD.
        "sponsors": [],
        "sponsor_colour": [],
        "sponsor_seconds": 4,
        // Observer client: the GFX PC whose HUD to show.
        "observer_url": "",
        // Observer client: the parts of the HUD this PC's window shows.
        "observer_show": {"cams": true, "sides": true, "board": true},
        // The SCC GFX Engine this HUD sends its game and series to.
        "gfx_engine": {"url": "", "name": "", "connected": false},
    })
}

/// `Config(path)`: the saved file merged over the defaults (every object
/// merged key by key, lists replaced).
pub fn open(path: &Path) -> JsonStore {
    JsonStore::open(path, defaults(), &[])
}

/// `Config.output_dir()`.
pub fn output_dir(cfg: &Value, data: &Path) -> PathBuf {
    let out = scc_core::util::s(scc_core::util::get(cfg, "output_dir"));
    let p = Path::new(&out);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        data.join(out)
    }
}

/// `os.path.normpath(os.path.join(base, sub))` and the "starts with base +
/// sep" check: None when it climbs out.
fn inside(base: &Path, sub: &str) -> Option<PathBuf> {
    if Path::new(sub).is_absolute() || sub.contains(':') {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for c in Path::new(sub).components() {
        match c {
            Component::Normal(x) => parts.push(x.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            _ => return None,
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

/// `web_file(rel)`: the path on disk for a URL path like
/// "assets/logos/x.png", or None. Uploaded logos live in the data folder's
/// logos/ (served as assets/logos/...), sponsors in sponsors/, headshots in
/// photos/; everything else comes from the web folder. Paths that try to
/// climb out are refused; folder names match whatever their case.
pub fn web_file(dirs: &Dirs, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    let mut candidates: Vec<(PathBuf, String)> = Vec::new();
    if let Some(r) = rel.strip_prefix("assets/logos/") {
        candidates.push((dirs.logos(), r.to_string()));
    }
    if let Some(r) = rel.strip_prefix("sponsors/") {
        candidates.push((dirs.sponsors(), r.to_string()));
    }
    if let Some(r) = rel.strip_prefix("photos/") {
        candidates.push((dirs.photos(), r.to_string()));
    }
    candidates.push((dirs.web.clone(), rel.to_string()));
    // The scoreboard shares the HUD's agent, weapon and shield images.
    if let Some(r) = rel.strip_prefix("scoreboard/Resources/") {
        candidates.push((dirs.web.clone(), format!("hud/Resources/{}", r)));
    }
    // So does the agent select template, for maps and weapons.
    let low = rel.to_lowercase();
    if low.starts_with("select/resources/maps/") || low.starts_with("select/resources/armas/") {
        let cut = "select/Resources/".len();
        candidates.push((dirs.web.clone(), format!("hud/Resources/{}", rel.get(cut..).unwrap_or(""))));
    }
    for (base, sub) in candidates {
        let Some(path) = inside(&base, &sub) else { continue };
        if path.is_file() {
            return Some(path);
        }
        // The HUD templates spell folders both "Resources" and "resources"
        // (fine on Windows); match case-insensitively everywhere.
        if let Some(found) = find_nocase(&base, &sub) {
            return Some(found);
        }
    }
    None
}

fn find_nocase(base: &Path, sub: &str) -> Option<PathBuf> {
    let mut path = base.to_path_buf();
    for part in sub.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        let low = part.to_lowercase();
        let mut found = None;
        for e in std::fs::read_dir(&path).ok()?.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.to_lowercase() == low {
                found = Some(n);
                break;
            }
        }
        path.push(found?);
    }
    if path.is_file() {
        Some(path)
    } else {
        None
    }
}
