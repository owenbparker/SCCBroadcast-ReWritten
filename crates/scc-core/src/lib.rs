//! What every part of the Rust SCC Broadcast Engine shares.
//!
//! The Python app (owenbparker/SCCBroadcastEngine) is a set of parts (the GFX
//! Engine, the game HUDs, HUD Builder, Multistream) that each answer HTTP on
//! their own port with a hand-written `do_GET`/`do_POST`. This crate gives
//! the Rust ports the same shape, so a part can be ported function by
//! function:
//!
//! * [`paths`]: where a part's files (`apps/<part>/web`, ...) and data
//!   (`data/<part>`) are, the same layout as the Python app.
//! * [`pyjson`]: JSON written exactly like Python's `json.dumps` (`", "`,
//!   `": "`, `ensure_ascii`, `indent=`), so files and replies match.
//! * [`safefile`]: the GFX Engine's safe-file rules (temp file then swap,
//!   broken files set aside, the newest good copy put back).
//! * [`store`]: a settings file with defaults merged in (each Python part's
//!   `config.py`).
//! * [`log`]: a part's in-memory log (`log.py`: last 500 lines, `since(id)`).
//! * [`http`]: the HTTP server (sync handlers, like `ThreadingHTTPServer`),
//!   requests, replies, static files, server-sent events, https.
//! * [`signal`]: a change counter a thread can wait on (`app.wait(1.0)`).

pub mod guard;
pub mod http;
pub mod log;
pub mod part;
pub mod paths;
pub mod pyjson;
pub mod safefile;
pub mod signal;
pub mod store;
pub mod util;
pub mod window;

pub use serde_json::{json, Map, Value};

/// The app's version (set at build time from SCCBE_VERSION, else the crate's).
pub const VERSION: &str = match option_env!("SCCBE_VERSION") {
    Some(v) => v,
    None => "dev",
};

/// The tokio runtime every part's servers share (made on first use).
pub fn rt() -> &'static tokio::runtime::Runtime {
    use std::sync::OnceLock;
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(1024)
            .thread_name("scc-rt")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}
