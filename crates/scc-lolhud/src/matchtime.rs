//! Port of apps/lolhud/lolhud/matchtime.py: match time: keeping every PC's
//! League spectator client at the same moment.
//!
//! League's Replay API (https://127.0.0.1:2999/replay/playback, on each PC)
//! reports and sets where a spectator or replay client is in the game. It's
//! off until game.cfg has EnableReplayApi=1 (see enable_replay_api()).
//!
//! The GFX PC holds the latest sync command ({"id", "time", "issued",
//! "scope"}). It applies "all" commands to its own client straight away;
//! observer apps poll it a few times a second and apply them to theirs,
//! adding on however long ago the command was given (measured on the GFX
//! PC's clock, which each observer estimates from its polls), so every
//! client lands on the same moment. "Sync GFX to my time" is a "gfx"
//! command: only the GFX PC applies it.

use crate::net::{self, NetErr};
use crate::py::{self, fnum};
use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::pyjson::truthy;
use scc_core::util::now;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// seconds: older commands are history, not orders
pub const TOO_OLD: f64 = 10.0;
pub const POLL_EVERY: f64 = 0.25;

/// `playback_url(api_url)`.
pub fn playback_url(api_url: &str) -> String {
    let u = if api_url.is_empty() { "https://127.0.0.1:2999" } else { api_url };
    let (scheme, rest) = match u.split_once("://") {
        Some((s, r)) => (s.to_string(), r),
        None => (String::new(), ""),
    };
    let netloc: String = rest.split(['/', '?', '#']).next().unwrap_or("").to_string();
    format!(
        "{}://{}/replay/playback",
        if scheme.is_empty() { "https".to_string() } else { scheme.to_lowercase() },
        if netloc.is_empty() { "127.0.0.1:2999".to_string() } else { netloc }
    )
}

pub const HELP: &str = "League's Replay API is off or the client isn't spectating. Click \"Turn on time control\", then restart the League spectator client.";

/// `ReplayClient`: this PC's League client, through the Replay API.
pub struct ReplayClient {
    pub url: String,
}

impl ReplayClient {
    pub fn new(api_url: &str) -> ReplayClient {
        ReplayClient { url: playback_url(api_url) }
    }

    fn call(&self, body: Option<Value>) -> Result<Value, String> {
        let r = match &body {
            None => net::get(net::local_agent(), &self.url, &[("Content-Type", "application/json")], 2.0),
            Some(b) => net::post(net::local_agent(), &self.url, b, 2.0),
        };
        match r {
            Ok(data) => net::loads_or_empty(&data).map_err(|e| e.to_string()),
            Err(NetErr::Http { code, .. }) => Err(if code == 403 || code == 404 { HELP.to_string() } else { format!("League answered {}", code) }),
            Err(e) => {
                let reason = e.reason();
                let text = reason.to_lowercase();
                if text.contains("timed out") {
                    return Err("League didn't answer. Restart the League client after turning on time control, and check it's spectating a game or playing a replay.".into());
                }
                Err(if text.contains("refused") || text.contains("10061") {
                    HELP.to_string()
                } else {
                    format!("Couldn't reach League's Replay API ({})", reason)
                })
            }
        }
    }

    /// {"time": seconds, "paused": bool, "speed": 1.0, ...}
    pub fn get(&self) -> Result<Value, String> {
        self.call(None)
    }

    pub fn seek(&self, seconds: f64) -> Result<Value, String> {
        self.call(Some(json!({"time": fnum(seconds.max(0.0))})))
    }
}

pub fn game_cfg_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for drive in ["C:", "D:", "E:"] {
        for base in [
            r"\Riot Games\League of Legends",
            r"\Program Files\Riot Games\League of Legends",
            r"\Program Files (x86)\Riot Games\League of Legends",
            r"\Games\League of Legends",
        ] {
            paths.push(PathBuf::from(format!("{}{}\\Config\\game.cfg", drive, base)));
        }
    }
    paths
}

fn read_lines(path: &Path) -> std::io::Result<Vec<String>> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_start_matches('\u{feff}');
    Ok(text.lines().map(str::to_string).collect())
}

