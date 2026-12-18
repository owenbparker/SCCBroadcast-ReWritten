//! SCC Broadcast Engine, in Rust.
//!
//! ```text
//! SCCBroadcastEngine.exe              the app (window + every part)
//!     --no-window                     without a window (pages at http://127.0.0.1:8770/)
//!     --port N                        the app's own pages (default 8770)
//!     --debug                         right-click > Inspect in the window
//!     --part KEY                      one part as its own program (see child.rs)
//! ```
//!
//! The shell (top bar, Home, Settings, parts manager, updater...) is being
//! ported from the Python `sccbe/` package; until then `--part` is what runs.

mod child;
mod registry;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut part = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--part" && i + 1 < args.len() {
            part = Some(args[i + 1].clone());
            i += 1;
        }
        i += 1;
    }
    if let Some(key) = part {
        std::process::exit(child::run(&key));
    }
    eprintln!("The shell isn't ported yet: run with --part <key>");
    std::process::exit(2);
}
