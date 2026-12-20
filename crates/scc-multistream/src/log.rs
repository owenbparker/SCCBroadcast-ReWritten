//! Port of apps/multistream/multistream/log.py: the app's log, kept in
//! memory so the desktop app (and the panel's /api/log) can show it. The
//! lines are scc_core's part log called "multistream" (`{"id", "time",
//! "level", "message"}`, the last 500).

use std::sync::Arc;

pub fn get() -> Arc<scc_core::log::Log> {
    scc_core::log::get("multistream")
}

/// `log(message, level="info")`
pub fn log(message: impl Into<String>, level: &str) {
    get().log(message, level);
}

/// `since(after_id)`
pub fn since(after: i128) -> Vec<serde_json::Value> {
    if after < 0 {
        return get().since(0);
    }
    get().since(u64::try_from(after).unwrap_or(u64::MAX))
}

/// `log_once(key, message, level="warn", every=60.0)`
pub fn log_once(key: &str, message: impl Into<String>, level: &str, every: f64) {
    get().log_once(key, message, level, every);
}
