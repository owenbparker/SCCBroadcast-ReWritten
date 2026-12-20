//! Port of apps/rlhud/rlhud/csvexport.py: Rocket League stats to CSV, by
//! itself, as the game sends them (owen, 2026-12-16).
//!
//! Nothing to press: while the HUD reads a match (Stats API on this PC, or an
//! observer PC sending it here) these files in the CSV folder stay up to date:
//!
//! - `Live - players.csv`: the match being played now, one row per player,
//!   rewritten a few times a second.
//! - `Matches/<date> <time> <Blue> vs <Orange>.csv`: the same rows for that
//!   one match, kept up to date during it and marked Final when it ends.
//! - `All players.csv`: one row per player per finished match (appended).
//! - `All matches.csv`: one row per finished match (appended).
//! - `All goals.csv`: one row per goal, written the moment it's scored.
//!
//! Data is never lost: the "All" files are only ever added to; a match's own
//! file is only rewritten with the same rows or more; players who leave keep
//! their last stats; and what's been written is remembered (`csv-export.json`
//! in the HUD's data folder, the same file the Python app writes, so either
//! app carries on the other's files), so a HUD restart in the middle of a
//! match carries on in the same file and a finished match is never added
//! twice. A file open in Excel (which locks it) is written again as soon as
//! it's closed; nothing is dropped. The demo match is never written (the HUD
//! doesn't feed it here).
//!
//! The HUD gives [`CsvExport`] its settings (`config.get()`), its log and a
//! clock as closures, and each Stats API message with a [`View`] of its
//! GameState after it took the message.

use parking_lot::Mutex;
use scc_core::pyjson::{dumps, py_float, py_str, truthy};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

pub const LIVE_FILE: &str = "Live - players.csv";
pub const ALL_PLAYERS: &str = "All players.csv";
pub const ALL_MATCHES: &str = "All matches.csv";
pub const ALL_GOALS: &str = "All goals.csv";
pub const MATCH_DIR: &str = "Matches";
/// seconds between rewrites of the live files (as the game sends, 4 a second at most)
pub const WRITE_EVERY: f64 = 0.25;
/// seconds between tries at a file another program has open
pub const RETRY_EVERY: f64 = 3.0;
/// matches remembered in csv-export.json
pub const KEEP_MATCHES: usize = 200;
const BOM: &str = "\u{feff}";
pub const SIDES: [&str; 2] = ["Blue", "Orange"];

pub const PLAYER_COLUMNS: &[&str] = &[
    "Match ID", "Date", "Start time", "Status", "Arena", "Event", "Stage",
    "Blue team", "Orange team", "Blue goals", "Orange goals",
    "Side", "Team", "Player", "Platform ID",
    "Score", "Goals", "Assists", "Saves", "Shots", "Shooting %", "Touches", "Demos",
    "Result", "Left early", "Updated",
];
pub const MATCH_COLUMNS: &[&str] = &[
    "Match ID", "Date", "Start time", "End time", "Status", "Arena", "Event", "Stage", "Best of",
    "Blue team", "Orange team", "Blue goals", "Orange goals", "Winner", "Overtime",
    "Blue shots", "Orange shots", "Blue saves", "Orange saves", "Blue demos", "Orange demos",
];
pub const GOAL_COLUMNS: &[&str] = &[
    "Match ID", "Date", "Time", "Arena", "Blue team", "Orange team", "Goal #",
    "Side", "Team", "Scorer", "Assist", "Goal speed (km/h)", "Clock", "Overtime",
    "Blue goals", "Orange goals",
];
const COUNTED: [&str; 7] = ["Score", "Goals", "Assists", "Saves", "Shots", "Touches", "Demos"];

pub type Row = Map<String, Value>;

/// What `feed` reads of the HUD's GameState (after it took the message):
/// its attributes of the same names.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub match_guid: String,
    /// GameState.players (each {"name", "id", "team", "score", "goals", ...,"left"})
    pub players: Vec<Value>,
    /// GameState.teams ([{"name", "score", "color"}, ...])
    pub teams: Vec<Value>,
    pub arena: Value,
    pub overtime: bool,
    pub clock: Value,
    pub winner: Value,
    pub phase: String,
    /// GameState.goal (the last goal, or Null)
    pub goal: Value,
}

/// `time.strftime(fmt, time.localtime(t))`.
pub fn strftime_at(fmt: &str, t: f64) -> String {
    use chrono::TimeZone;
    let secs = t.floor() as i64;
    match chrono::Local.timestamp_opt(secs, 0) {
        chrono::LocalResult::Single(d) | chrono::LocalResult::Ambiguous(d, _) => d.format(fmt).to_string(),
        chrono::LocalResult::None => String::new(),
    }
}

/// `os.path.join(a, b)` as text.
fn join(a: &str, b: &str) -> String {
    Path::new(a).join(b).to_string_lossy().into_owned()
}

