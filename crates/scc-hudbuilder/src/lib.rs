//! Port of apps/hudbuilder: HUD Builder (key "builder", port 8800): HUDs made
//! in the browser (each a 1920x1080 page for OBS / vMix, run from its control
//! panel), the Game HUDs editor, and the "Custom design" page every SCC game
//! HUD embeds.
//!
//! Modules, one per Python module:
//!
//! * [`config`]: config.py (data/hudbuilder/config.json).
//! * [`store`]: store.py (the HUDs, one folder each in huds/).
//! * [`templates`]: templates.py (blank / scorebug starting points).
//! * [`pack`]: pack.py (.scchud share files).
//! * [`fontnames`]: fontnames.py (names inside a font file).
//! * [`gamedata`]: gamedata.py (each game's fields, for the editor's data picker).
//! * [`enginefeed`]: enginefeed.py (game data from the GFX Engine's /api/stream).
//! * [`designimport`]: designimport.py (.sccgfx / GFX Engine HTML zip / .psd / .fig into a HUD).
//! * [`figimport`]: figimport.py (Figma as HUD layers; the kiwi decoder
//!   (kiwi.py) is `scc_gfximport::figkiwi`, shared with the GFX Engine).
//! * [`hudedit`]: hudedit.py (edit a game HUD in place; served by every game HUD).
//! * [`embed`]: embed.py (HUD Builder inside a game HUD: "Custom design").
//! * [`app`]: app.py (the state and the web server).
//! * appearance.py is `scc_shared::appearance`, updater.py is
//!   `scc_shared::updater`, log.py is `scc_core::log` ([`log`]).
//! * gui.py (the standalone desktop window) is the app's own window host in
//!   the Rust app; `__main__.py`'s `build_app` is [`start`].
//!
//! # Library API for the game HUD ports
//!
//! Every SCC game HUD (League, VALORANT, CoD, Rocket League, Smash,
//! Overwatch, Rainbow Six, ...) uses two things from here:
//!
//! 1. **Game HUDs editor** (`hudedit`): first thing in the game HUD's HTTP
//!    handler (after browser control), so /hudedit.js, /hudedit/* and
//!    /overlay are answered exactly as the Python `hudedit.handle` did:
//!
//!    ```ignore
//!    if let Some(r) = scc_hudbuilder::hudedit::handle(&req, &data_dir) { return r; }
//!    ```
//!
//! 2. **Custom design** (`embed`): a HUD Builder of the game HUD's own, on
//!    its own port ([`embed::port_of`]), reading the game HUD's data (no
//!    GFX Engine needed):
//!
//!    ```ignore
//!    let builder = scc_hudbuilder::embed::start(scc_hudbuilder::embed::Options {
//!        game: "lol".into(),
//!        title: "League HUD".into(),
//!        snapshot: Arc::new(move || Ok(app.engine_snapshot())),
//!        data_dir: data_dir.clone(),
//!        port: None,
//!        host_url: scc_hudbuilder::embed::HostUrl::Fixed(format!("http://127.0.0.1:{port}")),
//!    });
//!    // /api/custom-design (or whatever the Python HUD answered) -> embed::url(builder.as_deref())
//!    // on stop: if let Some(b) = &builder { b.stop() }
//!    ```
//!
//! See [`embed`] and [`hudedit`] for the details.

pub mod app;
pub mod config;
pub mod designimport;
pub mod embed;
pub mod enginefeed;
pub mod figimport;
pub mod fontnames;
pub mod gamedata;
pub mod hudedit;
pub mod pack;
pub mod store;
pub mod templates;

use std::sync::Arc;

pub use app::HudBuilderApp;

/// HUD Builder's log (log.py): `scc_core::log::get("hudbuilder")`.
pub fn log() -> Arc<scc_core::log::Log> {
    scc_core::log::get("hudbuilder")
}

/// `build_app(args)` + `start(app)` (`__main__.py`): loads the settings
/// (writing them the first time) and starts the web server and the engine feed.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let data = config::data_dir();
    let path = data.join("config.json");
    let existed = path.exists();
    let store = config::open(&path);
    if !existed {
        store.save()?;
    }
    let app = HudBuilderApp::new(store, config::huds_dir(&data), None, data, config::web_dir());
    if let Err(e) = app::start(&app) {
        app.stop();
        return Err(e.into());
    }
    Ok(Arc::new(app::Part { app }))
}
