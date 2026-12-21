//! Recording GSI sessions (data/cs2hud/recordings/<time>.jsonl, one
//! `{"t": seconds from the start, "body": the update}` a line) and playing
//! them back into the HUD at their own speed: Phase 2+ pages and tests run
//! on real game data without CS2 open.

use parking_lot::Mutex;
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

pub struct Recorder {
    dir: PathBuf,
    file: Mutex<Option<(File, f64, PathBuf, u64)>>,
    /// The playback running now (its generation: a new one stops the old).
    playing: Arc<AtomicU64>,
    play_name: Mutex<String>,
}

/// A recording's file name: letters, digits, `-`, `_`, `.`, ending .jsonl.
pub fn safe_name(name: &str) -> Option<String> {
    let n = name.trim();
    let ok = !n.is_empty() && n.ends_with(".jsonl") && !n.starts_with('.') && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    ok.then(|| n.to_string())
}

impl Recorder {
    pub fn new(dir: PathBuf) -> Recorder {
        Recorder { dir, file: Mutex::new(None), playing: Arc::new(AtomicU64::new(0)), play_name: Mutex::new(String::new()) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Starts a new recording; its file name.
    pub fn start(&self, t: f64) -> std::io::Result<String> {
        std::fs::create_dir_all(&self.dir)?;
        let name = format!("{}.jsonl", scc_core::util::strftime("%Y%m%d-%H%M%S"));
        let path = self.dir.join(&name);
        let f = File::create(&path)?;
        *self.file.lock() = Some((f, t, path, 0));
        Ok(name)
    }

    /// Stops; (file name, updates saved).
    pub fn stop(&self) -> Option<(String, u64)> {
        self.file.lock().take().map(|(mut f, _, p, n)| {
            let _ = f.flush();
            (p.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default(), n)
        })
    }

    pub fn recording(&self) -> Option<Value> {
        self.file.lock().as_ref().map(|(_, _, p, n)| json!({"file": p.file_name().map(|x| x.to_string_lossy().to_string()), "updates": n}))
    }

    /// Saves one update (when recording).
    pub fn write(&self, body: &Value, t: f64) {
        let mut slot = self.file.lock();
        if let Some((f, t0, _, n)) = slot.as_mut() {
            let mut b = body.clone();
            if let Some(o) = b.as_object_mut() {
                o.remove("auth"); // (the PC's token stays out of files that get shared)
            }
            let line = json!({"t": ((t - *t0) * 1000.0).round() / 1000.0, "body": b});
            if writeln!(f, "{}", line).is_ok() {
                *n += 1;
            }
        }
    }

    /// The recordings, newest first: [{file, bytes}].
    pub fn list(&self) -> Vec<Value> {
        let mut out: Vec<(String, u64)> = std::fs::read_dir(&self.dir)
            .map(|d| {
                d.flatten()
                    .filter_map(|e| {
                        let n = e.file_name().to_string_lossy().to_string();
                        safe_name(&n).map(|n| (n, e.metadata().map(|m| m.len()).unwrap_or(0)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by(|a, b| b.0.cmp(&a.0));
        out.into_iter().map(|(f, b)| json!({"file": f, "bytes": b})).collect()
    }

    pub fn playing(&self) -> Option<String> {
        let n = self.play_name.lock().clone();
        (!n.is_empty()).then_some(n)
    }

    /// Stops a playback.
    pub fn stop_playing(&self) {
        self.playing.fetch_add(1, Ordering::SeqCst);
        self.play_name.lock().clear();
    }

    /// Plays a recording back: `feed(body)` for each update at its time
    /// (`speed` 2 = twice as fast), on a thread of its own. `stopped` ends it early.
    pub fn play(self: &Arc<Self>, name: &str, speed: f64, stopped: Arc<AtomicBool>, feed: impl Fn(&Value) + Send + 'static) -> Result<(), String> {
        let name = safe_name(name).ok_or("No such recording")?;
        let path = self.dir.join(&name);
        let f = File::open(&path).map_err(|_| "No such recording".to_string())?;
        let gen = self.playing.fetch_add(1, Ordering::SeqCst) + 1;
        *self.play_name.lock() = name;
        let me = self.clone();
        let speed = if speed > 0.0 { speed.min(20.0) } else { 1.0 };
        std::thread::Builder::new()
            .name("cs2-replay".into())
            .spawn(move || {
                let start = std::time::Instant::now();
                for line in BufReader::new(f).lines() {
                    let Ok(line) = line else { break };
                    let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                    let at = v["t"].as_f64().unwrap_or(0.0) / speed;
                    loop {
                        if stopped.load(Ordering::SeqCst) || me.playing.load(Ordering::SeqCst) != gen {
                            return;
                        }
                        let wait = at - start.elapsed().as_secs_f64();
                        if wait <= 0.0 {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_secs_f64(wait.min(0.2)));
                    }
                    feed(&v["body"]);
                }
                if me.playing.load(Ordering::SeqCst) == gen {
                    me.play_name.lock().clear();
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_and_play_back() {
        let d = tempfile::tempdir().unwrap();
        let r = Arc::new(Recorder::new(d.path().join("recordings")));
        let name = r.start(100.0).unwrap();
        r.write(&json!({"map": {"name": "de_ancient"}, "auth": {"token": "x"}}), 100.0);
        r.write(&json!({"map": {"name": "de_ancient"}, "n": 2}), 100.05);
        assert_eq!(r.stop().unwrap().1, 2);
        let text = std::fs::read_to_string(d.path().join("recordings").join(&name)).unwrap();
        assert!(!text.contains("token"));
        assert_eq!(r.list()[0]["file"], name);
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        r.play(&name, 10.0, Arc::new(AtomicBool::new(false)), move |b| g.lock().push(b.clone())).unwrap();
        for _ in 0..100 {
            if got.lock().len() == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(got.lock()[1]["n"], 2);
        assert!(r.play("../x.jsonl", 1.0, Arc::new(AtomicBool::new(false)), |_| {}).is_err());
    }
}
