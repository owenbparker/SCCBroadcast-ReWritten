//! Port of apps/rlhud: the Rocket League HUD, on port 8781 (and 8791 over
//! https, for players' browser cams).
//!
//! It reads the match from Rocket League's Stats API (TCP 49123, or its
//! WebSocket on 49124; turning the API on in the game's settings files), an
//! observer PC, or a demo match, and serves the overlay, control, observer
//! and spectated-cam pages (served unchanged from apps/rlhud/web), the
//! player cams' hub, the series and sides read from the game, the players'
//! stats as CSV files, and sends its fields and series to the SCC GFX Engine.
//!
//! | Python (apps/rlhud/rlhud/) | here |
//! |---|---|
//! | `app.py` `HudApp`, `open_folder`, `logos`, `save_upload`, `lan_ip` | [`app`] |
//! | `app.py` `make_handler`, `Server`, `TlsServer`, `start`, `look_file`, `check_gfx`, `find_gfx` | [`server`] |
//! | `__main__.py` `build_app` | [`start`] |
//! | `config.py`, `game.py`, `statsapi.py`, `series.py`, `cams.py`, `look.py`, `replaystinger.py`, `demo.py`, `discover.py`, `startpick.py`, `tls.py`, `overlay_window.py` | the module of the same name |
//! | `csvexport.py` | `scc_rlcsv` (fed by [`csvexport`]) |
//! | `enginelink.py`, `appearance.py`, `updater.py` | `scc_shared` |
//! | `log.py` | `scc_core::log::get("rlhud")` |
//! | `hudbuilder.embed`, `hudbuilder.hudedit` (Custom design) | `scc_hudbuilder` |
//! | `gui.py` (its own window) | the app's (crates/sccbe) |
#![recursion_limit = "512"]
#![allow(clippy::type_complexity, clippy::too_many_arguments, clippy::result_unit_err, clippy::should_implement_trait)]

pub mod app;
pub mod cams;
pub mod config;
pub mod csvexport;
pub mod demo;
pub mod discover;
pub mod game;
pub mod look;
pub mod overlay_window;
pub mod py;
pub mod replaystinger;
pub mod series;
pub mod server;
pub mod startpick;
pub mod statsapi;
pub mod tls;

use std::sync::Arc;

/// `build_app(args)` + `start(app)`: loads the settings (writing them the
/// first time), starts the web servers, the Stats API reader (when it's
/// on), Custom design and the GFX Engine link.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let dirs = config::Dirs::usual();
    let _ = std::fs::create_dir_all(&dirs.data);
    let path = dirs.config_path();
    let store = config::Config::open(&path);
    if !path.exists() {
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

/// What the app keeps of a running Rocket League HUD.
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
    fn perf(&self) -> serde_json::Value {
        scc_shared::perf::report(Some("rl"), false)
    }
}
