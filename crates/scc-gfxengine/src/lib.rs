//! Port of apps/gfxengine: the GFX Engine (port 8782, engines find each
//! other on 8783): the workspaces, the graphics on air (Preview / Program),
//! the data sources, Global, teams, tournaments, the game HUDs' data, and the
//! web server for the control panel and the outputs.
//!
//! One module per Python module (`gfxengine/<name>.py` -> [`<name>`]):
//! [`config`], [`project`], [`workspaces`], [`globalcfg`], [`teams`],
//! [`tournament`], [`tournaments`], [`data`], [`schedule`], [`standings`],
//! [`results`], [`matchup`], [`mapbans`], [`gameflow`], [`stats`],
//! [`matchstats`], [`live`], [`companion`], [`discover`], [`export`],
//! [`assets`], [`media`], [`aerender`], [`pack`], [`share`], [`wsshare`],
//! [`fonts`], [`sysfonts`], [`adobefonts`], and `app.py` as [`engine`] (the
//! Engine) + [`server`] (the request handler and the web server).
//!
//! The document importers (psdimport, docimport, gtimport, figimport) are
//! another crate's: they're reached through [`importers::Importers`].

pub mod adobefonts;
pub mod aerender;
pub mod assets;
pub mod companion;
pub mod config;
pub mod csvpy;
pub mod data;
pub mod discover;
pub mod engine;
pub mod error;
pub mod export;
pub mod fonts;
pub mod gameflow;
pub mod globalcfg;
pub mod importers;
pub mod live;
pub mod mapbans;
pub mod matchstats;
pub mod matchup;
pub mod media;
pub mod pack;
pub mod project;
pub mod py;
pub mod results;
pub mod schedule;
pub mod server;
pub mod share;
pub mod standings;
pub mod stats;
pub mod sysfonts;
pub mod teams;
pub mod tournament;
pub mod tournaments;
pub mod util;
pub mod workspaces;
pub mod wsshare;

use std::sync::Arc;

/// The engine's log (`gfxengine/log.py`).
pub fn log() -> Arc<scc_core::log::Log> {
    scc_core::log::get("gfxengine")
}

/// `build_engine(args)` + `start(engine)`: loads the settings and the open
/// workspace, starts the web server, the network beacon and the background
/// threads.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let engine = engine::Engine::new(engine::Paths::default())?;
    if let Err(e) = server::start(&engine) {
        engine.stop();
        return Err(e.into());
    }
    Ok(Arc::new(server::Part { engine }))
}