/// `_safe(text)`: a file-name-safe piece of text.
pub fn safe(text: &Value, limit: usize) -> String {
    let t = if truthy(text) { py_str(text) } else { String::new() };
    let t: String = t
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && (*c as u32) > 0x1f)
        .collect();
    let t: String = t.trim_matches(|c| c == ' ' || c == '.').chars().take(limit).collect();
    if t.is_empty() {
        "Team".into()
    } else {
        t
    }
}

/// Python `int(x)` of a JSON value (None where Python raises).
pub fn py_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::Bool(b) => Some(*b as i64),
        Value::String(s) => s.trim().replace('_', "").parse::<i64>().ok(),
        _ => None,
    }
}

/// `int(x or 0)`.
fn int0(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(x) if truthy(x) => py_int(x),
        _ => Some(0),
    }
}

fn int_error(v: &Value) -> String {
    match v {
        Value::String(s) => format!("invalid literal for int() with base 10: '{}'", s),
        other => format!("int() argument must be a string, a bytes-like object or a real number, not '{}'", type_name(other)),
    }
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `_clock(seconds, overtime)`.
pub fn clock(seconds: &Value, overtime: bool) -> String {
    let s = int0(Some(seconds)).unwrap_or(0).max(0);
    format!("{}{}:{:02}", if overtime { "+" } else { "" }, s / 60, s % 60)
}

/// `round(100 * goals / shots, 1) if shots else 0`.
fn shooting(goals: i64, shots: i64) -> Value {
    if shots == 0 {
        return json!(0);
    }
    let x = 100.0 * goals as f64 / shots as f64;
    let r = format!("{:.1}", x).parse::<f64>().unwrap_or(x);
    serde_json::Number::from_f64(r).map(Value::Number).unwrap_or(Value::Null)
}

/// A cell as `csv.writer` writes it: `str(value)`, None empty, quoted when needed.
fn cell(v: Option<&Value>) -> String {
    let text = match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) if n.is_f64() => py_float(n.as_f64().unwrap_or(0.0)),
        Some(other) => py_str(other),
    };
    quote(&text)
}

fn quote(text: &str) -> String {
    if text.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

/// `_csv_text(columns, rows)`: header and rows, "\r\n" line ends.
pub fn csv_text(columns: &[&str], rows: &[Row]) -> String {
    let mut out = String::new();
    out += &columns.iter().map(|c| quote(c)).collect::<Vec<_>>().join(",");
    out += "\r\n";
    for r in rows {
        out += &columns.iter().map(|c| cell(r.get(*c))).collect::<Vec<_>>().join(",");
        out += "\r\n";
    }
    out
}

/// The first record of a CSV text, as `next(csv.reader(f), [])` reads it.
pub fn first_record(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    if text.is_empty() {
        return out;
    }
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => quoted = true,
            ',' => out.push(std::mem::take(&mut field)),
            '\r' | '\n' => break,
            other => field.push(other),
        }
    }
    out.push(field);
    out
}

/// `default_folder(data_dir)`: Documents\SCC Rocket League stats in the
/// installed app (when there's a Documents folder), else stats-csv in the
/// HUD's data folder.
pub fn default_folder(data_dir: &Path) -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    if let Some(home) = home {
        let docs = home.join("Documents");
        if std::env::var_os("SCCBE_DATA").map(|v| !v.is_empty()).unwrap_or(false) && docs.is_dir() {
            return docs.join("SCC Rocket League stats");
        }
    }
    data_dir.join("stats-csv")
}

/// An OSError's `strerror` (the OS's words, without Rust's "(os error N)").
pub fn strerror(e: &std::io::Error) -> String {
    let full = e.to_string();
    match full.find(" (os error") {
        Some(i) => full[..i].to_string(),
        None => full,
    }
}

/// `str(OSError)`: "[Errno 13] Permission denied: 'path'".
fn oserror(e: &std::io::Error, path: &Path) -> String {
    match e.raw_os_error() {
        #[cfg(windows)]
        Some(n) => format!("[WinError {}] {}: '{}'", n, strerror(e), path.display()),
        #[cfg(not(windows))]
        Some(n) => format!("[Errno {}] {}: '{}'", n, strerror(e), path.display()),
        None => strerror(e),
    }
}

pub type CfgFn = Box<dyn Fn() -> Value + Send + Sync>;
pub type LogFn = Box<dyn Fn(&str, &str) + Send + Sync>;
pub type ClockFn = Box<dyn Fn() -> f64 + Send + Sync>;