/// `enable_replay_api(path)`: add EnableReplayApi=1 to League's game.cfg.
/// Returns the file changed (None if it was already on). The client must be
/// restarted afterwards.
pub fn enable_replay_api(path: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let found: Vec<PathBuf> = match path {
        Some(p) => vec![p.to_path_buf()],
        None => game_cfg_candidates().into_iter().filter(|p| p.is_file()).collect(),
    };
    if found.is_empty() {
        return Err("Couldn't find League's game.cfg (looked in the usual Riot Games folders). Add EnableReplayApi=1 under [General] in League of Legends\\Config\\game.cfg yourself.".into());
    }
    let mut changed = None;
    for cfg in found {
        let lines = read_lines(&cfg).map_err(|e| e.to_string())?;
        if lines.iter().any(|l| l.trim().to_lowercase() == "enablereplayapi=1") {
            continue;
        }
        let mut lines: Vec<String> = lines.into_iter().filter(|l| !l.trim().to_lowercase().starts_with("enablereplayapi=")).collect();
        match lines.iter().position(|l| l.trim().to_lowercase() == "[general]") {
            None => {
                lines.insert(0, "EnableReplayApi=1".into());
                lines.insert(0, "[General]".into());
            }
            Some(at) => lines.insert(at + 1, "EnableReplayApi=1".into()),
        }
        std::fs::write(&cfg, lines.join("\n") + "\n").map_err(|e| e.to_string())?;
        changed = Some(cfg);
    }
    Ok(changed)
}

/// `replay_api_enabled()`: is EnableReplayApi=1 in League's game.cfg? None
/// if it can't be found.
pub fn replay_api_enabled() -> Option<bool> {
    let found: Vec<PathBuf> = game_cfg_candidates().into_iter().filter(|p| p.is_file()).collect();
    if found.is_empty() {
        return None;
    }
    for cfg in found {
        if let Ok(lines) = read_lines(&cfg) {
            if lines.iter().any(|l| l.trim().to_lowercase() == "enablereplayapi=1") {
                return Some(true);
            }
        }
    }
    Some(false)
}

/// `fmt(seconds)`: "m:ss".
pub fn fmt(seconds: f64) -> String {
    let s = seconds as i64;
    format!("{}:{:02}", s.div_euclid(60), s.rem_euclid(60))
}

pub struct SyncState {
    /// GFX: the latest command
    pub command: Option<Value>,
    /// observer: the last command id dealt with
    seen: Option<Value>,
    /// observer: GFX clock minus this PC's clock
    offset: Option<f64>,
    best_rtt: Option<f64>,
    pub status: String,
    /// this PC's game: {"time", "paused"} or {"error"}
    pub local: Value,
    /// EnableReplayApi=1 in game.cfg (None: game.cfg not found)
    pub enabled: Option<bool>,
}

/// `MatchSync`: sync commands: held here on the GFX PC; followed from it on
/// an observer.
pub struct MatchSync {
    pub replay: ReplayClient,
    pub st: Mutex<SyncState>,
    log: Arc<Log>,
}

impl MatchSync {
    pub fn new(replay: ReplayClient, log: Arc<Log>) -> MatchSync {
        MatchSync {
            replay,
            st: Mutex::new(SyncState {
                command: None,
                seen: None,
                offset: None,
                best_rtt: None,
                status: String::new(),
                local: json!({}),
                enabled: None,
            }),
            log,
        }
    }

    pub fn status(&self) -> String {
        self.st.lock().status.clone()
    }

    pub fn set_status(&self, s: impl Into<String>) {
        self.st.lock().status = s.into();
    }

    pub fn enabled(&self) -> Option<bool> {
        self.st.lock().enabled
    }

    pub fn set_enabled(&self, e: Option<bool>) {
        self.st.lock().enabled = e;
    }

    pub fn local(&self) -> Value {
        self.st.lock().local.clone()
    }

    /// Reconnecting: don't replay old commands (`_seen = None`).
    pub fn forget_seen(&self) {
        self.st.lock().seen = None;
    }

    // --- GFX side ----------------------------------------------------------

    /// `issue(seconds, scope)`: a new command, applied to this PC's client at
    /// once: {"ok", "status"}.
    pub fn issue(&self, seconds: f64, scope: &str) -> Value {
        let seconds = seconds.max(0.0);
        {
            let mut st = self.st.lock();
            let n = py::int(st.command.as_ref().and_then(|c| c.get("id"))) + 1;
            st.command = Some(json!({"id": n, "time": fnum(seconds), "issued": fnum(now()), "scope": scope}));
        }
        // (Observers follow an "all" command even if this PC's game can't.)
        let what = if scope == "all" { "all clients" } else { "the GFX PC to the observer" };
        match self.replay.seek(seconds) {
            Ok(_) => {
                let status = format!("Synced to {}", fmt(seconds));
                self.set_status(status.clone());
                self.log.info(format!("Synced {}: {}", what, fmt(seconds)));
                json!({"ok": true, "status": status})
            }
            Err(e) => {
                let status = format!("This PC's game didn't sync: {}", e);
                self.set_status(status.clone());
                self.log.warn(format!("Synced {}: {}, but this PC's game didn't: {}", what, fmt(seconds), e));
                json!({"ok": false, "status": status})
            }
        }
    }

    pub fn public(&self) -> Value {
        json!({"now": fnum(now()), "command": self.st.lock().command})
    }

    // --- observer side -----------------------------------------------------

