//! Port of apps/owhud: the Overwatch HUD, on port 8785.
//!
//! The teams, the series and the map bans (OWCS or NACE rules), the overlay
//! (designs SCC 1-3) and the map bans graphic (pages served unchanged from
//! apps/owhud/web), the post-game stats (typed in, read off a screenshot,
//! off the game's Tab scoreboard on screen, or out of the Workshop log), the
//! Observer Client (the GFX PC's HUD over the game on this PC), Custom
//! design, and the link to the SCC GFX Engine.
//!
//! | Python (apps/owhud/owhud/) | here |
//! |---|---|
//! | `app.py` `HudApp`, `save_upload`, `lan_ip` | [`app`] |
//! | `app.py` `make_handler`, `Server`, `start`, `check_gfx`, `is_gfx`, `find_gfx` | [`server`] |
//! | `__main__.py` `build_app` | [`start`] |
//! | `config.py`, `maps.py`, `heroes.py`, `scoreboard.py`, `workshop.py`, `startpick.py`, `discover.py`, `overlay_window.py` | the module of the same name |
//! | `enginelink.py`, `appearance.py`, `updater.py` | `scc_shared` |
//! | `log.py` | `scc_core::log::get("owhud")` |
//! | `hudbuilder.embed`, `hudbuilder.hudedit` (Custom design) | `scc_hudbuilder` |
//! | `gui.py` (its own window) | the app's (crates/sccbe) |

#![allow(clippy::type_complexity, clippy::too_many_arguments)]

pub mod app;
pub mod config;
pub mod discover;
pub mod heroes;
pub mod maps;
pub mod net;
pub mod overlay_window;
pub mod py;
pub mod scoreboard;
pub mod server;
pub mod startpick;
pub mod workshop;

use serde_json::Value;
use std::sync::Arc;

/// `build_app(args)` + `start(app)`: loads the settings (writing them the
/// first time), starts the web server, the readers, the GFX Engine link,
/// Custom design, and the HUD window when the desktop app has one.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let dirs = config::Dirs::default_dirs();
    let _ = std::fs::create_dir_all(&dirs.data);
    let path = dirs.config_path();
    let existed = path.exists();
    let store = config::open(&path);
    if !existed {
        store.save()?;
    }
    let app = app::HudApp::new(store, dirs);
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

/// What the app keeps of a running Overwatch HUD.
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
        scc_shared::perf::report(Some("ow"), false)
    }
}
