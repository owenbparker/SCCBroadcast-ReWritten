//! Port of apps/valhud/valhud/recorder.py: the match recorder, which keeps
//! what the reader saw so a match can be read again later (replay) and the
//! frames of a problem report.
//!
//! A recording is a folder under recordings/:
//!
//! ```text
//! recordings/20261115-193012-Lotus/
//!     frames/000012-0012.35.jpg   the game, about once a second
//!     events.jsonl                every reading, {"t", "kind", "data"} a line
//!     riot-*.json, match-details.json
//!     info.json                   version, map, match id, frames, start/end
//! ```

use crate::pil::Image;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;

/// Is recording on? (the app's setting, asked each time)
pub type Enabled = Box<dyn Fn() -> bool + Send + Sync>;

struct State {
    current: Option<PathBuf>,
    started: f64,
    seen_at: f64,
    map: String,
    frames: Arc<Mutex<u64>>,
    frame_at: f64,
    events: Option<std::fs::File>,
    had_match: bool,
    select_at: f64,
    seq: u64,
    ids: HashMap<PathBuf, String>,
    writer: Option<SyncSender<(PathBuf, Image)>>,
}

/// `MatchRecorder`.
pub struct MatchRecorder {
    pub folder: PathBuf,
    pub version: String,
    enabled: Enabled,
    state: Mutex<State>,
    frame_every: Mutex<f64>,
}

impl MatchRecorder {
    pub const FRAME_EVERY: f64 = 1.0;
    pub const IDLE_END: f64 = 180.0;
    pub const KEEP_DAYS: f64 = 14.0;
    pub const KEEP_GB: f64 = 15.0;
    pub const QUALITY: u8 = 85;

    pub fn new(folder: PathBuf, enabled: Enabled, version: &str) -> Arc<MatchRecorder> {
        Arc::new(MatchRecorder {
            folder,
            version: version.to_string(),
            enabled,
            frame_every: Mutex::new(Self::FRAME_EVERY),
            state: Mutex::new(State {
                current: None,
                started: 0.0,
                seen_at: 0.0,
                map: String::new(),
                frames: Arc::new(Mutex::new(0)),
                frame_at: 0.0,
                events: None,
                had_match: false,
                select_at: 0.0,
                seq: 0,
                ids: HashMap::new(),
                writer: None,
            }),
        })
    }

    /// Seconds between saved frames (FRAME_EVERY; tests set 0, as the
    /// Python tests set the attribute).
    pub fn set_frame_every(&self, secs: f64) {
        *self.frame_every.lock() = secs;
    }

    fn on(&self) -> bool {
        (self.enabled)()
    }

    pub fn current(&self) -> Option<PathBuf> {
        self.state.lock().current.clone()
    }

    pub fn frames(&self) -> u64 {
        *self.state.lock().frames.lock()
    }

    /// Agent select or a match is on screen ("select" / "match").
    pub fn seen(self: &Arc<Self>, what: &str, map_name: &str) {
        if !self.on() {
            return;
        }
        let now = scc_core::util::now();
        let mut s = self.state.lock();
        if s.current.is_some() && what == "select" && s.had_match && now - s.select_at > 60.0 {
            self.stop_locked(&mut s, "next agent select");
        }
        if s.current.is_none() {
            self.start_locked(&mut s, map_name);
        }
        if what == "select" {
            s.select_at = now;
        } else {
            s.had_match = true;
        }
        if !map_name.is_empty() && s.map.is_empty() {
            s.map = map_name.to_string();
            self.write_info(&s, None);
        }
        s.seen_at = now;
    }

    /// A captured frame: saved about once a second while a recording runs.
    pub fn frame(self: &Arc<Self>, image: &Image) {
        let mut s = self.state.lock();
        let Some(cur) = s.current.clone() else { return };
        let now = scc_core::util::now();
        if now - s.seen_at > Self::IDLE_END {
            self.stop_locked(&mut s, "nothing to record for a while");
            return;
        }
        if now - s.frame_at < *self.frame_every.lock() {
            return;
        }
        s.frame_at = now;
        s.seq += 1;
        let path = cur.join("frames").join(format!("{:06}-{:09.2}.jpg", s.seq, now - s.started));
        let tx = self.writer(&mut s);
        if let Err(TrySendError::Full(_)) = tx.try_send((path, image.clone())) {
            crate::log().log_once("recorder-full", "Match recorder: the disk is too slow, a frame was skipped", "info", 60.0);
        }
    }

    fn writer(&self, s: &mut State) -> SyncSender<(PathBuf, Image)> {
        if let Some(tx) = &s.writer {
            return tx.clone();
        }
        let (tx, rx) = sync_channel::<(PathBuf, Image)>(8);
        let frames = s.frames.clone();
        std::thread::Builder::new().name("val-recorder".into()).spawn(move || write_frames(rx, frames)).ok();
        s.writer = Some(tx.clone());
        tx
    }

    /// A reading (or anything worth keeping with the frames).
    pub fn event(&self, kind: &str, data: &Value) {
        let mut s = self.state.lock();
        let started = s.started;
        if s.current.is_none() {
            return;
        }
        let Some(f) = s.events.as_mut() else { return };
        let t = crate::np::round_nd(scc_core::util::now() - started, 3);
        let line = scc_core::pyjson::dumps(&json!({"t": t, "kind": kind, "data": data}));
        if let Err(e) = f.write_all(format!("{line}\n").as_bytes()).and_then(|_| f.flush()) {
            crate::log().log_once("recorder-event", format!("Match recorder couldn't write an event: {e}"), "info", 60.0);
        }
    }

