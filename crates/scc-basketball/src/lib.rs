//! Basketball, the first of the sports (only in the Rust app: its pages are
//! in overrides/basketball/web), on port 8804.
//!
//! * [`game`]: the game itself: clocks, score, fouls, timeouts, possession.
//! * [`config`]: data/basketball/config.json and the rule sets.
//! * [`app`]: the web server, the GFX Engine link, the saved game.
//!
//! The game is run through one door, `POST /api/action`: the operator page and
//! Bitfocus Companion use it now; a scoreboard console and OCR can later.

pub mod app;
pub mod config;
pub mod game;

use std::sync::Arc;

pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let data = config::data_dir();
    let path = data.join("config.json");
    let existed = path.exists();
    let store = config::open(&path);
    if !existed {
        store.save()?;
    }
    let app = app::App::new(store, data, config::web_dir());
    if let Err(e) = app.start_server() {
        app.stop();
        return Err(e.into());
    }
    Ok(Arc::new(app::Part { app }))
}
