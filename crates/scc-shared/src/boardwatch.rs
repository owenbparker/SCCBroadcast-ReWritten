//! Port of scc_shared/boardwatch.py: watching the game's picture for its
//! scoreboard (Tab, or the end of the match), so the post-game stats fill in
//! by themselves.
//!
//! Every few seconds the game's picture is looked at; when a scoreboard is
//! on it, it's read. The same numbers read twice in a row are taken, and the
//! same reading isn't taken twice.
//!
//! ```ignore
//! BoardWatch::new(grab, read, take, enabled).start()
//! ```
//!
//! `grab()` -> (picture or None, status); `read(&picture)` -> `{"teams":
//! [[...], [...]]}` (empty teams: no scoreboard on it); `take(teams)` puts the
//! stats in and returns a line for the status. `enabled()` is checked each time.

use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), sorted(&m[k]));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// What has to match between two reads (`json.dumps(teams, sort_keys=True)`).
pub fn signature(teams: &Value) -> String {
    scc_core::pyjson::dumps(&sorted(teams))
}

/// Both tables found, with at least `per_team` players each.
pub fn enough(teams: &[Value], per_team: usize) -> bool {
    teams.len() >= 2 && teams[..2].iter().all(|t| t.as_array().map(|a| a.len() >= per_team).unwrap_or(false))
}

type Grab<P> = Box<dyn Fn() -> (Option<P>, String) + Send + Sync>;
type Read<P> = Box<dyn Fn(&P) -> Result<Value, String> + Send + Sync>;
type Take = Box<dyn Fn(&Value) -> Option<String> + Send + Sync>;
type Enabled = Box<dyn Fn() -> bool + Send + Sync>;
type LogFn = Box<dyn Fn(&str) + Send + Sync>;

struct WatchState {
    status: String,
    last_at: f64,
    last: Option<String>,
    taken: Option<String>,
}

pub struct BoardWatch<P: Send + 'static> {
    grab: Grab<P>,
    read: Read<P>,
    take: Take,
    enabled: Enabled,
    pub every: f64,
    pub per_team: usize,
    log: Option<LogFn>,
    st: Mutex<WatchState>,
    stop: AtomicBool,
}

impl<P: Send + 'static> BoardWatch<P> {
    pub fn new(
        grab: impl Fn() -> (Option<P>, String) + Send + Sync + 'static,
        read: impl Fn(&P) -> Result<Value, String> + Send + Sync + 'static,
        take: impl Fn(&Value) -> Option<String> + Send + Sync + 'static,
        enabled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> BoardWatch<P> {
        BoardWatch {
            grab: Box::new(grab),
            read: Box::new(read),
            take: Box::new(take),
            enabled: Box::new(enabled),
            every: 3.0,
            per_team: 3,
            log: None,
            st: Mutex::new(WatchState { status: "Off".into(), last_at: 0.0, last: None, taken: None }),
            stop: AtomicBool::new(false),
        }
    }

    pub fn with_log(mut self, f: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.log = Some(Box::new(f));
        self
    }

    /// {"status", "taken_at"}.
    pub fn info(&self) -> Value {
        let s = self.st.lock();
        serde_json::json!({"status": s.status, "taken_at": s.last_at})
    }

    pub fn status(&self) -> String {
        self.st.lock().status.clone()
    }

    pub fn start(self) -> Arc<Self> {
        let me = Arc::new(self);
        let m2 = me.clone();
        std::thread::Builder::new().name("scoreboard-watch".into()).spawn(move || m2.run()).expect("thread");
        me
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    fn run(&self) {
        loop {
            let mut waited = 0.0;
            while waited < self.every {
                if self.stop.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
                waited += 0.1;
            }
            if !(self.enabled)() {
                let mut s = self.st.lock();
                s.status = "Off".into();
                s.last = None;
                continue;
            }
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.step(None)));
            if let Ok(Err(e)) | Err(e) = r.map_err(|_| "panic".to_string()) {
                let mut s = self.st.lock();
                s.status = format!("Read error: {}", e);
                s.last = None;
            }
        }
    }

    /// One look (`picture`: this one, else grab()). True if stats were taken.
    pub fn step(&self, picture: Option<P>) -> Result<bool, String> {
        let mut status = String::new();
        let picture = match picture {
            Some(p) => p,
            None => {
                let (p, st) = (self.grab)();
                status = st;
                match p {
                    Some(p) => p,
                    None => {
                        let mut s = self.st.lock();
                        s.status = if status.is_empty() { "No picture of the game".into() } else { status };
                        s.last = None;
                        return Ok(false);
                    }
                }
            }
        };
        let read = (self.read)(&picture)?;
        let teams: Vec<Value> = read.get("teams").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut s = self.st.lock();
        if !enough(&teams, self.per_team) {
            s.status = format!("Watching for the scoreboard{}", if status.is_empty() { String::new() } else { format!(" ({})", status) });
            s.last = None;
            return Ok(false);
        }
        let teams_v = Value::Array(teams);
        let sig = signature(&teams_v);
        if s.last.as_ref() != Some(&sig) {
            s.last = Some(sig);
            s.status = "Scoreboard on screen: checking it".into();
            return Ok(false);
        }
        if s.taken.as_ref() == Some(&sig) {
            s.status = "Scoreboard read (nothing new)".into();
            return Ok(false);
        }
        s.taken = Some(sig);
        s.last_at = scc_core::util::now();
        drop(s);
        let line = (self.take)(&teams_v).filter(|l| !l.is_empty()).unwrap_or_else(|| "Stats read off the scoreboard".into());
        self.st.lock().status = line.clone();
        if let Some(l) = &self.log {
            l(&line);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn twice_the_same_then_taken_once() {
        let took = Arc::new(Mutex::new(0));
        let t2 = took.clone();
        let w: BoardWatch<Value> = BoardWatch::new(
            || (None, "no game".into()),
            |p: &Value| Ok(p.clone()),
            move |_| {
                *t2.lock() += 1;
                None
            },
            || true,
        );
        let board = json!({"teams": [[1, 2, 3], [4, 5, 6]]});
        assert!(!w.step(Some(board.clone())).unwrap());
        assert_eq!(w.status(), "Scoreboard on screen: checking it");
        assert!(w.step(Some(board.clone())).unwrap());
        assert_eq!(w.status(), "Stats read off the scoreboard");
        assert!(!w.step(Some(board)).unwrap());
        assert_eq!(w.status(), "Scoreboard read (nothing new)");
        assert!(!w.step(Some(json!({"teams": [[1]]}))).unwrap());
        assert!(!w.step(None).unwrap());
        assert_eq!(w.status(), "no game");
        assert_eq!(*took.lock(), 1);
    }
}