struct Inner {
    /// {"matches": {guid: {...}}, "order": [guid, ...]}
    saved: Value,
    /// the match being written (its guid in saved.matches)
    current: Option<String>,
    dirty: bool,
    last_write: f64,
    /// file -> text not yet written (locked by Excel), in Python dict order
    pending: Vec<(String, String)>,
    /// (file, columns, rows) not yet added
    appends: Vec<(&'static str, &'static [&'static str], Vec<Row>)>,
    warned: BTreeSet<String>,
    last_error: String,
    last_written: f64,
    files_written: u64,
    timer: bool,
    retry_timer: bool,
    /// a match the game sends no MatchGuid for (offline)
    local_guid: String,
}

struct Shared {
    config: CfgFn,
    log: LogFn,
    now: ClockFn,
    data_dir: PathBuf,
    state_path: PathBuf,
    inner: Mutex<Inner>,
}

/// `CsvExport(config, data_dir, log, clock)`.
pub struct CsvExport {
    sh: Arc<Shared>,
}

fn set_pending(p: &mut Vec<(String, String)>, rel: &str, text: String) {
    match p.iter_mut().find(|(k, _)| k == rel) {
        Some(e) => e.1 = text,
        None => p.push((rel.to_string(), text)),
    }
}

impl CsvExport {
    /// `config`: the HUD's settings (`config.get()`), `log(message, level)`,
    /// `clock`: `time.time()` (a test's own clock).
    pub fn new(config: CfgFn, data_dir: &Path, log: LogFn, clock: Option<ClockFn>) -> CsvExport {
        let state_path = data_dir.join("csv-export.json");
        let saved = load(&state_path);
        CsvExport {
            sh: Arc::new(Shared {
                config,
                log,
                now: clock.unwrap_or_else(|| Box::new(scc_core::util::now)),
                data_dir: data_dir.to_path_buf(),
                state_path,
                inner: Mutex::new(Inner {
                    saved,
                    current: None,
                    dirty: false,
                    last_write: 0.0,
                    pending: Vec::new(),
                    appends: Vec::new(),
                    warned: BTreeSet::new(),
                    last_error: String::new(),
                    last_written: 0.0,
                    files_written: 0,
                    timer: false,
                    retry_timer: false,
                    local_guid: String::new(),
                }),
            }),
        }
    }

    /// `settings()`: {"on", "folder"}.
    pub fn settings(&self) -> (bool, PathBuf) {
        self.sh.settings()
    }

    pub fn is_on(&self) -> bool {
        self.sh.settings().0
    }

    pub fn folder(&self) -> PathBuf {
        self.sh.settings().1
    }

    /// `info()`: for the control panel.
    pub fn info(&self) -> Value {
        let (on, folder) = self.sh.settings();
        let now = (self.sh.now)();
        let i = self.sh.inner.lock();
        let mut waiting: Vec<&String> = i.pending.iter().map(|(k, _)| k).collect();
        waiting.sort();
        let m = i.current.as_ref().and_then(|g| i.saved["matches"].get(g));
        let age = if i.last_written != 0.0 {
            let x = now - i.last_written;
            json!(format!("{:.1}", x).parse::<f64>().unwrap_or(x))
        } else {
            Value::Null
        };
        json!({"on": on, "folder": folder.to_string_lossy(), "default": default_folder(&self.sh.data_dir).to_string_lossy(),
               "last_written": i.last_written, "age": age, "files": i.files_written, "error": i.last_error,
               "waiting": waiting,
               "match": m.map(|m| join(MATCH_DIR, &py_str(&m["file"]))).unwrap_or_default(),
               "status": m.map(|m| m["status"].clone()).unwrap_or(json!(""))})
    }

    /// `feed(event, data, state)`: one Stats API message, after GameState
    /// took it. `view` is asked for only when the export is on.
    pub fn feed(&self, event: &str, data: &Value, view: impl FnOnce() -> View) -> Result<(), String> {
        if !self.is_on() {
            return Ok(());
        }
        static EMPTY: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        let data = if data.is_object() { data } else { EMPTY.get_or_init(|| json!({})) };
        let state = view();
        let sh = &self.sh;
        let mut i = sh.inner.lock();
        let cfg = (sh.config)();
        if event == "MatchCreated" {
            i.local_guid = String::new();
        }
        let mut guid = if !state.match_guid.is_empty() {
            state.match_guid.clone()
        } else {
            match data.get("MatchGuid") {
                Some(g) if truthy(g) => py_str(g),
                _ => String::new(),
            }
        };
        if guid.is_empty() && event == "UpdateState" && !state.players.is_empty() {
            // (no MatchGuid from the game, offline: one made up here, until the next match)
            if i.local_guid.is_empty() {
                i.local_guid = format!("local-{}", strftime_at("%Y%m%d-%H%M%S", (sh.now)()));
            }
            guid = i.local_guid.clone();
        }
        if event == "UpdateState" && !guid.is_empty() {
            sh.open(&mut i, &guid, &state, &cfg);
            if sh.update(&mut i, &state, &cfg)? {
                i.dirty = true;
            }
        }
        if i.current.is_none() {
            return Ok(());
        }
        let status = sh.cur(&i).map(|m| py_str(&m["status"])).unwrap_or_default();
        if event == "GoalScored" {
            sh.goal(&mut i, data, &state, &cfg);
        } else if event == "MatchEnded" || (event == "UpdateState" && (state.phase == "ended" || state.phase == "podium") && !state.winner.is_null()) {
            sh.finish(&mut i, &state, &cfg, "Final")?;
        } else if event == "MatchDestroyed" && status == "Live" {
            // (the lobby closed before the end: kept, as not finished, when anyone did anything)
            let anyone = sh
                .cur(&i)
                .and_then(|m| m["players"].as_object())
                .map(|ps| ps.values().any(|p| truthy(p.get("Score").unwrap_or(&Value::Null)) || truthy(p.get("Touches").unwrap_or(&Value::Null))))
                .unwrap_or(false);
            if anyone {
                sh.finish(&mut i, &state, &cfg, "Not finished")?;
            }
        }
        Shared::flush(sh, &mut i);
        Ok(())
    }

    /// `forget_match()`: the control panel's Clear stats: the next numbers
    /// start a new live file (written ones stay).
    pub fn forget_match(&self) {
        self.sh.inner.lock().current = None;
    }

    /// `_retry()` (the timer's work, also for tests).
    pub fn retry(&self) {
        Shared::retry(&self.sh);
    }

    /// Whether a write is waiting on its quarter-second timer.
    pub fn timer_pending(&self) -> bool {
        self.sh.inner.lock().timer
    }
}

/// `_load()`: what was remembered (a broken file: nothing).
fn load(path: &Path) -> Value {
    if let Ok(text) = std::fs::read_to_string(path) {
        if let Ok(Value::Object(mut data)) = scc_core::pyjson::loads(text.trim_start_matches(BOM)) {
            if let Some(Value::Object(matches)) = data.get("matches") {
                if !data.contains_key("order") {
                    let order: Vec<Value> = matches.keys().map(|k| json!(k)).collect();
                    data.insert("order".into(), Value::Array(order));
                }
                return Value::Object(data);
            }
        }
    }
    json!({"matches": {}, "order": []})
}

impl Shared {
    fn settings(&self) -> (bool, PathBuf) {
        let cfg = (self.config)();
        let s = match cfg.get("csv_export") {
            Some(v) if truthy(v) => v.clone(),
            _ => json!({}),
        };
        let on = s.get("on") != Some(&Value::Bool(false));
        let folder = match s.get("folder") {
            Some(f) if truthy(f) => py_str(f).trim().to_string(),
            _ => String::new(),
        };
        let folder = if folder.is_empty() { default_folder(&self.data_dir) } else { PathBuf::from(folder) };
        (on, folder)
    }

    fn cur<'a>(&self, i: &'a Inner) -> Option<&'a Value> {
        i.current.as_ref().and_then(|g| i.saved["matches"].get(g))
    }

