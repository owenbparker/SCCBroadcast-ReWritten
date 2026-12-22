//! Port of apps/lolhud/lolhud/draft.py: champion select (the draft), for the
//! /draft overlay.
//!
//! Read from the League client's own API (the "LCU") on a PC that is in the
//! lobby, a player's or a spectator's: GET /lol-champ-select/v1/session.
//! That PC is this one (the GFX PC), or an Observer Client that sends what it
//! reads here (POST /api/draft/ingest).
//!
//! Every change is kept with the moment it arrived, so the overlay can show
//! the draft as it was a set time ago (the spectator delay): bans and picks
//! then come up one by one at the same pace as they did in the client, and
//! the phase timer runs as it did.

use crate::net::{self, NetErr};
use crate::py::{self, fnum, round_n};
use base64::Engine as _;
use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::pyjson::{dumps, py_str, truthy};
use scc_core::util::now;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const POLL_EVERY: f64 = 0.5;
/// seconds of history kept (more than any delay)
pub const KEEP_FOR: f64 = 15.0 * 60.0;

// --- the League client ------------------------------------------------------

pub fn lockfile_candidates() -> Vec<String> {
    let mut paths = Vec::new();
    for drive in ["C:", "D:", "E:"] {
        for base in [
            r"\Riot Games\League of Legends",
            r"\Program Files\Riot Games\League of Legends",
            r"\Program Files (x86)\Riot Games\League of Legends",
            r"\Games\League of Legends",
        ] {
            paths.push(format!("{}{}\\lockfile", drive, base));
        }
    }
    paths
}

/// `_from_process()`: (port, password) from the running client's command
/// line (Windows).
#[cfg(windows)]
fn from_process() -> Option<(u16, String)> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "(Get-CimInstance Win32_Process -Filter \"name='LeagueClientUx.exe'\").CommandLine",
        ])
        .creation_flags(0x08000000)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let port = regex::Regex::new(r"--app-port=(\d+)").unwrap().captures(&text)?.get(1)?.as_str().parse().ok()?;
    let token = regex::Regex::new(r"--remoting-auth-token=([\w-]+)").unwrap().captures(&text)?.get(1)?.as_str().to_string();
    Some((port, token))
}

#[cfg(not(windows))]
fn from_process() -> Option<(u16, String)> {
    None
}

/// `find_client(extra_paths)`: (port, password) of the League client running
/// on this PC, or None.
pub fn find_client(extra_paths: &[PathBuf]) -> Option<(u16, String)> {
    let mut all: Vec<PathBuf> = extra_paths.to_vec();
    all.extend(lockfile_candidates().into_iter().map(PathBuf::from));
    for path in all {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        // name:pid:port:password:protocol
        let parts: Vec<&str> = text.trim().split(':').collect();
        if parts.len() >= 5 {
            if let Ok(port) = parts[2].trim().parse::<u16>() {
                return Some((port, parts[3].to_string()));
            }
        }
    }
    from_process()
}

/// `LcuClient`: the League client's API on this PC (its own certificate).
pub struct LcuClient {
    pub base: String,
    auth: String,
}

