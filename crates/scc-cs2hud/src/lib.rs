//! The CS2 HUD (Rust app only, port 8802): reads Counter-Strike 2's Game
//! State Integration data and sets CS2 up for the observer.
//!
//! * [`gsi`]: the GSI data made into one clean game state.
//! * [`steam`] + [`vdf`]: finding Steam, CS2 and its display mode.
//! * [`cfgfiles`]: the GSI file and the observer cfg in CS2's cfg folder.
//! * [`console`]: CS2's console over `-netconport` (and the Join box).
//! * [`launch`]: starting CS2 ready for the HUD.
//! * [`record`]: recording GSI sessions and playing them back.
//! * [`app`]: the state, the GFX Engine link, the web server.

pub mod app;
pub mod cfgfiles;
pub mod config;
pub mod director;
pub mod faceit;
pub mod console;
pub mod gsi;
pub mod hlae;
pub mod launch;
pub mod radar;
pub mod record;
pub mod steam;
pub mod vtex;
pub mod vdf;
pub mod vpk;

use std::sync::Arc;

/// Loads the settings (writing them the first time, with a new GSI token),
/// starts the engine link and the web server.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let data = config::data_dir();
    let store = config::open(&data.join("config.json"));
    let app = app::Cs2App::new(store, data, config::web_dir());
    if let Err(e) = app.start_server() {
        app.stop();
        return Err(e.into());
    }
    Ok(Arc::new(app::Part { app }))
}