    /// A JSON file kept with the recording; match details go to the recording with that match id.
    pub fn attach(&self, name: &str, data: &Value, match_id: Option<&str>) {
        let mut folder = self.current();
        if let Some(mid) = match_id.filter(|m| !m.is_empty()) {
            let s = self.state.lock();
            if let Some((f, _)) = s.ids.iter().find(|(_, m)| m.as_str() == mid) {
                folder = Some(f.clone());
            }
        } else if folder.is_some() {
            self.match_ids_seen(data);
        }
        let Some(folder) = folder else { return };
        if let Err(e) = std::fs::write(folder.join(name), scc_core::pyjson::dumps_indent(data, 1)) {
            crate::log().log_once("recorder-attach", format!("Match recorder couldn't save {name}: {e}"), "info", 60.0);
        }
    }

    /// Remembers the Riot match id of this recording (from pregame / core-game).
    pub fn match_ids_seen(&self, data: &Value) {
        let mid = data.get("MatchID").filter(|v| scc_core::pyjson::truthy(v)).or_else(|| data.get("ID")).filter(|v| scc_core::pyjson::truthy(v));
        let Some(mid) = mid.map(scc_core::pyjson::py_str) else { return };
        let mut s = self.state.lock();
        let Some(cur) = s.current.clone() else { return };
        if s.ids.get(&cur) != Some(&mid) {
            s.ids.insert(cur, mid);
            self.write_info(&s, None);
        }
    }

    pub fn start(self: &Arc<Self>, map_name: &str) {
        let mut s = self.state.lock();
        self.start_locked(&mut s, map_name);
    }

    fn start_locked(self: &Arc<Self>, s: &mut State, map_name: &str) {
        if s.current.is_some() {
            return;
        }
        let stamp = scc_core::util::strftime("%Y%m%d-%H%M%S");
        let name = if map_name.is_empty() { stamp } else { format!("{stamp}-{map_name}") };
        let cur = self.folder.join(&name);
        let _ = std::fs::create_dir_all(cur.join("frames"));
        let now = scc_core::util::now();
        s.started = now;
        s.seen_at = now;
        s.map = map_name.to_string();
        *s.frames.lock() = 0;
        s.frame_at = 0.0;
        s.had_match = false;
        s.seq = 0;
        s.events = std::fs::OpenOptions::new().create(true).append(true).open(cur.join("events.jsonl")).ok();
        s.current = Some(cur);
        self.write_info(s, None);
        crate::log().info(format!("Recording the match for replay: {name}"));
        let me = self.clone();
        std::thread::Builder::new().name("val-recorder-prune".into()).spawn(move || me.prune()).ok();
    }

    pub fn stop(&self, why: &str) {
        let mut s = self.state.lock();
        self.stop_locked(&mut s, why);
    }

    fn stop_locked(&self, s: &mut State, why: &str) {
        let Some(cur) = s.current.clone() else { return };
        self.write_info(s, Some(scc_core::util::now()));
        s.events = None;
        let frames = *s.frames.lock();
        crate::log().info(format!(
            "Match recording ended ({why}): {frames} frames in {}",
            cur.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        ));
        s.current = None;
    }

    pub fn info(&self) -> Value {
        let s = self.state.lock();
        json!({"enabled": self.on(),
               "recording": s.current.as_ref().and_then(|c| c.file_name()).map(|n| n.to_string_lossy().into_owned()),
               "frames": *s.frames.lock(), "folder": self.folder.to_string_lossy()})
    }

    /// Deletes recordings older than KEEP_DAYS, then the oldest while the
    /// folder is over KEEP_GB (never the one running).
    pub fn prune(&self) {
        let Ok(rd) = std::fs::read_dir(&self.folder) else { return };
        let mut names: Vec<String> = rd.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        let live = self.current().and_then(|c| c.file_name().map(|n| n.to_string_lossy().into_owned()));
        let sizes: HashMap<String, u64> = names.iter().map(|n| (n.clone(), dir_size(&self.folder.join(n)))).collect();
        let cutoff = scc_core::util::now() - Self::KEEP_DAYS * 86400.0;
        let mut total: u64 = sizes.values().sum();
        for n in &names {
            if Some(n) == live.as_ref() {
                continue;
            }
            let path = self.folder.join(n);
            let mtime = path.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(f64::MAX);
            if mtime < cutoff || total as f64 > Self::KEEP_GB * 1e9 {
                let _ = std::fs::remove_dir_all(&path);
                total = total.saturating_sub(sizes[n]);
                crate::log().info(format!("Deleted an old match recording: {n}"));
            }
        }
    }

    fn write_info(&self, s: &State, ended: Option<f64>) {
        let Some(cur) = &s.current else { return };
        let mut info = json!({"version": self.version, "started": s.started, "map": s.map,
                              "match_id": s.ids.get(cur), "frames": *s.frames.lock()});
        if let Some(e) = ended {
            info["ended"] = json!(e);
        }
        let _ = std::fs::write(cur.join("info.json"), scc_core::pyjson::dumps_indent(&info, 1));
    }
}

fn dir_size(p: &Path) -> u64 {
    let mut total = 0;
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if path.is_dir() {
                total += dir_size(&path);
            } else if let Ok(m) = e.metadata() {
                total += m.len();
            }
        }
    }
    total
}

fn write_frames(rx: Receiver<(PathBuf, Image)>, frames: Arc<Mutex<u64>>) {
    // (Python's writer thread ends after 30 s without work and is started
    // again with the next frame; this one simply waits)
    while let Ok((path, image)) = rx.recv() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match image.save_jpeg(&path, MatchRecorder::QUALITY) {
            Ok(()) => *frames.lock() += 1,
            Err(e) => crate::log().log_once("recorder-frame", format!("Match recorder couldn't save a frame: {e}"), "info", 60.0),
        }
    }
}