impl LcuClient {
    pub fn new(port: u16, password: &str) -> LcuClient {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("riot:{}", password));
        LcuClient { base: format!("https://127.0.0.1:{}", port), auth: format!("Basic {}", auth) }
    }

    /// The JSON at path, or None when there's nothing (404: not in champ select).
    pub fn get(&self, path: &str) -> Result<Option<Value>, NetErr> {
        let headers = [("Authorization", self.auth.as_str()), ("Accept", "application/json")];
        match net::get(net::local_agent(), &format!("{}{}", self.base, path), &headers, 3.0) {
            Ok(body) => {
                if body.is_empty() {
                    Ok(Some(Value::Null))
                } else {
                    net::loads(&body).map(Some)
                }
            }
            Err(NetErr::Http { code: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

// --- what the overlay draws -------------------------------------------------

/// `phase_name(actions)`: BAN PHASE 1 / PICK PHASE 1 / BAN PHASE 2 / PICK PHASE 2.
pub fn phase_name(actions: &[&Value]) -> &'static str {
    for (i, a) in actions.iter().enumerate() {
        if !a.get("completed").map(truthy).unwrap_or(false) {
            if a.get("type").and_then(Value::as_str) == Some("ban") {
                return if i <= 6 { "BAN PHASE 1" } else { "BAN PHASE 2" };
            }
            return if i <= 12 { "PICK PHASE 1" } else { "PICK PHASE 2" };
        }
    }
    ""
}

/// Python `==` between two JSON values (1 == 1.0 == True).
fn py_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    let n = |v: &Value| -> Option<f64> {
        match v {
            Value::Number(x) => x.as_f64(),
            Value::Bool(b) => Some(*b as i64 as f64),
            _ => None,
        }
    };
    match (a.unwrap_or(&Value::Null), b.unwrap_or(&Value::Null)) {
        (x, y) if n(x).is_some() && n(y).is_some() => n(x) == n(y),
        (x, y) => x == y,
    }
}

/// The key a summoner id has in a names map.
pub fn name_key(v: Option<&Value>) -> String {
    dumps(v.unwrap_or(&Value::Null))
}

fn arr<'a>(v: &'a Value, k: &str) -> Vec<&'a Value> {
    v.get(k).filter(|x| truthy(x)).and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default()
}

/// `convert_session(session, names, now)`: the LCU session -> {"phase",
/// "timer_left", "blue": {...}, "red": {...}}.
pub fn convert_session(session: &Value, names: &HashMap<String, String>, now_: Option<f64>) -> Value {
    let actions: Vec<&Value> = arr(session, "actions").into_iter().flat_map(|g| g.as_array().into_iter().flatten()).collect();
    let current = actions.iter().position(|a| !a.get("completed").map(truthy).unwrap_or(false));
    let cur = current.map(|i| actions[i]);
    let mine_n = arr(session, "myTeam").len();
    let cells: Vec<&Value> = arr(session, "myTeam").into_iter().chain(arr(session, "theirTeam")).collect();
    // Sides: a cell's "team" (1 blue, 2 red); without it, myTeam is blue.
    let mut blue_ids: Vec<Option<&Value>> = Vec::new();
    let mut red_ids: Vec<Option<&Value>> = Vec::new();
    let one = json!(1);
    let two = json!(2);
    for (i, cell) in cells.iter().enumerate() {
        let team = cell.get("team");
        let mine = i < mine_n;
        let is1 = py_eq(team, Some(&one));
        let is2 = py_eq(team, Some(&two));
        let id = cell.get("cellId");
        let target = if is1 || (!is1 && !is2 && mine) { &mut blue_ids } else { &mut red_ids };
        if !target.iter().any(|x| py_eq(*x, id)) {
            target.push(id);
        }
    }
    let mut out = Map::new();
    out.insert("phase".into(), json!(phase_name(&actions)));
    out.insert("active".into(), json!(true));
    for (side, ids) in [("blue", &blue_ids), ("red", &red_ids)] {
        let in_ids = |v: Option<&Value>| ids.iter().any(|x| py_eq(*x, v));
        let mut picks = Vec::new();
        let mut bans = Vec::new();
        let mut active = false;
        let mut mine: Vec<&Value> = cells.iter().copied().filter(|c| in_ids(c.get("cellId"))).collect();
        mine.sort_by(|a, b| {
            let k = |c: &Value| c.get("cellId").map(|v| py::float(Some(v))).unwrap_or(0.0);
            k(a).partial_cmp(&k(b)).unwrap_or(std::cmp::Ordering::Equal)
        });
        for cell in mine {
            let picking = cur
                .map(|c| c.get("type").and_then(Value::as_str) == Some("pick") && py_eq(c.get("actorCellId"), cell.get("cellId")))
                .unwrap_or(false);
            let mut champ = cell.get("championId").filter(|v| truthy(v)).cloned();
            if champ.is_none() && picking {
                champ = cur.and_then(|c| c.get("championId")).filter(|v| truthy(v)).cloned();
            }
            let name = names
                .get(&name_key(cell.get("summonerId")))
                .filter(|n| !n.is_empty())
                .cloned()
                .unwrap_or_else(|| py::s(cell.get("gameName")));
            picks.push(json!({"champion": py::int(champ.as_ref()), "active": picking,
                              "spell1": py::int(cell.get("spell1Id")), "spell2": py::int(cell.get("spell2Id")),
                              "name": name}));
            active = active || picking;
        }
        for (i, a) in actions.iter().enumerate() {
            if a.get("type").and_then(Value::as_str) != Some("ban") || !in_ids(a.get("actorCellId")) {
                continue;
            }
            let banning = Some(i) == current;
            let champ = if a.get("completed").map(truthy).unwrap_or(false) { py::int(a.get("championId")) } else { 0 };
            bans.push(json!({"champion": champ, "active": banning}));
            active = active || banning;
        }
        out.insert(side.into(), json!({"picks": picks, "bans": bans, "active": active}));
    }
    let timer = session.get("timer").filter(|t| truthy(t)).cloned().unwrap_or(json!({}));
    let mut left = py::float(timer.get("adjustedTimeLeftInPhase")) / 1000.0;
    if let Some(n) = now_ {
        if timer.get("internalNowInEpochMs").map(truthy).unwrap_or(false) {
            // A recording: count from when the session was taken.
            left -= (n - py::float(timer.get("internalNowInEpochMs")) / 1000.0).max(0.0);
        }
    }
    out.insert("timer_left".into(), fnum(left.max(0.0)));
    out.insert("timer_infinite".into(), json!(timer.get("isInfinite").map(truthy).unwrap_or(false)));
    out.insert("timer_total".into(), json!(py::round0(py::float(timer.get("totalTimeInPhase")) / 1000.0)));
    Value::Object(out)
}

