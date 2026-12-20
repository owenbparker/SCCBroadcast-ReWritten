//! Port of apps/multistream: Multistream, on port 8775 (this PC only). OBS /
//! vMix streams once to MediaMTX (rtmp://127.0.0.1:1935/live), and one
//! FFmpeg per platform that's switched on sends it on (YouTube, Twitch, X,
//! TikTok, Facebook, any RTMP server), by stream key alone.
//!
//! * [`config`] = config.py (where things are; `tool()` finds MediaMTX / FFmpeg).
//! * [`log`] = log.py (the panel's log).
//! * [`procs`] = procs.py (children hidden (CREATE_NO_WINDOW) and, on
//!   Windows, in a job object that closes with the app).
//! * [`settings`] = settings.py (data/multistream/config.json).
//! * [`relay`] = relay.py (MediaMTX, the FFmpegs, the watcher).
//! * [`selftest`] = selftest.py ("Test on this PC").
//! * [`updater`] = updater.py (what's left of it in SCC Broadcast Engine).
//! * [`version`] = version.py.
//! * [`app`] = app.py (the panel's API, start / stop).

pub mod app;
pub mod config;
pub mod log;
pub mod procs;
pub mod relay;
pub mod selftest;
pub mod settings;
pub mod updater;
pub mod version;

use std::sync::Arc;

/// The part the app runs: `StreamApp()` + `start(app, PORT)`; `stop()`
/// stops every child (FFmpeg, MediaMTX, a running test) and the panel.
pub struct Part {
    pub app: Arc<app::StreamApp>,
}

impl scc_core::part::PartApp for Part {
    fn port(&self) -> u16 {
        self.app.port().unwrap_or(config::PORT)
    }
    fn version(&self) -> String {
        self.app.updater.current.clone()
    }
    fn busy(&self) -> Option<String> {
        self.app.updater.busy()
    }
    fn stop(&self) {
        app::stop(&self.app);
    }
}

/// `parts.py`'s `_build_and_start` for "stream": data/multistream made,
/// `StreamApp()`, `start(app, PORT)`.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let data = config::data_dir();
    let _ = std::fs::create_dir_all(&data);
    let settings = Arc::new(settings::Settings::new(&config::settings_file()).map_err(|e| anyhow::anyhow!(e))?);
    let app = Arc::new(app::StreamApp::new(settings, None));
    app::start(&app, config::PORT)?;
    Ok(Arc::new(Part { app }))
}
