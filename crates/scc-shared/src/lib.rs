//! What every SCC game HUD shares: the Rust port of the Python app's
//! `scc_shared` package and of the modules each HUD keeps an identical copy
//! of. Read this before porting a HUD; `scc-eafchud` is the reference that
//! uses all of it.
//!
//! | Python                              | here                 |
//! |-------------------------------------|----------------------|
//! | scc_shared/enginelink.py            | [`enginelink`]       |
//! | scc_shared/remoteaccess.py          | [`remoteaccess`]     |
//! | `<hud>/appearance.py` (identical)   | [`appearance`]       |
//! | scc_shared/netpeers.py              | [`netpeers`]         |
//! | scc_shared/perf.py                  | [`perf`]             |
//! | scc_shared/boardwatch.py            | [`boardwatch`]       |
//! | scc_shared/ocrtable.py              | [`ocrtable`]         |
//! | scc_shared/dpi.py                   | [`dpi`]              |
//! | scc_shared/screengrab.py            | [`screengrab`]       |
//! | `<hud>/updater.py` (what parts use) | [`updater`]          |
//! | `<hud>/cams.py` (the common core)   | [`cams`]             |
//!
//! # A HUD's request handler, in the Python order
//!
//! ```ignore
//! fn handle(app: &Arc<App>, mut req: Req) -> Resp {
//!     // 1. browser control first (may answer, or make the request "local")
//!     if let Some(r) = remoteaccess::handle(&mut req, app.config.key("allow_network") == true) {
//!         return r;
//!     }
//!     // 2. GET: appearance, pages, /api/state, /api/engine (app.engine.status()) ...
//!     if let Some(r) = appearance::handle(&req, &data_dir) { return r; }
//!     // 3. POST from another PC: 403 except the cam/half-time routes
//!     // 4. POST /api/engine/...:
//!     match app.engine.handle("POST", &req.path, &body) {
//!         None => Resp::not_found(),
//!         Some(Ok(v)) => Resp::json(&v),
//!         Some(Err(e)) => Resp::error(e.to_string(), 400),
//!     }
//! }
//! ```
//!
//! # The GFX Engine link
//!
//! [`enginelink::EngineLink::start`] with [`enginelink::Options`]: the
//! closures are the Python constructor's arguments. Closures that need the
//! HUD itself (snapshot, apply_global) capture a `Weak<App>` (the link is
//! made inside `Arc::new_cyclic` or stored in a `OnceLock` after). Call
//! `engine.send_now()` whenever the HUD changes, `engine.stop()` in `stop()`.
//! Logo helpers: [`enginelink::save_logo_bytes`], [`enginelink::save_sponsors`],
//! [`enginelink::take_tournament_logos`].
//!
//! # Player Cams
//!
//! [`cams::CamHub`] is the protocol every HUD's cams.py shares (inboxes,
//! long polls, send, publishers); the game's identity rules are the closure
//! given to [`cams::CamHub::poll`]. See the module docs.

pub mod appearance;
pub mod boardwatch;
pub mod cams;
pub mod dpi;
pub mod enginelink;
pub mod netpeers;
pub mod ocrtable;
pub mod perf;
pub mod remoteaccess;
pub mod screengrab;
pub mod updater;
