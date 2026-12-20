//! Port of apps/eafchud: the EA FC HUD (EA SPORTS FC has no data to read:
//! the match's two teams from the GFX Engine's Global, the players' Player
//! Cams and their names, HALF TIME), on port 8789.
//!
//! * [`config`]: config.py (data/eafchud/config.json).
//! * [`cams`]: cams.py, on scc_shared's Player Cam hub.
//! * [`app`]: app.py (the state, the engine link, the web server).
//!
//! It's the reference port of a game HUD on `scc-shared`: browser control
//! first in the handler, Appearance, the engine link's routes and snapshot.

pub mod app;
pub mod cams;
pub mod config;

use std::sync::Arc;

/// `build_app(args)` + `start(app)`: loads the settings (writing them the
/// first time), starts the engine link and the web server.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let data = config::data_dir();
    let path = data.join("config.json");
    let existed = path.exists();
    let store = config::open(&path);
    if !existed {
        store.save()?;
    }
    let app = app::EafcApp::new(store, data, config::web_dir());
    if let Err(e) = app.start_server() {
        app.stop();
        return Err(e.into());
    }
    Ok(Arc::new(app::Part { app }))
}