fn strip(d: &Value) -> Value {
    let mut m = d.as_object().cloned().unwrap_or_default();
    m.shift_remove("timer_end");
    m.shift_remove("timer_left");
    Value::Object(m)
}

fn timer_end(d: &Value) -> f64 {
    d.get("timer_end").map(|v| py::float(Some(v))).unwrap_or(0.0)
}

/// `_same(a, b)`: equal apart from the timer's exact end (it shifts a little each read).
fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => strip(a) == strip(b) && (timer_end(a) - timer_end(b)).abs() < 1.5,
        _ => false,
    }
}

#[derive(Default)]
struct FeedInner {
    /// [(arrived at, draft or None (champ select over))]
    timeline: Vec<(f64, Option<Value>)>,
    /// "this PC" / "observer" / "demo"
    source: String,
    received_at: f64,
}

/// `DraftFeed`: the draft as it arrives, kept with the time it arrived, so
/// it can be shown as it was `delay` seconds ago.
#[derive(Default)]
pub struct DraftFeed {
    inner: Mutex<FeedInner>,
}

impl DraftFeed {
    pub fn new() -> DraftFeed {
        DraftFeed::default()
    }

    /// `push(draft, source, at)`: a new reading: a draft from
    /// convert_session(), or None when champ select isn't on.
    pub fn push(&self, draft: Option<&Value>, source: &str, at: Option<f64>) {
        let at = at.filter(|a| *a != 0.0).unwrap_or_else(now);
        let mut f = self.inner.lock();
        f.received_at = at;
        if !source.is_empty() {
            f.source = source.to_string();
        }
        let draft = draft.map(|d| {
            let mut d = d.clone();
            let end = at + py::float(d.get("timer_left"));
            if let Some(o) = d.as_object_mut() {
                o.insert("timer_end".into(), fnum(end));
            }
            d
        });
        let last = f.timeline.last().and_then(|(_, d)| d.as_ref());
        if same(last, draft.as_ref()) {
            return;
        }
        f.timeline.push((at, draft));
        while f.timeline.len() > 2 && f.timeline[1].0 < at - KEEP_FOR {
            f.timeline.remove(0);
        }
    }