    fn cur_mut<'a>(&self, i: &'a mut Inner) -> Option<&'a mut Value> {
        let g = i.current.clone()?;
        i.saved.get_mut("matches").and_then(|m| m.get_mut(&g))
    }

    fn warn(&self, i: &mut Inner, key: &str, msg: String) {
        i.last_error = msg.clone();
        if i.warned.insert(key.to_string()) {
            (self.log)(&msg, "warn");
        }
    }

    fn ok(&self, i: &mut Inner, rel: &str) {
        i.last_written = (self.now)();
        i.files_written += 1;
        i.warned.remove(rel);
        if i.warned.iter().all(|k| k == "state") {
            i.last_error = String::new();
        }
    }

    /// `_store()`: csv-export.json (the last KEEP_MATCHES matches).
    fn store(&self, i: &mut Inner) {
        let order: Vec<Value> = i.saved["order"].as_array().cloned().unwrap_or_default();
        if order.len() > KEEP_MATCHES {
            let cut = order.len() - KEEP_MATCHES;
            if let Some(m) = i.saved.get_mut("matches").and_then(Value::as_object_mut) {
                for g in &order[..cut] {
                    m.shift_remove(&py_str(g));
                }
            }
            i.saved["order"] = Value::Array(order[cut..].to_vec());
        }
        let r = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(&self.data_dir)?;
            let mut tmp = self.state_path.as_os_str().to_owned();
            tmp.push(".tmp");
            let tmp = PathBuf::from(tmp);
            std::fs::write(&tmp, dumps(&i.saved))?;
            std::fs::rename(&tmp, &self.state_path)
        })();
        if let Err(e) = r {
            self.warn(i, "state", format!("Couldn't remember the CSV export ({})", oserror(&e, &self.state_path)));
        }
    }

    fn team_names(&self, state: &View, cfg: &Value) -> [Value; 2] {
        let mut names = [Value::Null, Value::Null];
        for (i, side) in ["left", "right"].iter().enumerate() {
            let t = cfg.get(*side).filter(|t| truthy(t));
            let own = t.and_then(|t| t.get("name")).filter(|n| truthy(n));
            let game = state.teams.get(i).and_then(|t| t.get("name")).filter(|n| truthy(n));
            names[i] = own.or(game).cloned().unwrap_or_else(|| json!(SIDES[i]));
        }
        names
    }

    fn open(&self, i: &mut Inner, guid: &str, state: &View, cfg: &Value) {
        let exists = i.saved["matches"].get(guid).is_some();
        if !exists {
            let now = (self.now)();
            let [blue, orange] = self.team_names(state, cfg);
            let name = format!("{} {} vs {}", strftime_at("%Y-%m-%d %H%M", now), safe(&blue, 40), safe(&orange, 40));
            let existing: BTreeSet<String> =
                i.saved["matches"].as_object().map(|m| m.values().map(|e| py_str(&e["file"])).collect()).unwrap_or_default();
            let folder = self.settings().1;
            let (mut file, mut n) = (format!("{}.csv", name), 2);
            while existing.contains(&file) || folder.join(MATCH_DIR).join(&file).exists() {
                file = format!("{} ({}).csv", name, n);
                n += 1;
            }
            let m = json!({"guid": guid, "file": file, "started": now, "ended": null, "status": "Live",
                           "date": strftime_at("%Y-%m-%d", now), "time": strftime_at("%H:%M:%S", now),
                           "players": {}, "goals": 0, "totals_written": false});
            if !i.saved["matches"].is_object() {
                i.saved["matches"] = json!({});
            }
            i.saved["matches"].as_object_mut().unwrap().insert(guid.to_string(), m);
            match i.saved.get_mut("order").and_then(Value::as_array_mut) {
                Some(o) => o.push(json!(guid)),
                None => i.saved["order"] = json!([guid]),
            }
            self.store(i);
            (self.log)(&format!("Stats to CSV: new match, writing \"{}\"", join(MATCH_DIR, &file)), "info");
        } else if i.current.as_deref() != Some(guid) && i.current.is_none() {
            let file = py_str(&i.saved["matches"][guid]["file"]);
            (self.log)(&format!("Stats to CSV: carrying on \"{}\"", join(MATCH_DIR, &file)), "info");
        }
        i.current = Some(guid.to_string());
    }

    /// `_update(state, cfg)`: the match's numbers from the GameState; true when anything changed.
    fn update(&self, i: &mut Inner, state: &View, cfg: &Value) -> Result<bool, String> {
        let now = (self.now)();
        let [blue, orange] = self.team_names(state, cfg);
        let Some(m) = self.cur_mut(i) else { return Ok(false) };
        if m["status"] != "Live" {
            return Ok(false);
        }
        let before = (m.get("head").cloned().unwrap_or(Value::Null), m["players"].clone());
        let or_blank = |v: Option<&Value>| match v {
            Some(x) if truthy(x) => x.clone(),
            _ => json!(""),
        };
        let score = |t: Option<&Value>| t.map(|t| t.get("score").cloned().unwrap_or(json!(0))).unwrap_or(json!(0));
        let head = json!({"Arena": state.arena, "Event": or_blank(cfg.get("event")), "Stage": or_blank(cfg.get("stage")),
                          "Blue team": blue, "Orange team": orange,
                          "Blue goals": score(state.teams.first()), "Orange goals": score(state.teams.get(1)),
                          "Best of": or_blank(cfg.get("best_of")), "Overtime": if state.overtime { "Yes" } else { "No" }});
        m["head"] = head;
        if !m["players"].is_object() {
            m["players"] = json!({});
        }
        let mut here = BTreeSet::new();
        for p in &state.players {
            let team = match p.get("team").and_then(|t| py_int_strict(t)) {
                Some(t @ (0 | 1)) => t as usize,
                _ => continue,
            };
            let who = p.get("id").filter(|v| truthy(v)).or(p.get("name")).cloned().unwrap_or(Value::Null);
            let key = format!("{}:{}", team, if who.is_null() { "None".into() } else { py_str(&who) });
            let shots_v = p.get("shots").cloned().unwrap_or(Value::Null);
            let goals_v = p.get("goals").cloned().unwrap_or(Value::Null);
            let shots = int0(Some(&shots_v)).ok_or_else(|| int_error(&shots_v))?;
            let goals = int0(Some(&goals_v)).ok_or_else(|| int_error(&goals_v))?;
            let old = m["players"].get(&key).cloned().unwrap_or(json!({}));
            let g = |k: &str, d: Value| p.get(k).cloned().unwrap_or(d);
            let name = match p.get("name") {
                Some(n) if truthy(n) => n.clone(),
                _ => old.get("Player").cloned().unwrap_or(json!("")),
            };
            let mut row = Map::new();
            row.insert("Side".into(), json!(SIDES[team]));
            row.insert("Player".into(), name);
            row.insert("Platform ID".into(), or_blank(p.get("id")));
            row.insert("Score".into(), g("score", json!(0)));
            row.insert("Goals".into(), json!(goals));
            row.insert("Assists".into(), g("assists", json!(0)));
            row.insert("Saves".into(), g("saves", json!(0)));
            row.insert("Shots".into(), json!(shots));
            row.insert("Shooting %".into(), shooting(goals, shots));
            row.insert("Touches".into(), g("touches", json!(0)));
            row.insert("Demos".into(), g("demos", json!(0)));
            row.insert("Left early".into(), json!(if truthy(p.get("left").unwrap_or(&Value::Null)) { "Yes" } else { "No" }));
            // (never fewer than already written: a restart's first numbers can't take stats away)
            for k in COUNTED {
                if let (Some(a), Some(b)) = (int0(row.get(k)), int0(old.get(k))) {
                    row.insert(k.into(), json!(a.max(b)));
                }
            }
            let (g2, s2) = (py_int_strict(&row["Goals"]), py_int_strict(&row["Shots"]));
            if let (Some(g2), Some(s2)) = (g2, s2) {
                row.insert("Shooting %".into(), shooting(g2, s2));
            }
            here.insert(key.clone());
            m["players"].as_object_mut().unwrap().insert(key, Value::Object(row));
        }
        // players this GameState no longer lists (it dropped them after a restart) stay, marked as left
        for (key, row) in m["players"].as_object_mut().unwrap().iter_mut() {
            if !here.contains(key) {
                if let Some(r) = row.as_object_mut() {
                    r.insert("Left early".into(), json!("Yes"));
                }
            }
        }
        let changed = (m.get("head").cloned().unwrap_or(Value::Null), m["players"].clone()) != before;
        if changed {
            m["updated"] = json!(now);
        }
        Ok(changed)
    }

    fn rows(&self, m: &Value) -> Vec<Row> {
        let empty = Map::new();
        let head = m.get("head").and_then(Value::as_object).unwrap_or(&empty);
        let upd = m.get("updated").filter(|u| truthy(u)).and_then(Value::as_f64).unwrap_or_else(|| (self.now)());
        let updated = strftime_at("%H:%M:%S", upd);
        let status = py_str(&m["status"]);
        let winner = m.get("winner").and_then(|w| py_int_strict(w)).filter(|w| *w == 0 || *w == 1);
        let result = |side: &str| -> &str {
            match winner {
                Some(w) if status == "Final" => {
                    if SIDES[w as usize] == side {
                        "Win"
                    } else {
                        "Loss"
                    }
                }
                _ => "",
            }
        };
        let mut order: Vec<&Map<String, Value>> = m["players"].as_object().map(|p| p.values().filter_map(Value::as_object).collect()).unwrap_or_default();
        let key = |r: &Map<String, Value>| {
            let side = r.get("Side").and_then(Value::as_str).and_then(|s| SIDES.iter().position(|x| *x == s)).unwrap_or(2);
            let score = int0(r.get("Score")).unwrap_or(0);
            (side, -score, py_str(r.get("Player").unwrap_or(&Value::Null)).to_lowercase())
        };
        order.sort_by_key(|a| key(a));
        order
            .into_iter()
            .map(|r| {
                let mut row = head.clone();
                for (k, v) in r {
                    row.insert(k.clone(), v.clone());
                }
                let side = py_str(r.get("Side").unwrap_or(&Value::Null));
                let team = head.get(&format!("{} team", side)).cloned().unwrap_or_else(|| json!(side));
                for (k, v) in [
                    ("Match ID", m["guid"].clone()),
                    ("Date", m["date"].clone()),
                    ("Start time", m["time"].clone()),
                    ("Status", m["status"].clone()),
                    ("Team", team),
                    ("Result", json!(result(&side))),
                    ("Updated", json!(updated)),
                ] {
                    row.insert(k.into(), v);
                }
                row
            })
            .collect()
    }

    fn goal(&self, i: &mut Inner, data: &Value, state: &View, cfg: &Value) {
        let now = (self.now)();
        let [blue, orange] = self.team_names(state, cfg);
        let Some(m) = self.cur_mut(i) else { return };
        if m["status"] != "Live" {
            return;
        }
        let scorer = match data.get("Scorer") {
            Some(s) if truthy(s) => s.clone(),
            _ => json!({}),
        };
        let team = scorer.get("TeamNum").and_then(|t| if t.is_number() || t.is_boolean() { py_int_strict(t) } else { None });
        // (numbered on from the goals already written, also after a restart)
        let number = int0(m.get("goals")).unwrap_or(0) + 1;
        m["goals"] = json!(number);
        let side = match team {
            Some(t @ (0 | 1)) => json!(SIDES[t as usize]),
            _ => json!(""),
        };
        let team_name = match team {
            Some(0) => blue.clone(),
            Some(1) => orange.clone(),
            _ => json!(""),
        };
        let or_blank = |v: Option<&Value>| match v {
            Some(x) if truthy(x) => x.clone(),
            _ => json!(""),
        };
        let assister = data.get("Assister").filter(|a| truthy(a));
        let speed = if truthy(&state.goal) { state.goal.get("speed").cloned().unwrap_or(json!("")) } else { json!("") };
        let score = |t: Option<&Value>| t.map(|t| t.get("score").cloned().unwrap_or(json!(0))).unwrap_or(json!(0));
        let row = json!({"Match ID": m["guid"], "Date": m["date"], "Time": strftime_at("%H:%M:%S", now),
                         "Arena": state.arena, "Blue team": blue, "Orange team": orange, "Goal #": number,
                         "Side": side, "Team": team_name,
                         "Scorer": or_blank(scorer.get("Name")), "Assist": or_blank(assister.and_then(|a| a.get("Name"))),
                         "Goal speed (km/h)": speed, "Clock": clock(&state.clock, state.overtime),
                         "Overtime": if state.overtime { "Yes" } else { "No" },
                         "Blue goals": score(state.teams.first()), "Orange goals": score(state.teams.get(1))});
        let Value::Object(row) = row else { return };
        i.appends.push((ALL_GOALS, GOAL_COLUMNS, vec![row]));
        self.store(i);
        i.dirty = true;
    }

    fn finish(&self, i: &mut Inner, state: &View, cfg: &Value, status: &str) -> Result<(), String> {
        if self.cur(i).map(|m| m["status"] != "Live").unwrap_or(true) {
            return Ok(());
        }
        self.update(i, state, cfg)?;
        let now = (self.now)();
        let m = self.cur_mut(i).unwrap();
        m["status"] = json!(status);
        m["ended"] = json!(now);
        // (`state.winner if state.winner in (0, 1) else None`)
        m["winner"] = match py_int_strict(&state.winner) {
            Some(0 | 1) => state.winner.clone(),
            _ => Value::Null,
        };
        let head = m.get("head").cloned().unwrap_or(json!({}));
        if m["winner"].is_null() && status == "Final" {
            let b = head.get("Blue goals").cloned().unwrap_or(json!(0));
            let o = head.get("Orange goals").cloned().unwrap_or(json!(0));
            let (b, o) = (b.as_f64().unwrap_or(0.0), o.as_f64().unwrap_or(0.0));
            m["winner"] = if b > o {
                json!(0)
            } else if o > b {
                json!(1)
            } else {
                Value::Null
            };
        }
        let m = m.clone();
        let rows = self.rows(&m);
        if !truthy(m.get("totals_written").unwrap_or(&Value::Null)) {
            let mut match_row = head.as_object().cloned().unwrap_or_default();
            let winner = py_int_strict(&m["winner"]).filter(|w| *w == 0 || *w == 1);
            for (k, v) in [
                ("Match ID", m["guid"].clone()),
                ("Date", m["date"].clone()),
                ("Start time", m["time"].clone()),
                ("End time", json!(strftime_at("%H:%M:%S", now))),
                ("Status", json!(status)),
                ("Winner", winner.map(|w| head.get(&format!("{} team", SIDES[w as usize])).cloned().unwrap_or(Value::Null)).unwrap_or(json!(""))),
            ] {
                match_row.insert(k.into(), v);
            }
            for s in SIDES {
                for k in ["Shots", "Saves", "Demos"] {
                    let total: i64 = rows.iter().filter(|r| r.get("Side").and_then(Value::as_str) == Some(s)).map(|r| int0(r.get(k)).unwrap_or(0)).sum();
                    match_row.insert(format!("{} {}", s, k.to_lowercase()), json!(total));
                }
            }
            i.appends.push((ALL_MATCHES, MATCH_COLUMNS, vec![match_row]));
            i.appends.push((ALL_PLAYERS, PLAYER_COLUMNS, rows));
            if let Some(mm) = self.cur_mut(i) {
                mm["totals_written"] = json!(true);
            }
        }
        self.store(i);
        i.dirty = true;
        i.last_write = 0.0; // (written now, not in a quarter second)
        (self.log)(
            &format!(
                "Stats to CSV: match {}, saved \"{}\" and added it to \"{}\"",
                status.to_lowercase(),
                join(MATCH_DIR, &py_str(&m["file"])),
                ALL_MATCHES
            ),
            "info",
        );
        Ok(())
    }

    fn flush(sh: &Arc<Shared>, i: &mut Inner) {
        let now = (sh.now)();
        let live = sh.cur(i).map(|m| m["status"] == "Live").unwrap_or(true);
        if i.dirty && (now - i.last_write >= WRITE_EVERY || !live || !i.appends.is_empty()) {
            i.dirty = false;
            i.last_write = now;
            if let Some(m) = sh.cur(i).cloned() {
                let rows = sh.rows(&m);
                let text = csv_text(PLAYER_COLUMNS, &rows);
                set_pending(&mut i.pending, &join(MATCH_DIR, &py_str(&m["file"])), text.clone());
                set_pending(&mut i.pending, LIVE_FILE, text);
            }
        } else if i.dirty && !i.timer {
            // (the last numbers before the game goes quiet are still written)
            i.timer = true;
            let w = Arc::downgrade(sh);
            spawn_after(WRITE_EVERY, w, |sh| {
                let mut i = sh.inner.lock();
                i.timer = false;
                if i.current.is_some() && i.dirty {
                    Shared::flush(&sh, &mut i);
                }
            });
        }
        Shared::write_out(sh, i);
    }

    fn write_out(sh: &Arc<Shared>, i: &mut Inner) {
        let folder = sh.settings().1;
        if let Err(e) = std::fs::create_dir_all(folder.join(MATCH_DIR)) {
            let msg = format!("Stats to CSV: couldn't make the folder {} ({})", folder.display(), oserror(&e, &folder.join(MATCH_DIR)));
            sh.warn(i, "folder", msg);
            return;
        }
        for (rel, text) in i.pending.clone() {
            let path = folder.join(&rel);
            let mut tmp = path.as_os_str().to_owned();
            tmp.push(".tmp");
            let tmp = PathBuf::from(tmp);
            let r = std::fs::write(&tmp, format!("{}{}", BOM, text)).and_then(|_| std::fs::rename(&tmp, &path));
            match r {
                Ok(()) => {
                    i.pending.retain(|(k, _)| *k != rel);
                    sh.ok(i, &rel);
                }
                Err(e) => {
                    let msg = format!(
                        "Stats to CSV: \"{}\" is open in another program (Excel?); it's written again once closed ({})",
                        rel,
                        strerror(&e)
                    );
                    sh.warn(i, &rel, msg);
                }
            }
        }
        while let Some((rel, columns, rows)) = i.appends.first().cloned() {
            let path = folder.join(rel);
            match append(&path, columns, &rows) {
                Ok(()) => {
                    i.appends.remove(0);
                    sh.ok(i, rel);
                }
                Err(e) => {
                    let msg = format!(
                        "Stats to CSV: \"{}\" is open in another program (Excel?); the rows are added once it's closed ({})",
                        rel,
                        strerror(&e)
                    );
                    sh.warn(i, rel, msg);
                    break;
                }
            }
        }
        if (!i.pending.is_empty() || !i.appends.is_empty()) && !i.retry_timer {
            i.retry_timer = true;
            spawn_after(RETRY_EVERY, Arc::downgrade(sh), |sh| Shared::retry(&sh));
        }
    }

    fn retry(sh: &Arc<Shared>) {
        let mut i = sh.inner.lock();
        i.retry_timer = false;
        if !i.pending.is_empty() || !i.appends.is_empty() {
            Shared::write_out(sh, &mut i);
        }
    }
}

