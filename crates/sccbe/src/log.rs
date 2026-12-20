//! Port of sccbe/log.py: the app's log, printed, kept for the Settings page
//! (the last 500 lines, `{"t", "level", "msg"}`) and written to
//! data/shell/log.txt (the last run's, for problem reports).

use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;

const KEEP: usize = 500;

struct Inner {
    lines: VecDeque<Value>,
    file: Option<std::fs::File>,
}

fn inner() -> &'static Mutex<Inner> {
    static I: OnceLock<Mutex<Inner>> = OnceLock::new();
    I.get_or_init(|| Mutex::new(Inner { lines: VecDeque::with_capacity(KEEP), file: None }))
}

/// `open_file(folder)`: the log goes to `<folder>/log.txt` too (a new file
/// each run).
pub fn open_file(folder: &Path) {
    let f = std::fs::create_dir_all(folder).and_then(|_| std::fs::File::create(folder.join("log.txt"))).ok();
    inner().lock().file = f;
}

/// `log(message, level)`.
pub fn log(message: impl AsRef<str>, level: &str) {
    let message = message.as_ref();
    let t = chrono::Local::now().format("%H:%M:%S").to_string();
    let text = format!(
        "[{}] {}{}",
        t,
        if level == "info" { String::new() } else { format!("{}: ", level.to_uppercase()) },
        message
    );
    {
        let mut i = inner().lock();
        if i.lines.len() >= KEEP {
            i.lines.pop_front();
        }
        i.lines.push_back(json!({"t": t, "level": level, "msg": message}));
        if let Some(f) = i.file.as_mut() {
            let _ = writeln!(f, "{}", text);
        }
    }
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", text);
    let _ = out.flush();
}

pub fn info(m: impl AsRef<str>) {
    log(m, "info");
}
pub fn warn(m: impl AsRef<str>) {
    log(m, "warn");
}
pub fn error(m: impl AsRef<str>) {
    log(m, "error");
}

/// `lines()`.
pub fn lines() -> Vec<Value> {
    inner().lock().lines.iter().cloned().collect()
}

/// `log_once(key, message, level, every)`: at most once every `every`
/// seconds for the same key.
pub fn log_once(key: &str, message: impl AsRef<str>, level: &str, every: f64) {
    static ONCE: OnceLock<Mutex<HashMap<String, f64>>> = OnceLock::new();
    let now = scc_core::util::now();
    {
        let mut m = ONCE.get_or_init(|| Mutex::new(HashMap::new())).lock();
        if now - m.get(key).copied().unwrap_or(0.0) < every {
            return;
        }
        m.insert(key.to_string(), now);
    }
    log(message, level);
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_lines() {
        super::log("hello there", "warn");
        let l = super::lines();
        let last = l.iter().rev().find(|x| x["msg"] == "hello there").unwrap();
        assert_eq!(last["level"], "warn");
        assert_eq!(last["t"].as_str().unwrap().len(), 8);
    }
}