    pub fn clear(&self) {
        self.inner.lock().timeline.clear();
    }

    /// `view(delay)`: what the overlay shows now: the draft as it was `delay`
    /// seconds ago, with "timer" (seconds left then), or {"active": False}.
    pub fn view(&self, delay: f64) -> Value {
        let shown_at = now() - delay.max(0.0);
        let draft = {
            let f = self.inner.lock();
            let mut draft = None;
            for (at, d) in &f.timeline {
                if *at > shown_at {
                    break;
                }
                draft = d.as_ref();
            }
            draft.filter(|d| truthy(d)).cloned()
        };
        let Some(mut out) = draft else { return json!({"active": false}) };
        // (Rounded up, as League counts down: 30 when a phase starts.)
        let timer = if out.get("timer_infinite").map(truthy).unwrap_or(false) {
            0
        } else {
            ((timer_end(&out) - shown_at - 0.05).ceil() as i64).max(0)
        };
        if let Some(o) = out.as_object_mut() {
            o.insert("timer".into(), json!(timer));
            o.shift_remove("timer_end");
            o.shift_remove("timer_left");
        }
        out
    }

    /// `latest()`: the newest draft read (champ select or not), or None.
    pub fn latest(&self) -> Option<Value> {
        let f = self.inner.lock();
        f.timeline.iter().rev().find_map(|(_, d)| d.clone())
    }

    /// The draft champ select is on now (the newest reading), or None.
    pub fn live(&self) -> Option<Value> {
        self.inner.lock().timeline.last().and_then(|(_, d)| d.clone())
    }

    /// `starts_in(delay)`: seconds until the live champ select goes on air
    /// (its start plus the delay), 0 once it's showing, None when there's none.
    pub fn starts_in(&self, delay: f64) -> Option<f64> {
        let start = {
            let f = self.inner.lock();
            match f.timeline.last() {
                None | Some((_, None)) => return None,
                _ => {}
            }
            let mut start = f.timeline.last().unwrap().0;
            for (at, d) in f.timeline.iter().rev() {
                if d.is_none() {
                    break;
                }
                start = *at;
            }
            start
        };
        Some((start + delay - now()).max(0.0))
    }

    /// `info(delay)`.
    pub fn info(&self, delay: f64) -> Value {
        let (live, source, received_at) = {
            let f = self.inner.lock();
            (f.timeline.last().and_then(|(_, d)| d.clone()), f.source.clone(), f.received_at)
        };
        let starts = self.starts_in(delay);
        let live_active = live.as_ref().map(truthy).unwrap_or(false);
        let live_phase = live.as_ref().and_then(|l| l.get("phase").cloned()).unwrap_or(json!(""));
        json!({"source": source,
               "age": if received_at != 0.0 { fnum(round_n(now() - received_at, 1)) } else { Value::Null },
               "live_active": live_active, "live_phase": live_phase,
               "shown_active": self.view(delay).get("active").map(truthy).unwrap_or(false), "delay": fnum(delay),
               "starts_in": starts.map(|s| fnum(round_n(s, 1))).unwrap_or(Value::Null)})
    }
}

pub type DraftSend = Box<dyn Fn(Option<Value>) + Send + Sync>;
pub type ExtraPaths = Box<dyn Fn() -> Vec<PathBuf> + Send + Sync>;

/// `DraftReader`: reads champ select on this PC's League client, twice a
/// second, and hands each reading to send(draft or None).
pub struct DraftReader {
    send: DraftSend,
    extra_paths: ExtraPaths,
    enabled: AtomicBool,
    pub status: Mutex<String>,
    running: Mutex<Option<Arc<AtomicBool>>>,
    log: Arc<Log>,
}