    /// `follow_once(get_json, base)`: one poll of the GFX PC; applies a new
    /// "all" command.
    pub fn follow_once(&self, base: &str) -> Result<(), String> {
        let t0 = now();
        let data = net::get_json(&format!("{}/api/sync", base), 2.0).map_err(|e| e.to_string())?;
        let t1 = now();
        let rtt = t1 - t0;
        // Keep the clock offset from the quickest poll (the least uncertain),
        // refreshed now and then.
        let offset = data.get("now").map(|v| py::float(Some(v))).unwrap_or(t1) - (t0 + t1) / 2.0;
        let cmd = {
            let mut st = self.st.lock();
            let best = st.best_rtt.filter(|b| *b != 0.0).unwrap_or(1.0);
            if st.offset.is_none() || rtt <= best * 1.2 {
                st.offset = Some(offset);
                st.best_rtt = Some(rtt);
            } else {
                st.best_rtt = st.best_rtt.map(|b| b * 1.01);
            }
            let cmd = data.get("command").filter(|c| truthy(c)).cloned();
            let Some(cmd) = cmd else {
                if !st.seen.as_ref().map(truthy).unwrap_or(false) {
                    st.seen = Some(json!(0));
                }
                return Ok(());
            };
            let id = cmd.get("id").cloned().unwrap_or(Value::Null);
            match &st.seen {
                None => {
                    // just connected: earlier commands aren't for us
                    st.seen = Some(id);
                    return Ok(());
                }
                Some(s) if crate::cams::py_eq(s, &id) => return Ok(()),
                _ => {}
            }
            st.seen = Some(id);
            if cmd.get("scope").and_then(Value::as_str) != Some("all") {
                return Ok(());
            }
            let elapsed = (now() + st.offset.unwrap_or(0.0)) - py::float(cmd.get("issued"));
            if elapsed > TOO_OLD {
                return Ok(());
            }
            (cmd, elapsed)
        };
        let (cmd, elapsed) = cmd;
        let r = self.replay.get().and_then(|state| {
            let t = py::float(cmd.get("time"));
            let target = if state.get("paused").map(truthy).unwrap_or(false) {
                t
            } else {
                let speed = state.get("speed").filter(|s| truthy(s)).map(|s| py::float(Some(s))).unwrap_or(1.0);
                t + elapsed.max(0.0) * speed
            };
            self.replay.seek(target)
        });
        let t = py::float(cmd.get("time"));
        match r {
            Ok(_) => {
                self.set_status(format!("Synced to {} with the GFX PC", fmt(t)));
                self.log.info(format!("Synced to {} with the GFX PC", fmt(t)));
            }
            Err(e) => {
                self.set_status(e.clone());
                self.log.warn(format!("Couldn't sync this PC's game: {}", e));
            }
        }
        Ok(())
    }

    /// `mine_plus(ahead)`: this PC's current time plus `ahead` seconds.
    pub fn mine_plus(&self, ahead: f64) -> Result<f64, String> {
        let state = self.replay.get()?;
        let paused = state.get("paused").map(truthy).unwrap_or(false);
        Ok(py::float(state.get("time")) + if paused { 0.0 } else { ahead })
    }

    /// The once-a-second part of `run_follower`: this PC's own game time, for
    /// the panels (they run it on between reads).
    pub fn check_local(&self) {
        let enabled = replay_api_enabled();
        let local = match self.replay.get() {
            Ok(st) => json!({"time": fnum(py::float(st.get("time"))), "paused": st.get("paused").map(truthy).unwrap_or(false),
                             "speed": fnum(st.get("speed").filter(|s| truthy(s)).map(|s| py::float(Some(s))).unwrap_or(1.0)),
                             "at": fnum(now())}),
            Err(e) => json!({"error": e}),
        };
        let mut st = self.st.lock();
        st.enabled = enabled;
        st.local = local;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // (test_matchtime.py; test_sync_all_and_sync_gfx is in tests/app.rs)
    #[test]
    fn playback_url_of_the_api() {
        assert_eq!(playback_url("https://127.0.0.1:2999/liveclientdata/allgamedata"), "https://127.0.0.1:2999/replay/playback");
    }

    #[test]
    fn enable_the_replay_api() {
        let d = tempfile::tempdir().unwrap();
        let cfg = d.path().join("game.cfg");
        std::fs::write(&cfg, "[General]\nWindowMode=2\n\n[HUD]\nShowTimestamps=0\n").unwrap();
        assert_eq!(enable_replay_api(Some(&cfg)).unwrap(), Some(cfg.clone()));
        let text = std::fs::read_to_string(&cfg).unwrap();
        assert!(text.contains("[General]\nEnableReplayApi=1\nWindowMode=2"), "{}", text);
        assert_eq!(enable_replay_api(Some(&cfg)).unwrap(), None); // already on
    }
}
