//! Settings for the CS2 HUD, saved to config.json in data/cs2hud.

use scc_core::store::JsonStore;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "cs2hud";
pub const PORT: u16 = 8802;

/// `DATA_DIR`: data/cs2hud.
pub fn data_dir() -> PathBuf {
    scc_core::paths::part_data(FOLDER)
}

/// The CS2 HUD's pages. This part is only in the Rust app, so its pages are
/// in this repository (`overrides/cs2hud/web`, copied to
/// `_internal/apps/cs2hud/web` by tools/collect_resources.py); running from
/// cargo they're read from the repository.
/// The bundled HLAE (next to the pages: _internal/apps/cs2hud/hlae).
pub fn bundled_hlae() -> PathBuf {
    web_dir().join("..").join("hlae")
}

pub fn web_dir() -> PathBuf {
    let installed = scc_core::paths::part_web(FOLDER);
    if installed.is_dir() {
        return installed;
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("overrides").join(FOLDER).join("web")
}

pub fn defaults() -> Value {
    json!({
        // Not another part's port: League 8777, VALORANT 8778, CoD 8780, Rocket
        // League 8781, the GFX Engine 8782/8783, Smash 8784, Overwatch 8785,
        // Rainbow Six 8786, EA FC 8789, HUD Builder 8800.
        "http_host": "127.0.0.1",
        "http_port": PORT,
        // Other PCs (the GFX PC's OBS, browser control) can reach the HUD.
        "allow_network": false,
        // The token CS2 sends with its game data (made on first start; in the GSI file).
        "gsi_token": "",
        // HLAE mode: CS2 started through HLAE (bundled, or `path` = the user's
        // HLAE folder) for the game's own kill events and a smooth radar.
        "hlae": {"on": false, "path": ""},
        // The series (map wins; from the GFX Engine's Global, +1 by itself when a
        // map ends) and the maps played in it.
        "series": {"left": 0, "right": 0, "best_of": 3, "auto": true},
        "maps_played": [],
        // Observer suggestions; auto: put the camera on the best one by itself
        // (at most every `hold` seconds, only when clearly better).
        "director": {"auto": false, "hold": 6},
        // FACEIT Data API key (Server side) and the last match linked.
        "faceit": {"api_key": "", "match": "", "teams": []},
        // Map veto (sent to the GFX Engine's map bans like the VALORANT HUD's):
        // side "attack" = starts T, "defence" = starts CT.
        "veto": {
            "pool": ["Ancient", "Anubis", "Dust2", "Inferno", "Mirage", "Nuke", "Train"],
            "team_a": "left",
            "form": "bo3",
            "bo1": [{"action": "ban", "team": "a"}, {"action": "ban", "team": "b"}, {"action": "ban", "team": "a"}, {"action": "ban", "team": "b"},
                    {"action": "ban", "team": "a"}, {"action": "ban", "team": "b"}, {"action": "decider", "team": ""}],
            "bo3": [{"action": "ban", "team": "a"}, {"action": "ban", "team": "b"}, {"action": "pick", "team": "a"}, {"action": "pick", "team": "b"},
                    {"action": "ban", "team": "a"}, {"action": "ban", "team": "b"}, {"action": "decider", "team": ""}],
        },
        "cs2": {
            // CS2's folder when it isn't found by itself ("" = find it through Steam).
            "path": "",
            // The console port CS2 is started with (-netconport).
            "netcon_port": 2121,
            // The observer's own launch options (added after the app's).
            "launch_options": "-novid",
            // Run the observer cfg again on every map load (through the console).
            "auto_exec": true,
        },
        // The Join box's last server / link (passwords are never saved).
        "join": {"last": ""},
        // The start screen: the role picked last, and whether to open it straight away.
        "start": {"last": "", "auto": false},
        // The match's two teams, as the GFX Engine's Global has them.
        "left": {"name": "", "short": "", "color": "", "logo": ""},
        "right": {"name": "", "short": "", "color": "", "logo": ""},
        // Which CS2 team is Global's left team: "lineups" are the players
        // (Steam IDs) on each Global side, taken when the map goes live and
        // followed through halftime; "swap" flips it.
        "sides": {"left": [], "right": [], "swap": false},
        // The overlay's parts, on or off (every overlay, this PC's window too).
        "show": {"top": true, "sides": true, "spec": true, "feed": true, "radar": true, "econ": true, "win": true, "cams": true},
        // Player cams: {player name: cam name} picked by hand (else matched by name).
        "cams": {"assign": {}},
        // The HUD over the game on this PC (Observer): open, which screen.
        "overlay_window": {"open": false, "screen": 0},
        // The SCC GFX Engine this HUD sends to (scc_shared::enginelink).
        "gfx_engine": {"url": "", "name": "", "connected": false},
    })
}

/// The saved file merged over the defaults; a broken file is set aside as
/// `<file>.broken`, never thrown away.
pub fn open(path: &Path) -> JsonStore {
    if path.exists() && scc_core::safefile::load_json(path).filter(Value::is_object).is_none() {
        let mut aside = path.as_os_str().to_owned();
        aside.push(".broken");
        let _ = std::fs::rename(path, PathBuf::from(aside));
    }
    JsonStore::open(path, defaults(), &[])
}

/// A new GSI token: 24 hex characters.
pub fn new_token() -> String {
    use rand::Rng;
    let mut r = rand::rng();
    (0..12).map(|_| format!("{:02x}", r.random::<u8>())).collect()
}