impl DraftReader {
    pub fn new(send: DraftSend, extra_paths: ExtraPaths, log: Arc<Log>) -> Arc<DraftReader> {
        Arc::new(DraftReader {
            send,
            extra_paths,
            enabled: AtomicBool::new(false),
            status: Mutex::new("off".into()),
            running: Mutex::new(None),
            log,
        })
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub fn status(&self) -> String {
        self.status.lock().clone()
    }

    pub fn set_status(&self, s: impl Into<String>) {
        *self.status.lock() = s.into();
    }

    pub fn set_enabled(self: &Arc<Self>, on: bool) {
        self.enabled.store(on, Ordering::SeqCst);
        let mut running = self.running.lock();
        if on {
            let alive = running.as_ref().map(|s| !s.load(Ordering::SeqCst)).unwrap_or(false);
            if !alive {
                let stop = Arc::new(AtomicBool::new(false));
                *running = Some(stop.clone());
                let me = Arc::downgrade(self);
                std::thread::Builder::new()
                    .name("lol-draft-reader".into())
                    .spawn(move || scc_core::guard::keep("lol-draft-reader", |m| scc_core::log::get("lolhud").error(m), || run(me.clone(), stop.clone())))
                    .expect("thread");
            }
        } else {
            if let Some(s) = running.take() {
                s.store(true, Ordering::SeqCst);
            }
            self.set_status("off");
        }
    }
}

fn run(me: std::sync::Weak<DraftReader>, stop: Arc<AtomicBool>) {
    let mut last_status: Option<String> = None;
    let mut client: Option<LcuClient> = None;
    let mut names: HashMap<String, String> = HashMap::new();
    while !stop.load(Ordering::SeqCst) {
        let Some(r) = me.upgrade() else { return };
        let step = (|| -> Result<(), (bool, String)> {
            if client.is_none() {
                let found = find_client(&(r.extra_paths)()).ok_or((true, "League client not found on this PC".to_string()))?;
                client = Some(LcuClient::new(found.0, &found.1));
            }
            let c = client.as_ref().unwrap();
            let session = c.get("/lol-champ-select/v1/session").map_err(|e| (false, e.to_string()))?;
            let draft = match session.filter(truthy) {
                Some(session) => {
                    for cell in arr(&session, "myTeam").into_iter().chain(arr(&session, "theirTeam")) {
                        let sid = cell.get("summonerId");
                        if sid.map(truthy).unwrap_or(false) && !names.contains_key(&name_key(sid)) {
                            let n = match c.get(&format!("/lol-summoner/v1/summoners/{}", py_str(sid.unwrap()))) {
                                Ok(s) => {
                                    let s = s.filter(truthy).unwrap_or(json!({}));
                                    let g = py::s(s.get("gameName"));
                                    if g.is_empty() {
                                        py::s(s.get("displayName"))
                                    } else {
                                        g
                                    }
                                }
                                Err(_) => String::new(),
                            };
                            names.insert(name_key(sid), n);
                        }
                    }
                    let draft = convert_session(&session, &names, None);
                    let phase = draft["phase"].as_str().unwrap_or("").to_string();
                    r.set_status(format!("Champ select: {}", if phase.is_empty() { "finishing" } else { &phase }));
                    Some(draft)
                }
                None => {
                    names.clear();
                    r.set_status("Connected to the League client (not in champ select)");
                    None
                }
            };
            (r.send)(draft);
            Ok(())
        })();
        if let Err((connection, e)) = step {
            client = None; // (the client restarted: find it again)
            r.set_status(if connection { e } else { format!("Couldn't read champ select: {}", e) });
        }
        let status = r.status();
        if Some(&status) != last_status.as_ref() {
            let level = if status.contains("Couldn't") || status.contains("not found") { "warn" } else { "info" };
            r.log.log(format!("Draft: {}", status), level);
            last_status = Some(status);
        }
        drop(r);
        let wait = if client.is_some() { POLL_EVERY } else { 3.0 };
        sleep_unless(&stop, wait);
    }
}

/// `stop.wait(secs)`: sleeps in short steps; true when stopped.
pub fn sleep_unless(stop: &AtomicBool, secs: f64) -> bool {
    let end = std::time::Instant::now() + Duration::from_secs_f64(secs.max(0.0));
    loop {
        if stop.load(Ordering::SeqCst) {
            return true;
        }
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return false;
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
}

/// An ISO time ("2023-01-01T12:00:00.123Z") as a Unix time.
pub fn iso_time(t: &str) -> Option<f64> {
    let t = t.replace('Z', "+00:00");
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(&t) {
        return Some(d.timestamp_micros() as f64 / 1e6);
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(n) = chrono::NaiveDateTime::parse_from_str(&t, fmt) {
            use chrono::TimeZone;
            return chrono::Local.from_local_datetime(&n).earliest().map(|d| d.timestamp_micros() as f64 / 1e6);
        }
    }
    None
}

/// `play_recording(path, send, stop, speed)`: replay a recorded champ select
/// (lol-pick-ban-ui's format: dataPoints of {time, isChampSelectActive,
/// session}) at its own pace.
pub fn play_recording(path: &Path, send: &dyn Fn(Option<Value>), stop: &AtomicBool, speed: f64) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let data = scc_core::pyjson::loads(&text).map_err(|e| e.to_string())?;
    let mut names = HashMap::new();
    for s in data.get("summoners").and_then(Value::as_array).into_iter().flatten() {
        names.insert(name_key(s.get("summonerId")), s.get("displayName").map(py_str).unwrap_or_default());
    }
    let points = arr(&data, "dataPoints");
    if points.is_empty() {
        return Ok(());
    }
    let t = |p: &Value| iso_time(p.get("time").and_then(Value::as_str).unwrap_or("")).unwrap_or(0.0);
    let (start, began) = (t(points[0]), now());
    for p in points {
        let wait = (t(p) - start) / speed - (now() - began);
        if wait > 0.0 && sleep_unless(stop, wait) {
            return Ok(());
        }
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let active = p.get("isChampSelectActive").map(truthy).unwrap_or(false);
        match p.get("session").filter(|s| truthy(s)) {
            Some(s) if active => send(Some(convert_session(s, &names, Some(t(p))))),
            _ => send(None),
        }
    }
    sleep_unless(stop, 8.0);
    if !stop.load(Ordering::SeqCst) {
        send(None);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo() -> PathBuf {
        crate::config::web_dir().join("draft/demo-draft.json")
    }

    fn demo_points() -> Vec<Value> {
        let v = scc_core::pyjson::loads(&std::fs::read_to_string(demo()).unwrap()).unwrap();
        v["dataPoints"].as_array().unwrap().iter().filter(|p| p.get("session").map(truthy).unwrap_or(false)).cloned().collect()
    }

    fn conv(s: &Value) -> Value {
        convert_session(s, &HashMap::new(), None)
    }

    // (test_draft.py ConvertTests)
    #[test]
    fn session_to_draft() {
        let points = demo_points();
        let first = conv(&points[5]["session"]);
        assert_eq!(first["phase"], "BAN PHASE 1");
        let bans: Vec<Value> = first["blue"]["bans"].as_array().unwrap().iter().map(|b| b["champion"].clone()).take(2).collect();
        assert_eq!(bans, [json!(266), json!(119)]);
        assert_eq!(first["blue"]["picks"].as_array().unwrap().len(), 5);
        let last = conv(&points.last().unwrap()["session"]);
        assert_eq!(last["blue"]["bans"].as_array().unwrap().len(), 5);
        assert_eq!(last["red"]["bans"].as_array().unwrap().len(), 5);
        for side in ["blue", "red"] {
            assert!(last[side]["picks"].as_array().unwrap().iter().all(|p| truthy(&p["champion"])));
        }
        assert!(!(truthy(&last["blue"]["active"]) || truthy(&last["red"]["active"])));
    }

    #[test]
    fn the_team_picking_is_active() {
        for p in demo_points() {
            let d = conv(&p["session"]);
            if d["phase"].as_str().unwrap_or("").starts_with("PICK") {
                let actives = ["blue", "red"].iter().flat_map(|s| d[*s]["picks"].as_array().unwrap().iter()).filter(|x| truthy(&x["active"])).count();
                assert_eq!(actives, 1);
                return;
            }
        }
        panic!("no pick phase in the demo");
    }

    // (test_draft.py DelayTests)
    #[test]
    fn shown_as_it_was_delay_ago() {
        let feed = DraftFeed::new();
        let t = now();
        let a = json!({"phase": "BAN PHASE 1", "timer_left": 30, "blue": {"bans": [1]}, "red": {}, "active": true});
        let b = json!({"phase": "BAN PHASE 2", "timer_left": 30, "blue": {"bans": [1, 2]}, "red": {}, "active": true});
        feed.push(Some(&a), "", Some(t - 20.0));
        feed.push(Some(&b), "", Some(t - 8.0));
        assert_eq!(feed.view(10.0)["phase"], "BAN PHASE 1");
        assert_eq!(feed.view(10.0)["timer"], 20); // its timer as it was then
        assert_eq!(feed.view(0.0)["phase"], "BAN PHASE 2");
        assert!(!truthy(&feed.view(30.0)["active"])); // nothing yet, that far back
        feed.push(None, "", Some(t - 1.0)); // champ select over
        assert!(!truthy(&feed.view(0.0)["active"]));
        assert_eq!(feed.view(5.0)["phase"], "BAN PHASE 2");
    }

    #[test]
    fn time_until_bans() {
        let feed = DraftFeed::new();
        assert!(feed.starts_in(150.0).is_none());
        let t = now();
        feed.push(Some(&json!({"phase": "BAN PHASE 1", "timer_left": 30, "blue": {}, "red": {}})), "", Some(t - 40.0));
        feed.push(Some(&json!({"phase": "BAN PHASE 1", "timer_left": 20, "blue": {"bans": [1]}, "red": {}})), "", Some(t - 30.0));
        assert!((feed.starts_in(150.0).unwrap() - 110.0).abs() <= 1.0); // from when champ select began
        assert_eq!(feed.starts_in(20.0), Some(0.0)); // already on air
        feed.push(None, "", None);
        assert!(feed.starts_in(150.0).is_none());
    }

    #[test]
    fn view_is_a_copy() {
        let feed = DraftFeed::new();
        feed.push(Some(&json!({"phase": "X", "timer_left": 5, "blue": {"picks": [{"champion": 1}]}, "red": {}})), "", None);
        let mut v = feed.view(0.0);
        v["blue"]["picks"][0]["champion"] = json!({"name": "changed"});
        assert_eq!(feed.view(0.0)["blue"]["picks"][0]["champion"], 1);
    }

    #[test]
    fn recording_replays_at_its_pace() {
        let got = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (g, s) = (got.clone(), stop.clone());
        let t = std::thread::spawn(move || {
            play_recording(&demo(), &|d| g.lock().push(d), &s, 60.0).unwrap();
        });
        std::thread::sleep(std::time::Duration::from_millis(2500));
        stop.store(true, Ordering::SeqCst);
        t.join().unwrap();
        let drafts: Vec<Value> = got.lock().iter().flatten().cloned().collect();
        assert!(drafts.len() > 5);
        let phases: Vec<&str> = drafts.iter().map(|d| d["phase"].as_str().unwrap()).collect();
        assert_eq!(phases[0], "BAN PHASE 1");
        assert!(phases.contains(&"PICK PHASE 1"));
    }

    // (test_draft.py ClientTests)
    #[test]
    fn lockfile() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("lockfile");
        std::fs::write(&p, "LeagueClient:1234:50123:s3cret:https").unwrap();
        assert_eq!(find_client(&[p]), Some((50123, "s3cret".to_string())));
    }
}
