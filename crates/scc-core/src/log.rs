//! A part's log, kept in memory so the app can show it (each Python part's
//! `log.py`): the last 500 lines, each `{"id", "time", "level", "message"}`,
//! read with [`Log::since`]. Also printed to stderr.
//!
//! Each part has its own log ([`get`] by name); `log_once` logs at most once
//! a minute for the same key (errors in loops that run many times a second).

use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

pub const KEEP: usize = 500;

pub struct Log {
    pub name: String,
    lines: Mutex<VecDeque<Value>>,
    next: AtomicU64,
    once: Mutex<HashMap<String, Instant>>,
    keep: usize,
    /// Extra sinks (a file the day's log is written to, ...).
    sinks: Mutex<Vec<Box<dyn Fn(&Value) + Send + Sync>>>,
}

impl Log {
    pub fn new(name: &str) -> Log {
        Log::with_size(name, KEEP)
    }
    pub fn with_size(name: &str, keep: usize) -> Log {
        Log {
            name: name.into(),
            lines: Mutex::new(VecDeque::with_capacity(keep)),
            next: AtomicU64::new(1),
            once: Mutex::new(HashMap::new()),
            keep,
            sinks: Mutex::new(Vec::new()),
        }
    }

    /// `log(message, level)`; returns the entry.
    pub fn log(&self, message: impl Into<String>, level: &str) -> Value {
        let message = message.into();
        let time = chrono::Local::now().format("%H:%M:%S").to_string();
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let entry = json!({"id": id, "time": time, "level": level, "message": message});
        {
            let mut l = self.lines.lock();
            if l.len() >= self.keep {
                l.pop_front();
            }
            l.push_back(entry.clone());
        }
        eprintln!("[{}] {}", time, message);
        for s in self.sinks.lock().iter() {
            s(&entry);
        }
        entry
    }
    pub fn info(&self, m: impl Into<String>) {
        self.log(m, "info");
    }
    pub fn warn(&self, m: impl Into<String>) {
        self.log(m, "warn");
    }
    pub fn error(&self, m: impl Into<String>) {
        self.log(m, "error");
    }

    /// At most once every `every` seconds for the same key.
    pub fn log_once(&self, key: &str, message: impl Into<String>, level: &str, every: f64) {
        let now = Instant::now();
        {
            let mut once = self.once.lock();
            if let Some(t) = once.get(key) {
                if now.duration_since(*t).as_secs_f64() < every {
                    return;
                }
            }
            once.insert(key.to_string(), now);
        }
        self.log(message, level);
    }

    /// Entries with an id above `after`.
    pub fn since(&self, after: u64) -> Vec<Value> {
        self.lines
            .lock()
            .iter()
            .filter(|e| e["id"].as_u64().unwrap_or(0) > after)
            .cloned()
            .collect()
    }

    pub fn add_sink(&self, f: Box<dyn Fn(&Value) + Send + Sync>) {
        self.sinks.lock().push(f);
    }

    pub fn clear(&self) {
        self.lines.lock().clear();
    }
}

/// The log called `name` (made on first use).
pub fn get(name: &str) -> Arc<Log> {
    static ALL: OnceLock<Mutex<HashMap<String, Arc<Log>>>> = OnceLock::new();
    let all = ALL.get_or_init(|| Mutex::new(HashMap::new()));
    all.lock().entry(name.to_string()).or_insert_with(|| Arc::new(Log::new(name))).clone()
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_last() {
        let l = super::Log::with_size("t", 3);
        for i in 0..5 {
            l.info(format!("m{}", i));
        }
        let s = l.since(0);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0]["message"], "m2");
        assert_eq!(l.since(4).len(), 1);
        l.log_once("k", "a", "warn", 60.0);
        l.log_once("k", "b", "warn", 60.0);
        assert_eq!(l.since(5).len(), 1);
    }
}