/// `int(x)` of a number (bools as 0/1); None for anything else.
fn py_int_strict(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)),
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

/// `threading.Timer(secs, f)` on a weak handle (nothing runs once the export is gone).
fn spawn_after(secs: f64, w: Weak<Shared>, f: impl FnOnce(Arc<Shared>) + Send + 'static) {
    let _ = std::thread::Builder::new().name("rl-csv-timer".into()).spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs_f64(secs));
        if let Some(sh) = w.upgrade() {
            f(sh);
        }
    });
}

/// Rows added to an All file: the header only on a new file; an older file
/// with other columns renamed "<name> (before <stamp>).csv", never overwritten.
pub fn append(path: &Path, columns: &[&str], rows: &[Row]) -> std::io::Result<()> {
    use std::io::Write;
    let mut new = std::fs::metadata(path).map(|m| m.len() == 0).unwrap_or(true);
    if !new {
        let raw = std::fs::read(path)?;
        let text = String::from_utf8(raw).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        let header = first_record(text.strip_prefix(BOM).unwrap_or(&text));
        if header != columns {
            // (an older file with other columns is kept as it was, beside the new one)
            let p = path.to_string_lossy();
            let stem = &p[..p.len().saturating_sub(4)];
            let to = format!("{}{}", stem, scc_core::util::strftime(" (before %Y-%m-%d %H%M%S).csv"));
            std::fs::rename(path, to)?;
            new = true;
        }
    }
    let mut text = csv_text(columns, rows);
    if !new {
        text = text.split_once("\r\n").map(|x| x.1.to_string()).unwrap_or_default();
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    if new {
        text = format!("{}{}", BOM, text);
    }
    f.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests;
