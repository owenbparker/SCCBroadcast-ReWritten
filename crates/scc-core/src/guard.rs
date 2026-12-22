//! Keeps the app's background loops going when one of them panics, and keeps
//! a note of every panic.
//!
//! The Python parts caught every exception in their reader loops and carried
//! on; a Rust panic ends its thread instead, silently in the windowed app
//! (it has no console). So:
//!
//! * [`record_panics`]: every panic, on any thread, is added to a file.
//! * [`keep`] / [`spawn`]: a loop's body, started again after a panic.

use crate::log::Log;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// A crash file bigger than this is started again (the old one kept as .old).
const MAX_FILE: u64 = 1 << 20;
/// Waits before starting a crashed loop again: the first ones quickly, then
/// less often, so a loop that crashes at once every time can't spin.
const WAITS: [f64; 5] = [0.5, 1.0, 3.0, 10.0, 30.0];
/// A loop that ran this long before crashing counts as working again.
const WORKING: Duration = Duration::from_secs(60);

/// The panic's message.
pub fn message(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<String>()
        .cloned()
        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "internal error".into())
}

/// Adds every panic (when, which thread, where in the code, its message) to
/// `file`, as well as what happened before (stderr). Once per program.
pub fn record_panics(file: PathBuf) {
    static FILE: OnceLock<PathBuf> = OnceLock::new();
    if FILE.set(file).is_err() {
        return;
    }
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(path) = FILE.get() {
            let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
            let line = format!(
                "[{}] {} crashed at {}: {}\n",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
                std::thread::current().name().unwrap_or("a thread"),
                at,
                message(info.payload())
            );
            if std::fs::metadata(path).map(|m| m.len() > MAX_FILE).unwrap_or(false) {
                let _ = std::fs::rename(path, path.with_extension("old.txt"));
            }
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = f.write_all(line.as_bytes());
            }
        }
        before(info);
    }));
}

/// A thread called `name` running `body` with [`keep`].
pub fn spawn(name: &str, log: Arc<Log>, body: impl FnMut() + Send + 'static) {
    let n = name.to_string();
    let r = std::thread::Builder::new().name(name.into()).spawn(move || keep(&n, |m| log.error(m), body));
    r.expect("thread");
}

/// Runs `body` until it returns; when it panics, says so through `log` and
/// starts it again after a short wait. (A body whose loop has been stopped
/// meanwhile returns at once.)
pub fn keep(name: &str, log: impl Fn(String), mut body: impl FnMut()) {
    let mut crashes = 0;
    loop {
        let began = Instant::now();
        let Err(p) = catch_unwind(AssertUnwindSafe(&mut body)) else { return };
        if began.elapsed() > WORKING {
            crashes = 0;
        }
        let wait = WAITS[crashes.min(WAITS.len() - 1)];
        crashes += 1;
        log(format!("{} crashed and is being started again: {}", name, message(p.as_ref())));
        std::thread::sleep(Duration::from_secs_f64(wait));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn a_crashed_loop_starts_again() {
        let said = Mutex::new(vec![]);
        let mut runs = 0;
        keep(
            "The reader",
            |m| said.lock().unwrap().push(m),
            || {
                runs += 1;
                if runs == 1 {
                    panic!("bad picture");
                }
            },
        );
        assert_eq!(runs, 2);
        assert_eq!(*said.lock().unwrap(), vec!["The reader crashed and is being started again: bad picture"]);
    }

    #[test]
    fn panics_are_written_down() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("shell").join("crashes.txt");
        record_panics(f.clone());
        let _ = std::thread::Builder::new().name("val-reader".into()).spawn(|| panic!("index 5 out of range")).unwrap().join();
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(text.contains("val-reader crashed at ") && text.contains("index 5 out of range"), "{text}");
    }
}
