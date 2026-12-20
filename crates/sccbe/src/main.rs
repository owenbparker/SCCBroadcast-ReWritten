//! SCC Broadcast Engine, in Rust (port of SCCBroadcastEngine.py + the
//! Python `sccbe/gui.py` `main`).
//!
//! ```text
//! SCCBroadcastEngine.exe              the app (window + every part)
//!     --no-window                     without a window (pages at http://127.0.0.1:8770/)
//!     --port N                        the app's own pages (default 8770)
//!     --debug                         right-click > Inspect in the window
//!     --part KEY                      one part as its own program (see child.rs)
//! ```

fn main() {
    std::process::exit(sccbe::run(std::env::args().skip(1).collect()));
}
