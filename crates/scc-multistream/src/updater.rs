//! Port of apps/multistream/multistream/updater.py. In SCC Broadcast Engine
//! the parts don't update themselves (`can_install` is false and `check()`
//! returns at once: the app has one updater), so what's left is the version,
//! the `"update"` the panel shows (scc_shared's parts' `Updater`, on
//! data/multistream: its `_previous` and `test-channel.txt`), and
//! `clean_up_old_update`.

use std::path::Path;
use std::time::Duration;

pub use scc_shared::updater::{is_newer, parse_version, Updater};

pub const REPO: &str = "owenbparker/multistream_scc";
pub const ASSET_NAME: &str = "SCCMultistream-windows.zip";

/// `clean_up_old_update()`: remove the previous update's download once the
/// new version is running (data/multistream/_update), 30 s after starting:
/// the script that just installed it may still be finishing. (The Python
/// does this in the built app only; the Rust app always is one.)
pub fn clean_up_old_update(data_dir: &Path) {
    let dir = data_dir.join("_update");
    if dir.is_dir() {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(30));
            let _ = std::fs::remove_dir_all(dir);
        });
    }
}
