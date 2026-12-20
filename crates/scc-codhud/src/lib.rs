//! Port of apps/codhud: the Call of Duty HUD, on port 8780 (and 8790 over
//! https).
//!
//! The game's picture is read over and over (the scanner): is the CoD caster
//! HUD up, who's spectated, the players' names (Windows' text recognition),
//! the end-of-game scoreboard (the post-game stats, voted over several
//! looks) and the score over time (Hardpoint / Hijack game flow). The HUD
//! serves the overlay, the map picks & bans graphics and the control panel
//! (pages served unchanged from apps/codhud/web), the player cams' hub, and
//! sends its fields, series, post-game stats and game flow to the SCC GFX
//! Engine.
//!
//! | Python (apps/codhud/codhud/) | here |
//! |---|---|
//! | `app.py` `HudApp`, `primary_colour`, `ign_key` | [`app`] |
//! | `app.py` `make_handler`, `Server`, `TlsServer`, `start`, `web_file`, `check_gfx`, `is_gfx`, `find_gfx` | [`server`] |
//! | `__main__.py` `build_app` | [`start`] |
//! | `config.py`, `detect.py`, `capture.py`, `names.py`, `glyphs.py`, `postgame.py`, `gameflow.py`, `scanner.py`, `demo.py`, `mapbans.py`, `cams.py`, `fonts.py`, `startpick.py`, `tls.py`, `discover.py`, `overlay_window.py` | the module of the same name |
//! | `enginelink.py`, `appearance.py`, `updater.py` | `scc_shared` |
//! | `log.py` | `scc_core::log::get("codhud")` |
//! | `hudbuilder.embed`, `hudbuilder.hudedit` (Custom design) | `scc_hudbuilder` |
//! | `gui.py`, `theme.py` (its own window) | the app's (crates/sccbe) |
//!
//! Pillow / numpy arithmetic (resizing, grey levels, float32 sums) is
//! `scc_valreader::pil` / `np`; text recognition is `scc_valreader::ocr`
//! (Windows.Media.Ocr through crates/scc-ocr); the screen grab is
//! `scc-capture`.

#![recursion_limit = "512"]
#![allow(clippy::type_complexity, clippy::too_many_arguments, clippy::needless_range_loop)]

pub mod app;
pub mod cams;
pub mod capture;
pub mod config;
pub mod demo;
pub mod detect;
pub mod discover;
pub mod fonts;
pub mod gameflow;
pub mod glyphs;
pub mod mapbans;
pub mod names;
pub mod net;
pub mod overlay_window;
pub mod postgame;
pub mod py;
pub mod scanner;
pub mod server;
pub mod startpick;
pub mod tls;

use serde_json::Value;
use std::sync::Arc;

/// Python's `round(x, 1)`.
pub fn py_round1(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{:.1}", x).parse().unwrap_or(x)
}

/// `f"{x}"` of an int or None.
pub fn py_opt(x: Option<i64>) -> String {
    x.map_or("None".to_string(), |n| n.to_string())
}

/// An int or None as JSON.
pub fn opt_json(x: Option<i64>) -> Value {
    x.map_or(Value::Null, Value::from)
}

/// `build_app(args)` + `start(app)`: loads the settings (writing them the
/// first time), starts the web servers, the scanner, the GFX Engine link,
/// Custom design, and the HUD window when the desktop app has one.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let dirs = config::Dirs::default_dirs();
    let _ = std::fs::create_dir_all(&dirs.data);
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

/// What the app keeps of a running CoD HUD.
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
        scc_shared::perf::report(Some("cod"), false)
    }
}
