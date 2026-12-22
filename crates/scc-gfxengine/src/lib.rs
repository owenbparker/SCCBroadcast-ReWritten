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

#![recursion_limit = "512"]

pub mod adobefonts;
pub mod aerender;
pub mod assets;
pub mod averages;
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
pub mod gamelog;
pub mod globalcfg;
pub mod importers;
pub mod live;
pub mod mapbans;
pub mod matchstats;
pub mod matchup;
pub mod net;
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
pub mod ziputil;

use std::sync::Arc;

/// The engine's log (`gfxengine/log.py`).
pub fn log() -> Arc<scc_core::log::Log> {
    scc_core::log::get("gfxengine")
}


/// The running part, for SCC Broadcast Engine.
pub struct GfxPart {
    pub engine: Arc<engine::Engine>,
}

impl scc_core::part::PartApp for GfxPart {
    fn port(&self) -> u16 {
        match self.engine.server.lock().as_ref() {
            Some(s) => s.port,
            None => py::pyint(py::g(&self.engine.settings.get(), "http_port")).unwrap_or(config::PORT as i64) as u16,
        }
    }
    fn version(&self) -> String {
        self.engine.updater.current.clone()
    }
    fn busy(&self) -> Option<String> {
        self.engine.updater.busy()
    }
    fn stop(&self) {
        self.engine.stop();
    }
    fn perf(&self) -> serde_json::Value {
        scc_shared::perf::report(Some("engine"), false)
    }
}

/// Starts the GFX Engine (`__main__.build_engine` + `app.start`): an error
/// if its port is taken.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let _ = std::fs::create_dir_all(config::data_dir());
    let engine = engine::Engine::new(engine::Paths::usual()).map_err(|e| anyhow::anyhow!(e.message()))?;
    if let Err(e) = server::start(&engine) {
        engine.stop();
        return Err(e.into());
    }
    Ok(Arc::new(GfxPart { engine }))
}
