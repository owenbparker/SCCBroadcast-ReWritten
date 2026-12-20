//! Port of apps/lolhud: the League of Legends HUD, on port 8777 (and 8779
//! over https, for players' browser cams).
//!
//! It reads the game from Riot's Live Client Data API (or a demo game), the
//! gold and objective counters off the screen (Windows OCR), champ select
//! from the League client, and serves the overlay, draft and control pages
//! (served unchanged from apps/lolhud/web), vMix data (/hud.csv, /hud.xml,
//! /hud.json and files), the player cams' hub, and sends its fields and
//! series to the SCC GFX Engine.
//!
//! | Python (apps/lolhud/lolhud/) | here |
//! |---|---|
//! | `app.py` `HudApp` | [`app`] |
//! | `app.py` `make_handler`, `Server`, `TlsServer`, `start`, `check_gfx`, `find_gfx`, `parse_range` | [`server`] |
//! | `__main__.py` `build_app` | [`start`] |
//! | `config.py`, `state.py`, `gold.py`, `cooldowns.py`, `sidebar.py`, `ocr.py`, `dragons.py`, `source.py`, `outputs.py`, `cams.py`, `draft.py`, `fearless.py`, `postgame.py`, `matchtime.py`, `profiles.py`, `psd_import.py`, `companion.py`, `discover.py`, `startpick.py`, `tls.py`, `overlay_window.py` | the module of the same name |
//! | `enginelink.py`, `appearance.py`, `updater.py` | `scc_shared` |
//! | `log.py` | `scc_core::log::get("lolhud")` |
//! | `hudbuilder.embed`, `hudbuilder.hudedit` (Custom design) | `scc_hudbuilder` |
//! | `gui.py` (its own window) | the app's (crates/sccbe) |
//! | Pillow / difflib pieces | [`pil`], [`difflib`]; Python number semantics in [`py`]; urllib in [`net`] |
#![recursion_limit = "512"]
// (pixel loops index several buffers at once; Python-shaped helpers keep their names; `min(60).max(1)` keeps NaN as the Python does)
#![allow(clippy::type_complexity, clippy::too_many_arguments, clippy::needless_range_loop, clippy::result_unit_err, clippy::should_implement_trait, clippy::manual_clamp)]

pub mod app;
pub mod cams;
pub mod companion;
pub mod config;
pub mod cooldowns;
pub mod difflib;
pub mod discover;
pub mod draft;
pub mod dragons;
pub mod fearless;
pub mod gold;
pub mod matchtime;
pub mod net;
pub mod ocr;
pub mod outputs;
pub mod overlay_window;
pub mod pil;
pub mod postgame;
pub mod profiles;
pub mod psd_import;
pub mod py;
pub mod server;
pub mod sidebar;
pub mod source;
pub mod startpick;
pub mod state;
pub mod tls;

use std::sync::Arc;

/// `build_app(args)` + `start(app)`: loads the settings (writing them the
/// first time), starts the web servers, the poller, the screen reader, the
/// draft reader (when it's on), Custom design and the GFX Engine link.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let dirs = config::Dirs::default_dirs();
    let _ = std::fs::create_dir_all(&dirs.data);
    let path = dirs.config_path();
    let store = config::Config::open(&path, &dirs.data).map_err(|e| anyhow::anyhow!(e.0))?;
    if !path.exists() {
        store.save()?;
    }
    let app = app::HudApp::new(store, dirs, None, "live");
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

/// What the app keeps of a running League HUD.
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
        scc_shared::perf::report(Some("lol"), false)
    }
}

#[cfg(test)]
mod tests {
    // (test_hud.py UpdaterTests.test_version_ordering: the League HUD's
    // updater is scc_shared's.) test_available_needs_the_zip has no Rust
    // counterpart: the Rust app updates as a whole (the shell's updater),
    // there is no LeagueHUD-windows.zip asset.
    #[test]
    fn version_ordering() {
        use scc_shared::updater::{is_newer, parse_version};
        assert_eq!(parse_version("v1.0.12"), vec![1, 0, 12]);
        assert!(is_newer("v1.0.12", "v1.0.9")); // numeric, not alphabetical
        assert!(!is_newer("v1.0.9", "v1.0.12"));
        assert!(!is_newer("v1.0.9", "v1.0.9"));
        assert!(is_newer("v1.0.1", "dev")); // dev builds are offered releases
    }
}
