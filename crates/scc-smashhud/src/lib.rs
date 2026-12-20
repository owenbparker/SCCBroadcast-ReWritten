//! Port of apps/smashhud: the Super Smash Bros. Ultimate crews HUD, on port 8784.
//!
//! Each crew's pool of stocks (read off the game's picture, or set by hand),
//! the crews scoreboard (pages served unchanged from apps/smashhud/web),
//! Custom design, and the link to the SCC GFX Engine.
//!
//! | Python (apps/smashhud/smashhud/) | here |
//! |---|---|
//! | `app.py` `HudApp`, `save_upload`, `lan_ip` | [`app`] |
//! | `app.py` `make_handler`, `Server`, `start`, `_box` | [`server`] |
//! | `__main__.py` `build_app` | [`start`] |
//! | `config.py`, `capture.py`, `stocks.py`, `crews.py`, `reader.py` | the module of the same name |
//! | `enginelink.py`, `appearance.py`, `updater.py` | `scc_shared` |
//! | `log.py` | `scc_core::log::get("smashhud")` |
//! | `hudbuilder.embed`, `hudbuilder.hudedit` (Custom design) | `scc_hudbuilder` |
//! | `gui.py` (its own window) | the app's (crates/sccbe) |

#![allow(clippy::type_complexity, clippy::too_many_arguments, clippy::needless_range_loop)]

pub mod app;
pub mod capture;
pub mod config;
pub mod crews;
pub mod py;
pub mod reader;
pub mod server;
pub mod stocks;

use serde_json::Value;
use std::sync::Arc;

/// `build_app(args)` + `start(app)`: loads the settings (writing them the
/// first time), starts the web server, the reader (when it's on), the GFX
/// Engine link and Custom design.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let dirs = config::Dirs::default_dirs();
    let _ = std::fs::create_dir_all(&dirs.data);
    let path = dirs.config_path();
    let existed = path.exists();
    let store = config::open(&path);
    if !existed {
        store.save()?;
    }
    let app = app::HudApp::new(store, dirs, false);
    if let Err(e) = server::start(&app) {
        app.stop();
        return Err(e.into());
    }
    Ok(Arc::new(Part { app }))
}

/// What the app keeps of a running Smash HUD.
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
        self.app.stop();
    }
    fn perf(&self) -> Value {
        scc_shared::perf::report(Some("smash"), false)
    }
}
