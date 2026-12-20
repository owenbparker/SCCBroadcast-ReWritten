//! Port of apps/r6hud: the Rainbow Six Siege HUD, on port 8786 (and 8796
//! over https).
//!
//! The game's picture is read over and over (the scanner) and Siege's
//! spectator HUD read off it (each team's rounds, the round timer, who's
//! spectated: Windows' text recognition); the scoreboard (Tab, or the end of
//! the match) is read for the post-game stats, which can also come from the
//! game's match replays (r6-dissect) or be typed in. The HUD serves the
//! overlay (the top bar from owen's Figma design: the series text typed by
//! hand, each map's "picked by", Siege's side colours, the sponsors, the
//! webcam), the map bans graphic (the VALORANT best of 3 look), the series
//! summary and the control panel (pages served unchanged from
//! apps/r6hud/web), and sends its fields, series and stats to the SCC GFX
//! Engine.
//!
//! | Python (apps/r6hud/r6hud/) | here |
//! |---|---|
//! | `app.py` `HudApp`, `op_icon`, `primary_colour`, `secondary_colour` | [`app`] |
//! | `app.py` `make_handler`, `Server`, `TlsServer`, `start`, `web_file`, `check_gfx`, `is_gfx`, `find_gfx` | [`server`] |
//! | `__main__.py` `build_app` | [`start`] |
//! | `config.py`, `reader.py`, `scanner.py`, `capture.py`, `mapbans.py`, `stats.py`, `scoreboard.py`, `tls.py`, `overlay_window.py` | the module of the same name |
//! | `names.py`, `detect.py`, `cams.py`, `fonts.py`, `discover.py`, `startpick.py` (the CoD HUD's, line for line) | the module of the same name, re-exporting `scc_codhud`'s |
//! | `enginelink.py`, `appearance.py`, `updater.py` | `scc_shared` |
//! | `log.py` | `scc_core::log::get("r6hud")` |
//! | `hudbuilder.embed`, `hudbuilder.hudedit` (Custom design) | `scc_hudbuilder` |
//! | `gui.py`, `theme.py`, `version.py` (its own window, its build number) | the app's (crates/sccbe) |
//!
//! Pillow / numpy arithmetic is `scc_valreader::pil`; text recognition is
//! `scc_valreader::ocr` (the spectator HUD) and `scc_shared::ocrtable` (the
//! scoreboard), both Windows.Media.Ocr through crates/scc-ocr; the screen
//! grab is `scc-capture`.

#![recursion_limit = "512"]
#![allow(clippy::type_complexity, clippy::too_many_arguments, clippy::needless_range_loop)]

pub mod app;
pub mod cams;
pub mod capture;
pub mod config;
pub mod detect;
pub mod discover;
pub mod fonts;
pub mod mapbans;
pub mod names;
pub mod overlay_window;
pub mod reader;
pub mod scanner;
pub mod scoreboard;
pub mod server;
pub mod startpick;
pub mod stats;
pub mod tls;

pub use scc_codhud::{net, py};

use serde_json::Value;
use std::sync::Arc;

/// Python's `str(x)` of a JSON value: a list or dict as Python writes it
/// (`['Ash', 'Thermite']`), not as JSON.
pub fn py_str(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => py_repr(v),
        other => scc_core::pyjson::py_str(other),
    }
}

/// Python's `repr(x)` of a JSON value.
pub fn py_repr(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::String(s) => py::repr_str(s),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!("{{{}}}", o.iter().map(|(k, x)| format!("{}: {}", py::repr_str(k), py_repr(x))).collect::<Vec<_>>().join(", ")),
        other => scc_core::pyjson::py_str(other),
    }
}

/// Python's `round(x, 1)`.
pub fn py_round1(x: f64) -> f64 {
    scc_codhud::py_round1(x)
}

/// Python iterates a list's items, a str's characters, a dict's keys
/// (anything else: nothing).
pub fn py_iter(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
        Value::Object(o) => o.keys().map(|k| Value::String(k.clone())).collect(),
        _ => vec![],
    }
}

/// `build_app(args)` + `start(app)`: loads the settings (writing them the
/// first time), starts the web servers, the scanner, the stats watchers, the
/// GFX Engine link, Custom design, and the HUD window when the desktop app
/// has one.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let dirs = config::Dirs::default_dirs();
    let path = dirs.config_path();
    let existed = path.exists();
    let store = config::Config::open(&path);
    if !existed {
        store.save()?;
    }
    let app = app::HudApp::new(store, dirs, false);
    if let Err(e) = server::start(&app) {
        app.stop();
        return Err(e.into());
    }
    // The HUD over the game (the desktop app's window loop, when there is one).
    if scc_core::window::host().is_some() {
        let ow = overlay_window::OverlayWindow::new(app.config.clone(), app.port(), app.log.clone());
        *app.overlay_window.lock() = Some(ow);
    }
    Ok(Arc::new(Part { app }))
}

/// What the app keeps of a running R6 HUD.
pub struct Part {
    pub app: Arc<app::HudApp>,
}

impl scc_core::part::PartApp for Part {
    fn port(&self) -> u16 {
        self.app.port()
    }
    fn version(&self) -> String {
        self.app.updater.current.clone()
    }
    fn busy(&self) -> Option<String> {
        self.app.updater.busy()
    }
    fn stop(&self) {
        if let Some(ow) = self.app.overlay_window.lock().clone() {
            ow.close();
        }
        self.app.stop();
    }
    fn perf(&self) -> Value {
        scc_shared::perf::report(Some("r6"), false)
    }
}
