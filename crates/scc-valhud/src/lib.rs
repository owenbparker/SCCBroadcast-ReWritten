//! Port of apps/valhud: the VALORANT HUD, on port 8778 (and 8788 over https).
//!
//! The match comes off the observer's screen (the screen reader,
//! `scc-valreader`), from the Riot Client on this PC, from another PC's
//! reader (an Observer Client posting to /api/ingest) or from the demo
//! match; the HUD serves the overlay, scoreboard, agent select and map bans
//! pages (served unchanged from apps/valhud/web), the control panel, vMix
//! data (/hud.csv, /hud.xml, /hud.json and files), the player cams' hub, and
//! sends its fields and series to the SCC GFX Engine.
//!
//! | Python (apps/valhud/valhud/) | here |
//! |---|---|
//! | `app.py` `HudApp` | [`app`] |
//! | `app.py` `make_handler`, `Server`, `TlsServer`, `start`, `check_gfx`, `find_gfx`, `overlay_location`, `parse_range` | [`server`] |
//! | `__main__.py` `build_app` | [`start`] |
//! | `config.py` | [`config`] |
//! | `game.py` (the state, merge, fields) | [`game`] (tables from `scc_valreader::game`) |
//! | `source.py`, `outputs.py`, `teamsides.py`, `mapbans.py`, `series.py`, `agentselect.py`, `startpick.py`, `recolor.py`, `fonts.py`, `cams.py`, `tls.py`, `discover.py`, `riotclient.py`, `overlay_window.py`, `demo.py`, `answerkey.py`, `replay.py` | the module of the same name |
//! | `enginelink.py`, `appearance.py`, `updater.py` | `scc_shared` |
//! | `log.py` | `scc_core::log::get("valhud")` (+ the day's file in frames/auto) |
//! | the reader (`reader.py`, `selectreader.py`, `killfeed.py`, `glyphbank.py`, `steady.py`, `timeouts.py`, `tracker.py`, `recorder.py`) | `scc_valreader` |
//! | `hudbuilder.embed`, `hudbuilder.hudedit` (Custom design) | `scc_hudbuilder` |
//! | `gui.py` (its own window) | the app's (crates/sccbe) |

#![recursion_limit = "512"]
// (some helpers mirror the Python's tuples; long argument lists as the Python's)
#![allow(clippy::type_complexity, clippy::too_many_arguments)]

pub mod agentselect;
pub mod answerkey;
pub mod app;
pub mod cams;
pub mod config;
pub mod demo;
pub mod discover;
pub mod fonts;
pub mod game;
pub mod mapbans;
pub mod net;
pub mod outputs;
pub mod overlay_window;
pub mod py;
pub mod recolor;
pub mod replay;
pub mod riotclient;
pub mod series;
pub mod server;
pub mod source;
pub mod startpick;
pub mod teamsides;
pub mod tls;

use scc_core::util::now;
use std::sync::Arc;

/// The day's log in data/valhud/frames/auto (`log.set_folder`, as
/// sccbe/parts.py sets for the VALORANT HUD): for problem reports.
fn log_to_folder(folder: std::path::PathBuf) {
    use std::io::Write;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        scc_core::log::get(config::FOLDER).add_sink(Box::new(move |e| {
            let _ = std::fs::create_dir_all(&folder);
            let path = folder.join(scc_core::util::strftime("log-%Y%m%d.txt"));
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let level = scc_core::util::s(&e["level"]).to_uppercase();
                let _ = writeln!(f, "[{}] {:5} {}", scc_core::util::s(&e["time"]), level, scc_core::util::s(&e["message"]));
            }
        }));
    });
}

/// `build_app(args)` + `start(app)`: loads the settings (writing them the
/// first time), starts the web servers, the poller, the reader (when it's
/// on), the Riot Client link, Custom design and the GFX Engine link.
pub fn start() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let dirs = config::Dirs::default_dirs();
    let _ = std::fs::create_dir_all(&dirs.data);
    log_to_folder(dirs.data.join("frames").join("auto"));
    let path = dirs.config_path();
    let existed = path.exists();
    let store = config::open(&path);
    if !existed {
        store.save()?;
    }
    let app = app::HudApp::new(store, dirs, None);
    if let Err(e) = server::start(&app) {
        app.stop();
        return Err(e.into());
    }
    // The HUD over the game (the desktop app's window loop, when there is one).
    if scc_core::window::host().is_some() {
        let ow = overlay_window::OverlayWindow::new(app.config.clone(), app.port(), app.log.clone());
        *app.overlay_window.lock() = Some(ow);
    }
    let _ = now();
    Ok(Arc::new(Part { app }))
}

/// What the app keeps of a running VALORANT HUD.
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
        scc_shared::perf::report(Some("val"), false)
    }
}
