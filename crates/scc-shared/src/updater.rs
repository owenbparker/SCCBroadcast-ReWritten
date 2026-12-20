//! What a part keeps of its updater.py: in SCC Broadcast Engine the parts
//! don't update themselves (the app has one updater, `sccbe/updater.py`), so
//! each part's `Updater` only says its version (`current`), what its control
//! panel shows (`info()`, the `"update"` of its state) and whether now is a
//! bad time to restart (`busy()`). `check()` does nothing, like the Python.

use serde_json::{json, Value};
use std::path::PathBuf;

pub const PREVIOUS_MARK: &str = "scc-previous-version.txt";

type BusyFn = Box<dyn Fn() -> Result<Option<String>, String> + Send + Sync>;

pub struct Updater {
    /// The running version (the app's).
    pub current: String,
    /// lolhud's updater says its name first ("name": ...); the others don't.
    pub name: Option<String>,
    data_dir: PathBuf,
    busy: parking_lot::Mutex<Option<BusyFn>>,
    log: Option<std::sync::Arc<scc_core::log::Log>>,
}

/// "v1.0.12" -> [1, 0, 12]. Anything unnumbered (a dev build) -> [0].
pub fn parse_version(text: &str) -> Vec<u64> {
    let re = regex::Regex::new(r"\d+").unwrap();
    let starts = regex::Regex::new(r"^v?\d").unwrap();
    let nums: Vec<u64> = re.find_iter(text).filter_map(|m| m.as_str().parse().ok()).collect();
    if !nums.is_empty() && starts.is_match(text) {
        nums
    } else {
        vec![0]
    }
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    parse_version(latest) > parse_version(current)
}

impl Updater {
    /// `data_dir`: the part's data folder (`data/<part>`: its `_previous` and
    /// `test-channel.txt` are there).
    pub fn new(data_dir: PathBuf, log: Option<std::sync::Arc<scc_core::log::Log>>) -> Updater {
        Updater { current: scc_core::VERSION.to_string(), name: None, data_dir, busy: parking_lot::Mutex::new(None), log }
    }

    /// Says why now is a bad time to restart (a match on), or None.
    pub fn set_busy(&self, f: impl Fn() -> Result<Option<String>, String> + Send + Sync + 'static) {
        *self.busy.lock() = Some(Box::new(f));
    }

    /// The version kept by the last update (what "Go back" restores), or None.
    pub fn previous_version(&self) -> Option<String> {
        let dir = self.data_dir.join("_previous");
        let v = std::fs::read_to_string(dir.join(PREVIOUS_MARK)).ok()?.trim().to_string();
        if !v.is_empty() && dir.join("_internal").is_dir() {
            Some(v)
        } else {
            None
        }
    }

    pub fn test_channel(&self) -> bool {
        self.data_dir.join("test-channel.txt").is_file()
    }

    /// `_busy()`.
    pub fn busy(&self) -> Option<String> {
        let b = self.busy.lock();
        match b.as_ref().map(|f| f()) {
            None => None,
            Some(Ok(v)) => v.filter(|s| !s.is_empty()),
            Some(Err(e)) => {
                if let Some(l) = &self.log {
                    l.warn(format!("Couldn't tell whether a match is on: {}", e));
                }
                None
            }
        }
    }

    pub fn info(&self) -> Value {
        let previous = self.previous_version().filter(|p| *p != self.current);
        let mut v = json!({"current": self.current, "latest": null, "notes": "", "available": false,
                           "can_install": false, "status": "idle", "progress": 0, "error": null, "check_error": null,
                           "previous": previous, "channel": if self.test_channel() { "test" } else { "stable" },
                           "busy": self.busy()});
        if let Some(n) = &self.name {
            let mut m = serde_json::Map::new();
            m.insert("name".into(), json!(n));
            for (k, x) in v.as_object().unwrap() {
                m.insert(k.clone(), x.clone());
            }
            v = Value::Object(m);
        }
        v
    }

    /// SCC Broadcast Engine updates everything (sccbe/updater.py): nothing here.
    pub fn check(&self) {}

    pub fn check_in_background(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_and_info() {
        assert_eq!(parse_version("v1.0.12"), vec![1, 0, 12]);
        assert_eq!(parse_version("dev"), vec![0]);
        assert!(is_newer("v1.0.13", "v1.0.12"));
        assert!(!is_newer("dev", "v1.0.0"));
        let d = tempfile::tempdir().unwrap();
        let u = Updater::new(d.path().to_path_buf(), None);
        assert_eq!(u.info()["channel"], "stable");
        u.set_busy(|| Ok(Some("A match is on".into())));
        assert_eq!(u.info()["busy"], "A match is on");
        std::fs::create_dir_all(d.path().join("_previous/_internal")).unwrap();
        std::fs::write(d.path().join("_previous").join(PREVIOUS_MARK), "v0.9\n").unwrap();
        assert_eq!(u.info()["previous"], "v0.9");
    }
}
