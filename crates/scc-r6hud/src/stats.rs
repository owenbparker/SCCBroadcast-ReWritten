//! Port of apps/r6hud/r6hud/stats.py: post-game stats for the series summary
//! and MVP / individual stats pages, BLAST R6 style: each player's EPS, K/D,
//! Entry, KOST, KPR, plants and the operators they played, map by map and
//! over the series, sent to the GFX Engine's Team stats and Player stats.
//!
//! Where they come from: Siege's own Match Replay files (one .rec file per
//! round in its MatchReplay folder), read with r6-dissect (bundled as
//! bin/r6-dissect.exe), the scoreboard read off the screen
//! ([`crate::scoreboard`]), or typed in on the Post-game Stats page.
//!
//! ```text
//! K/D     kills-deaths ("18-27")
//! Entry   opening kills / opening deaths ("3/4"): the round's first kill
//! KOST    the share of rounds with a Kill, an Objective (plant or defuse),
//!         Survived, or Traded (their killer killed by a teammate within
//!         TRADE_SECS)
//! KPR     kills per round
//! Plant   defuser plants
//! Ops     the operators played, most played first
//! EPS     ours, on BLAST's scale (100 = an average player): 45% kills per
//!         round, 35% KOST, 20% survival, each against a typical pro's. A
//!         number typed in replaces it.
//! ```

use crate::names::same_player;
use crate::py::{self, PyErr};
use parking_lot::Mutex;
use scc_core::log::Log;
use crate::py_str;
use scc_core::pyjson::{dumps_indent, truthy};
use scc_core::util::{get, now};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub const TRADE_SECS: f64 = 10.0;
pub const FIELDS: [&str; 10] = ["kills", "deaths", "assists", "entry_kills", "entry_deaths", "kost_rounds", "rounds", "plants", "score", "hs"];
/// A typical pro's numbers (EPS 100): kills per round, KOST, survival.
pub const TYPICAL_KPR: f64 = 0.75;
pub const TYPICAL_KOST: f64 = 0.65;
pub const TYPICAL_SRV: f64 = 0.40;

/// `blank_player(name)`.
pub fn blank_player(name: Value) -> Value {
    let mut o = Map::new();
    for k in FIELDS {
        o.insert(k.into(), json!(0));
    }
    o.insert("name".into(), name);
    o.insert("ops".into(), json!([]));
    o.insert("eps".into(), json!(""));
    Value::Object(o)
}

fn blanks(n: usize) -> Vec<Value> {
    (0..n).map(|_| blank_player(json!(""))).collect()
}

/// `blank_map()`.
pub fn blank_map() -> Value {
    json!({"left": blanks(5), "right": blanks(5), "source": "", "at": 0, "map": "", "match": ""})
}

/// `blank()`.
pub fn blank() -> Value {
    json!({"maps": {}})
}

/// `dict(a, **b)`: a's keys in place, b's added (or replacing) after.
pub fn dict_merge(a: &Value, b: &Value) -> Value {
    let mut o = a.as_object().cloned().unwrap_or_default();
    if let Some(b) = b.as_object() {
        for (k, v) in b {
            o.insert(k.clone(), v.clone());
        }
    }
    Value::Object(o)
}

// --- the numbers -----------------------------------------------------------------

/// Python's `round(x)` (half to even) of a float.
pub fn py_round(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        (2.0 * (x / 2.0).round()) as i64
    } else {
        r as i64
    }
}

/// `_n(p, k)`: `int(p.get(k) or 0)`, 0 when it isn't a number.
pub fn n(p: &Value, k: &str) -> i64 {
    let v = get(p, k);
    if !truthy(v) {
        return 0;
    }
    match v {
        Value::Number(x) => x.as_i64().unwrap_or_else(|| x.as_f64().filter(|f| f.is_finite()).map_or(0, |f| f.trunc() as i64)),
        _ => py::to_int(v).unwrap_or(0),
    }
}

/// `kd(p)`.
pub fn kd(p: &Value) -> String {
    format!("{}-{}", n(p, "kills"), n(p, "deaths"))
}

/// `entry(p)`.
pub fn entry(p: &Value) -> String {
    format!("{}/{}", n(p, "entry_kills"), n(p, "entry_deaths"))
}

/// `kost_known(p)`: False when the numbers came off the scoreboard, which
/// hasn't got KOST (and none was typed in).
pub fn kost_known(p: &Value) -> bool {
    p.get("kost_known") != Some(&Value::Bool(false))
}

/// `kost(p)`.
pub fn kost(p: &Value) -> String {
    let r = n(p, "rounds");
    if !kost_known(p) {
        return "-".into();
    }
    if r != 0 {
        format!("{}%", py_round(100.0 * n(p, "kost_rounds") as f64 / r as f64))
    } else {
        "0%".into()
    }
}

/// `f"{x:.2f}"` (Python rounds the exact binary value half to even).
pub fn fmt2(x: f64) -> String {
    format!("{:.2}", x)
}

/// `kpr(p)`.
pub fn kpr(p: &Value) -> String {
    let r = n(p, "rounds");
    if r != 0 {
        fmt2(n(p, "kills") as f64 / r as f64)
    } else {
        "0.00".into()
    }
}

/// `eps_calc(p)`: our EPS (see the top): 100 = a typical pro.
pub fn eps_calc(p: &Value) -> i64 {
    let r = n(p, "rounds");
    if r == 0 {
        return 0;
    }
    let rf = r as f64;
    let k = n(p, "kills") as f64 / rf / TYPICAL_KPR;
    let s = (r - n(p, "deaths")).max(0) as f64 / rf / TYPICAL_SRV;
    if !kost_known(p) {
        // (off the scoreboard: kills and survival only, same scale)
        return py_round(100.0 * (0.45 * k + 0.20 * s) / 0.65);
    }
    let o = n(p, "kost_rounds") as f64 / rf / TYPICAL_KOST;
    py_round(100.0 * (0.45 * k + 0.35 * o + 0.20 * s))
}

/// `eps(p)`: the EPS typed in, else ours.
pub fn eps(p: &Value) -> i64 {
    let v = get(p, "eps");
    if !(v.is_null() || v == "") {
        if let Ok(f) = py::to_float(v) {
            if f.is_finite() {
                return f.trunc() as i64;
            }
        }
    }
    eps_calc(p)
}

/// `merge_ops(lists)`: operators from several maps / rounds, most played
/// first: [[name, rounds]...] or [name...].
pub fn merge_ops(lists: &[&Value]) -> Result<Value, PyErr> {
    let mut count: Vec<(Value, i64)> = Vec::new();
    for ops in lists {
        let items: Vec<Value> = match ops {
            Value::Array(a) => a.clone(),
            Value::String(s) => s.chars().map(|c| json!(c.to_string())).collect(),
            Value::Object(o) => o.keys().map(|k| json!(k)).collect(),
            v if !truthy(v) => vec![],
            other => return Err(PyErr::type_(format!("'{}' object is not iterable", py::type_name(other)))),
        };
        for o in items {
            let (name, k) = match &o {
                Value::Array(a) => {
                    let name = a.first().cloned().ok_or_else(|| PyErr::new("IndexError", "list index out of range"))?;
                    let k = py::to_int(a.get(1).ok_or_else(|| PyErr::new("IndexError", "list index out of range"))?)?;
                    (name, k)
                }
                other => (other.clone(), 1),
            };
            if matches!(name, Value::Object(_) | Value::Array(_)) {
                return Err(PyErr::type_(format!("unhashable type: '{}'", py::type_name(&name))));
            }
            match count.iter_mut().find(|(x, _)| *x == name) {
                Some(c) => c.1 += k,
                None => count.push((name, k)),
            }
        }
    }
    let mut idx: Vec<usize> = (0..count.len()).collect();
    idx.sort_by_key(|&i| (-count[i].1, i));
    Ok(Value::Array(idx.into_iter().map(|i| json!([count[i].0, count[i].1])).collect()))
}

fn lower_name(v: &Value) -> String {
    v.as_str().map(str::to_lowercase).unwrap_or_else(|| py_str(v).to_lowercase())
}

/// `series(data)`: every map's players added up, by name (the order of the
/// first map they're in); a side's slots without a name stay empty. EPS:
/// each map's (typed or ours), averaged over the rounds.
pub fn series(data: &Value) -> Result<Value, PyErr> {
    let all = get(data, "maps");
    let mut keys: Vec<(i64, &String, &Value)> = Vec::new();
    if let Some(o) = all.as_object() {
        for (k, m) in o {
            keys.push((py::to_int(&json!(k))?, k, m));
        }
    }
    keys.sort_by_key(|x| x.0);
    let mut out = Map::new();
    for side in ["left", "right"] {
        let mut rows: Vec<(String, Map<String, Value>, i64)> = Vec::new();
        for (_, _, m) in &keys {
            let ps: &[Value] = get(m, side).as_array().map(|a| a.as_slice()).unwrap_or(&[]);
            for p in ps {
                if !truthy(get(p, "name")) {
                    continue;
                }
                let key = lower_name(&p["name"]);
                let pos = match rows.iter().position(|r| r.0 == key) {
                    Some(i) => i,
                    None => {
                        let mut t = blank_player(p["name"].clone()).as_object().cloned().unwrap();
                        t.insert("_eps".into(), json!(0));
                        rows.push((key, t, 0));
                        rows.len() - 1
                    }
                };
                let t = &mut rows[pos];
                for f in FIELDS {
                    let v = t.1[f].as_i64().unwrap_or(0) + n(p, f);
                    t.1.insert(f.into(), json!(v));
                }
                t.2 += eps(p) * n(p, "rounds");
                let tk = kost_known(&Value::Object(t.1.clone())) && kost_known(p);
                t.1.insert("kost_known".into(), json!(tk));
                let merged = merge_ops(&[&t.1["ops"].clone(), get(p, "ops")])?;
                t.1.insert("ops".into(), merged);
            }
        }
        let mut list: Vec<Value> = Vec::new();
        for (_, mut t, e) in rows {
            let r = t["rounds"].as_i64().unwrap_or(0);
            // (Python pops "_eps" only when there are rounds: else it stays, 0)
            let v = if r != 0 {
                t.shift_remove("_eps");
                json!(py_round(e as f64 / r as f64))
            } else {
                t.insert("_eps".into(), json!(e));
                json!("")
            };
            t.insert("eps".into(), v);
            list.push(Value::Object(t));
        }
        let len = list.len().max(5);
        list.extend(blanks(5));
        list.truncate(len);
        out.insert(side.into(), Value::Array(list));
    }
    Ok(Value::Object(out))
}

// --- reading the replays -----------------------------------------------------------

/// `dissect_exe()`: the bundled r6-dissect, or one on the PATH / in the data folder.
pub fn dissect_exe(resources: &Path, data: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "r6-dissect.exe" } else { "r6-dissect" };
    for p in [resources.join("bin").join(name), data.join(name)] {
        if p.is_file() {
            return Some(p);
        }
    }
    let path = std::env::var_os("PATH")?;
    for folder in std::env::split_paths(&path) {
        let p = folder.join(name);
        if !folder.as_os_str().is_empty() && p.is_file() {
            return Some(p);
        }
    }
    None
}

/// `replay_folders()`: where Siege keeps its MatchReplay folder (Ubisoft
/// Connect or Steam installs).
pub fn replay_folders() -> Vec<String> {
    let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let roots = [env("ProgramFiles(x86)", r"C:\Program Files (x86)"), env("ProgramFiles", r"C:\Program Files")];
    let game = "Tom Clancy's Rainbow Six Siege";
    let join = |parts: &[&str]| -> String {
        let mut p = PathBuf::from(parts[0]);
        for x in &parts[1..] {
            p.push(x);
        }
        p.to_string_lossy().into_owned()
    };
    let mut out = Vec::new();
    for r in &roots {
        out.push(join(&[r, "Ubisoft", "Ubisoft Game Launcher", "games", game, "MatchReplay"]));
        out.push(join(&[r, "Steam", "steamapps", "common", game, "MatchReplay"]));
    }
    for d in "DEFGH".chars() {
        out.push(format!(r"{d}:\SteamLibrary\steamapps\common\{game}\MatchReplay"));
        out.push(format!(r"{d}:\Ubisoft\Ubisoft Game Launcher\games\{game}\MatchReplay"));
    }
    out.into_iter().filter(|p| Path::new(p).is_dir()).collect()
}

/// `glob(folder/*.rec)`, sorted (hidden files left out, as glob does).
pub fn recs(folder: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(folder) else { return vec![] };
    let mut out: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let n = if cfg!(windows) { n.to_lowercase() } else { n };
            !n.starts_with('.') && n.ends_with(".rec")
        })
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

fn mtime_f(p: &Path) -> f64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64())
}

/// `latest_match(folder)`: the newest match's folder in a MatchReplay folder
/// (or the folder itself when it's a match's).
pub fn latest_match(folder: &str) -> Option<PathBuf> {
    if folder.is_empty() || !Path::new(folder).is_dir() {
        return None;
    }
    let f = Path::new(folder);
    if !recs(f).is_empty() {
        return Some(f.to_path_buf());
    }
    let mut subs: Vec<PathBuf> = std::fs::read_dir(f)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !recs(p).is_empty())
        .collect();
    subs.sort();
    // (max: the first of equal times, in glob's order)
    let mut best: Option<(f64, PathBuf)> = None;
    for s in subs {
        let t = mtime_f(&s);
        if best.as_ref().map_or(true, |b| t > b.0) {
            best = Some((t, s));
        }
    }
    best.map(|b| b.1)
}

/// `os.path.basename` of a path.
pub fn basename(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `read_round(path, exe, timeout)`: one .rec file -> r6-dissect's round JSON.
pub fn read_round(path: &Path, exe: &Path, timeout: f64) -> Result<Value, PyErr> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(exe);
    cmd.arg(path).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // (no console window)
    }
    let mut child = cmd.spawn().map_err(|e| py::oserror(&e, exe))?;
    let (mut so, mut se) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = so.read_to_end(&mut b);
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = se.read_to_end(&mut b);
        b
    });
    let deadline = std::time::Instant::now() + Duration::from_secs_f64(timeout);
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| py::oserror(&e, exe))? {
            break s;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(PyErr::new(
                "TimeoutExpired",
                format!(
                    "Command '[{}, {}]' timed out after {} seconds",
                    py::repr_str(&exe.to_string_lossy()),
                    py::repr_str(&path.to_string_lossy()),
                    crate::py::fmt_g(timeout)
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let out = t_out.join().unwrap_or_default();
    let err = t_err.join().unwrap_or_default();
    let blank = out.iter().all(|b| b.is_ascii_whitespace());
    if !status.success() || blank {
        let text = String::from_utf8_lossy(&err).trim().to_string();
        let chars: Vec<char> = text.chars().collect();
        let tail: String = chars[chars.len().saturating_sub(300)..].iter().collect();
        return Err(PyErr::value(if tail.is_empty() { "r6-dissect couldn't read it".to_string() } else { tail }));
    }
    let text = String::from_utf8_lossy(&out).into_owned();
    let first = text.split(['\n', '\r']).next().unwrap_or("");
    scc_core::pyjson::loads(first).map_err(|e| PyErr::value(scc_core::pyjson::loads_error(first).unwrap_or_else(|| e.to_string())))
}

/// A round's stats for one player.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoundPlayer {
    pub team: Value,
    pub kills: i64,
    pub deaths: i64,
    pub assists: i64,
    pub entry_kills: i64,
    pub entry_deaths: i64,
    pub kost: i64,
    pub score: i64,
    pub hs: i64,
    pub plants: i64,
    pub op: String,
}

impl RoundPlayer {
    pub fn to_json(&self) -> Value {
        json!({"team": self.team, "kills": self.kills, "deaths": self.deaths, "assists": self.assists,
            "entry_kills": self.entry_kills, "entry_deaths": self.entry_deaths, "kost": self.kost, "score": self.score,
            "hs": self.hs, "plants": self.plants, "op": self.op})
    }
}

/// `int(x or 0)` with Python's errors.
fn int0(v: &Value) -> Result<i64, PyErr> {
    if truthy(v) {
        py::to_int(v)
    } else {
        Ok(0)
    }
}

fn float0(v: &Value) -> Result<f64, PyErr> {
    if truthy(v) {
        py::to_float(v)
    } else {
        Ok(0.0)
    }
}

/// Python's `str.isdigit()` (ASCII, superscript and Arabic-Indic digits).
fn is_digit_str(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || "\u{b2}\u{b3}\u{b9}\u{2070}\u{2074}\u{2075}\u{2076}\u{2077}\u{2078}\u{2079}".contains(c) || ('\u{0660}'..='\u{0669}').contains(&c))
}

/// `round_stats(rnd)`: a round (r6-dissect's JSON) -> {username: {"team":
/// index, kills, deaths, assists, entry_kills, entry_deaths, kost (0/1),
/// score, hs, plants, op}} (in the round's players' order).
pub fn round_stats(rnd: &Value) -> Result<Vec<(Value, RoundPlayer)>, PyErr> {
    let players: &[Value] = get(rnd, "players").as_array().map(|a| a.as_slice()).unwrap_or(&[]);
    let mut out: Vec<(Value, RoundPlayer)> = Vec::new();
    for p in players {
        let u = get(p, "username");
        if !truthy(u) {
            continue;
        }
        let team = p.get("teamIndex").cloned().unwrap_or(json!(0));
        match out.iter_mut().find(|(x, _)| x == u) {
            Some(e) => e.1.team = team,
            None => out.push((u.clone(), RoundPlayer { team, ..Default::default() })),
        }
    }
    let find = |out: &[(Value, RoundPlayer)], u: &Value| out.iter().position(|(x, _)| x == u);
    for p in players {
        if let Some(i) = find(&out, get(p, "username")) {
            let o = get(p, "operator");
            let op = if o.is_object() { get(o, "name").clone() } else { o.clone() };
            let text = if truthy(&op) { py_str(&op) } else { String::new() };
            out[i].1.op = if is_digit_str(&text) { String::new() } else { text };
        }
    }
    let stats: &[Value] = get(rnd, "stats").as_array().map(|a| a.as_slice()).unwrap_or(&[]);
    for s in stats {
        if let Some(i) = find(&out, get(s, "username")) {
            let score = int0(get(s, "score"))?;
            let assists = int0(get(s, "assists"))?;
            out[i].1.score = score;
            out[i].1.assists = assists;
        }
    }
    let feed: Vec<&Value> = get(rnd, "matchFeedback").as_array().map(|a| a.iter().filter(|e| e.is_object()).collect()).unwrap_or_default();
    // (time counts down: the first event has the highest timeInSeconds; keep the feed's order)
    let mut kills: Vec<(Option<usize>, usize, f64, bool)> = Vec::new();
    for e in &feed {
        let ty = get(e, "type");
        if ty == "Kill" {
            if let (Some(k), Some(v)) = (find(&out, get(e, "username")), find(&out, get(e, "target"))) {
                kills.push((Some(k), v, float0(get(e, "timeInSeconds"))?, truthy(get(e, "headshot"))));
                continue;
            }
        }
        if ty == "Death" {
            if let Some(v) = find(&out, get(e, "username")) {
                kills.push((None, v, float0(get(e, "timeInSeconds"))?, false));
            }
        }
    }
    let objective: Vec<&Value> =
        feed.iter().filter(|e| get(e, "type") == "DefuserPlantComplete" || get(e, "type") == "DefuserDisableComplete").map(|e| get(e, "username")).collect();
    for e in &feed {
        if get(e, "type") == "DefuserPlantComplete" {
            if let Some(i) = find(&out, get(e, "username")) {
                out[i].1.plants += 1;
            }
        }
    }
    let mut died: Vec<usize> = Vec::new();
    let mut traded: Vec<usize> = Vec::new();
    for (i, &(killer, victim, t, hs)) in kills.iter().enumerate() {
        if let Some(k) = killer {
            out[k].1.kills += 1;
            out[k].1.hs += hs as i64;
        }
        out[victim].1.deaths += 1;
        died.push(victim);
        if i == 0 {
            if let Some(k) = killer {
                out[k].1.entry_kills += 1;
            }
            out[victim].1.entry_deaths += 1;
        }
        // Traded: the killer dies to the victim's team within TRADE_SECS.
        if let Some(k) = killer {
            for &(k2, v2, t2, _) in &kills[i + 1..] {
                if t - t2 > TRADE_SECS {
                    break;
                }
                if let Some(k2) = k2 {
                    if v2 == k && out[k2].1.team == out[victim].1.team {
                        traded.push(victim);
                        break;
                    }
                }
            }
        }
    }
    for i in 0..out.len() {
        let u = &out[i].0;
        let p = &out[i].1;
        let k = p.kills != 0 || objective.contains(&u) || !died.contains(&i) || traded.contains(&i);
        out[i].1.kost = k as i64;
    }
    Ok(out)
}

/// `match_stats(rounds)`: every round's stats added up, per player:
/// {username: {FIELDS..., name, ops, eps, team}} (first seen first).
pub fn match_stats(rounds: &[Value]) -> Result<Vec<(Value, Value)>, PyErr> {
    let mut total: Vec<(Value, Value)> = Vec::new();
    for rnd in rounds {
        for (u, s) in round_stats(rnd)? {
            let i = match total.iter().position(|(x, _)| *x == u) {
                Some(i) => i,
                None => {
                    let mut t = blank_player(u.clone());
                    t["team"] = s.team.clone();
                    total.push((u.clone(), t));
                    total.len() - 1
                }
            };
            let t = &mut total[i].1;
            for (k, v) in [
                ("kills", s.kills),
                ("deaths", s.deaths),
                ("assists", s.assists),
                ("entry_kills", s.entry_kills),
                ("entry_deaths", s.entry_deaths),
                ("score", s.score),
                ("hs", s.hs),
                ("plants", s.plants),
            ] {
                t[k] = json!(t[k].as_i64().unwrap_or(0) + v);
            }
            t["kost_rounds"] = json!(t["kost_rounds"].as_i64().unwrap_or(0) + s.kost);
            t["rounds"] = json!(t["rounds"].as_i64().unwrap_or(0) + 1);
            if !s.op.is_empty() {
                let merged = merge_ops(&[&t["ops"].clone(), &json!([s.op])])?;
                t["ops"] = merged;
            }
        }
    }
    Ok(total)
}

fn team_no(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// `assign_sides(total, rosters)`: which team index is the left team: the
/// one whose players match the left roster's names more (rosters: {"left":
/// [names], "right": [names]}), else 0.
pub fn assign_sides(total: &[(Value, Value)], rosters: &Value) -> Value {
    let names = |side: &str| -> Vec<String> {
        let r = get(rosters, side);
        crate::py_iter(if truthy(r) { r } else { &Value::Null }).iter().map(|n| if truthy(n) { py_str(n) } else { String::new() }).collect()
    };
    let (ln, rn) = (names("left"), names("right"));
    let (mut s0, mut s1) = (0i64, 0i64);
    for (u, p) in total {
        let us = if truthy(u) { py_str(u) } else { String::new() };
        let t = team_no(&p["team"]);
        let mut bump = |d: i64| {
            if t == Some(0.0) {
                s0 += d;
            } else if t == Some(1.0) {
                s1 += d;
            }
        };
        if ln.iter().any(|n| same_player(&us, n)) {
            bump(1);
        }
        if rn.iter().any(|n| same_player(&us, n)) {
            bump(-1);
        }
    }
    let left = if s1 > s0 { 1.0 } else { 0.0 };
    let mut l: Vec<Value> = Vec::new();
    let mut r: Vec<Value> = Vec::new();
    for (_, p) in total {
        let mut q = p.as_object().cloned().unwrap_or_default();
        q.shift_remove("team");
        if team_no(&p["team"]) == Some(left) {
            l.push(Value::Object(q));
        } else {
            r.push(Value::Object(q));
        }
    }
    let fin = |mut v: Vec<Value>| -> Value {
        v.sort_by_key(|p| -p["kills"].as_i64().unwrap_or(0));
        v.extend(blanks(5));
        v.truncate(5);
        Value::Array(v)
    };
    json!({"left": fin(l), "right": fin(r)})
}

/// Called when the stats change (`on_change`).
pub type OnChange = Box<dyn Fn() + Send + Sync>;

/// `Stats`: the stats kept on disk (stats.json), map by map, and the replay
/// watcher.
pub struct Stats {
    pub path: PathBuf,
    data: Mutex<Value>,
    pub status: Mutex<String>,
    pub on_change: Mutex<Option<OnChange>>,
    seen: Mutex<Option<(PathBuf, usize, f64)>>,
    stop: scc_shared::enginelink::Event,
    log: Arc<Log>,
    resources: PathBuf,
    data_dir: PathBuf,
}

fn digits_key(k: &str) -> Option<String> {
    if k.is_empty() || !k.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(k.trim_start_matches('0').parse::<u128>().map(|n| n.to_string()).unwrap_or_else(|_| "0".into()))
}

/// The saved stats, as `Stats.__init__` keeps them (None: start blank).
pub fn load(path: &Path) -> Option<Value> {
    let text = std::fs::read(path).ok()?;
    let text = String::from_utf8(text).ok()?;
    let saved = scc_core::pyjson::loads(&text).ok()?;
    let saved = saved.as_object()?;
    let maps_v = saved.get("maps").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let maps_o = maps_v.as_object()?; // (a list: AttributeError, kept blank)
    let mut maps = Map::new();
    for (k, m) in maps_o {
        let Some(key) = digits_key(k) else { continue };
        if !m.is_object() {
            continue;
        }
        let mut m = dict_merge(&blank_map(), m);
        for side in ["left", "right"] {
            let list = m.get(side).cloned().unwrap_or(Value::Null);
            let items: Vec<Value> = match &list {
                Value::Array(a) => a.clone(),
                Value::Object(_) | Value::String(_) => vec![],
                v if !truthy(v) => vec![],
                _ => return None, // (TypeError: not iterable)
            };
            let mut rows: Vec<Value> = items.iter().filter(|p| p.is_object()).map(|p| dict_merge(&blank_player(json!("")), p)).take(5).collect();
            let more = 5 - rows.len();
            rows.extend(blanks(more));
            m[side] = Value::Array(rows);
        }
        maps.insert(key, m);
    }
    Some(json!({"maps": maps}))
}

impl Stats {
    /// `Stats(path)`.
    pub fn new(path: PathBuf, resources: PathBuf, data_dir: PathBuf, log: Arc<Log>) -> Stats {
        let data = load(&path).unwrap_or_else(blank);
        Stats {
            path,
            data: Mutex::new(data),
            status: Mutex::new(String::new()),
            on_change: Mutex::new(None),
            seen: Mutex::new(None),
            stop: Default::default(),
            log,
            resources,
            data_dir,
        }
    }

    /// `Stats(path)` on its own (the tests).
    pub fn at(path: &Path) -> Stats {
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        Stats::new(path.to_path_buf(), dir.clone(), dir, scc_core::log::get("r6hud"))
    }

    pub fn status(&self) -> String {
        self.status.lock().clone()
    }

    /// `get()`: a copy.
    pub fn get(&self) -> Value {
        self.data.lock().clone()
    }

    /// `map(n)`.
    pub fn map(&self, n: i64) -> Value {
        self.data.lock()["maps"].get(n.to_string()).filter(|m| truthy(m)).cloned().unwrap_or_else(blank_map)
    }

    /// The bundled r6-dissect (`dissect_exe()`).
    pub fn exe(&self) -> Option<PathBuf> {
        dissect_exe(&self.resources, &self.data_dir)
    }

    fn save(&self, data: Value) -> Result<(), PyErr> {
        {
            let mut d = self.data.lock();
            *d = data;
            if let Some(dir) = self.path.parent() {
                if !dir.as_os_str().is_empty() {
                    std::fs::create_dir_all(dir).map_err(|e| py::oserror(&e, dir))?;
                }
            }
            let tmp = PathBuf::from(format!("{}.tmp", self.path.display()));
            std::fs::write(&tmp, dumps_indent(&*d, 1)).map_err(|e| py::oserror(&e, &tmp))?;
            std::fs::rename(&tmp, &self.path).map_err(|e| py::oserror(&e, &self.path))?;
        }
        if let Some(f) = &*self.on_change.lock() {
            f();
        }
        Ok(())
    }

    /// `save_map(n, m, source)`.
    pub fn save_map(&self, n: i64, mut m: Value, source: Option<String>) -> Result<(), PyErr> {
        let mut data = self.get();
        if let Some(s) = source {
            m["source"] = json!(s);
        }
        m["at"] = json!(now());
        data["maps"][n.to_string()] = m;
        self.save(data)
    }

    /// `set_player(n, side, i, changes)`: typed on the page: {"name",
    /// "kills", "ops": "Ash, Thermite", "eps"...} for map n's player.
    pub fn set_player(&self, n: i64, side: &Value, i: &Value, changes: &Value) -> Result<(), PyErr> {
        let which = || PyErr::value("which player?");
        let side = match side.as_str() {
            Some(s @ ("left" | "right")) => s,
            _ => return Err(which()),
        };
        let i = py::to_int(i)?;
        if !(0..5).contains(&i) || !(1..=5).contains(&n) {
            return Err(which());
        }
        let mut m = self.map(n);
        {
            let p = &mut m[side][i as usize];
            let items: Vec<(String, Value)> = match changes {
                Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                v if !truthy(v) => vec![],
                other => return Err(PyErr::new("AttributeError", format!("'{}' object has no attribute 'items'", py::type_name(other)))),
            };
            for (k, v) in items {
                let sv = || if truthy(&v) { py_str(&v) } else { String::new() };
                if k == "name" {
                    p["name"] = json!(sv().trim().chars().take(32).collect::<String>());
                } else if k == "ops" {
                    let names: Vec<Value> = sv()
                        .split(',')
                        .map(str::trim)
                        .filter(|o| !o.is_empty())
                        .take(8)
                        .map(|o| json!([o.chars().take(20).collect::<String>(), 1]))
                        .collect();
                    p["ops"] = Value::Array(names);
                } else if k == "eps" {
                    p["eps"] = if py_str(&v).trim().is_empty() {
                        json!("")
                    } else {
                        let f = py::to_float(&v)?;
                        if f.is_nan() {
                            return Err(PyErr::value("cannot convert float NaN to integer"));
                        }
                        if !f.is_finite() {
                            return Err(PyErr::new("OverflowError", "cannot convert float infinity to integer"));
                        }
                        json!((f.trunc() as i64).max(0))
                    };
                } else if FIELDS.contains(&k.as_str()) {
                    if k == "kost_rounds" {
                        p["kost_known"] = json!(true);
                    }
                    let f = if truthy(&v) { py::to_float(&v) } else { Ok(0.0) };
                    match f {
                        Ok(f) if f.is_finite() => p[k.as_str()] = json!((f.trunc() as i64).max(0)),
                        _ => return Err(PyErr::value(format!("{k}: type a number"))),
                    }
                }
            }
        }
        let src = get(&m, "source");
        let src = if truthy(src) { py_str(src) } else { String::new() };
        let source = if src.contains("by hand") {
            src
        } else if !src.is_empty() {
            format!("{src}, corrected by hand")
        } else {
            "typed in by hand".into()
        };
        self.save_map(n, m, Some(source))
    }

    /// `clear(n)`: every map's stats (a new series), or one map's.
    pub fn clear(&self, n: Option<i64>) -> Result<(), PyErr> {
        let mut data = self.get();
        match n {
            None => data = blank(),
            Some(n) => {
                if let Some(o) = data["maps"].as_object_mut() {
                    o.shift_remove(&n.to_string());
                }
            }
        }
        self.save(data)
    }

    /// `swap()`.
    pub fn swap(&self) -> Result<(), PyErr> {
        let mut data = self.get();
        if let Some(o) = data["maps"].as_object_mut() {
            for m in o.values_mut() {
                let (l, r) = (m["left"].take(), m["right"].take());
                m["left"] = r;
                m["right"] = l;
            }
        }
        self.save(data)
    }

    /// `read_replays(folder, rosters, n)`: the newest match in the folder read
    /// into map n's stats (a match read before stays with the map it was
    /// read into).
    pub fn read_replays(&self, folder: &str, rosters: &Value, mut n: i64) -> Result<String, PyErr> {
        let Some(found) = latest_match(folder) else { return Err(PyErr::value("No match replays (.rec files) in that folder")) };
        let Some(exe) = self.exe() else { return Err(PyErr::value("r6-dissect isn't installed with this build: type the stats in")) };
        let name = basename(&found);
        for (k, m) in self.get()["maps"].as_object().cloned().unwrap_or_default() {
            if m.get("match") == Some(&json!(name)) {
                n = py::to_int(&json!(k))?;
            }
        }
        let mut rounds = Vec::new();
        let mut bad = 0;
        for rec in recs(&found) {
            match read_round(&rec, &exe, 30.0) {
                Ok(r) => rounds.push(r),
                Err(e) => {
                    bad += 1;
                    self.log.warn(format!("Couldn't read the replay {}: {}", basename(&rec), e));
                }
            }
        }
        if rounds.is_empty() {
            return Err(PyErr::value("r6-dissect couldn't read this match's replays (a newer Siege season?): type the stats in"));
        }
        let mut m = dict_merge(&blank_map(), &assign_sides(&match_stats(&rounds)?, rosters));
        let last_map = get(rounds.last().unwrap(), "map");
        let mapname = get(if truthy(last_map) { last_map } else { &Value::Null }, "name");
        m["map"] = if truthy(mapname) { mapname.clone() } else { json!("") };
        m["match"] = json!(name);
        let status = format!(
            "Map {}: read {} round{} of {}{}",
            n,
            rounds.len(),
            if rounds.len() != 1 { "s" } else { "" },
            name,
            if bad > 0 { format!(" ({} couldn't be read)", bad) } else { String::new() }
        );
        *self.status.lock() = status.clone();
        self.save_map(n, m, Some(format!("match replay {}", name)))?;
        self.log.info(format!("Post-game stats: {}", status));
        Ok(status)
    }

    /// `read_board(teams, rosters, n, rounds)`: a scoreboard read off the
    /// screen into map n's stats: each player's kills, assists, deaths and
    /// points (and the map's rounds so far), by name; what the scoreboard
    /// hasn't got (entry, KOST, plants, operators, EPS typed in) stays.
    pub fn read_board(&self, teams: &Value, rosters: &Value, n: &Value, rounds: i64) -> Result<String, PyErr> {
        let n = int0(n)?;
        let n = if n == 0 { 1 } else { n }.clamp(1, 5);
        let mut m = self.map(n);
        let (sides, swapped) = crate::scoreboard::assign(teams, rosters, &m);
        let mut read = 0;
        for side in ["left", "right"] {
            let got: Vec<Value> = sides[side].as_array().cloned().unwrap_or_default().into_iter().take(5).collect();
            let rows = m[side].as_array_mut().expect("rows");
            let mut free: Vec<usize> = (0..5).collect();
            let mut place: Vec<(usize, usize)> = Vec::new();
            let pname = |p: &Value| if truthy(get(p, "name")) { py_str(&p["name"]) } else { String::new() };
            for (i, p) in got.iter().enumerate() {
                let name = pname(p);
                let j = free.iter().copied().find(|&j| {
                    !name.is_empty() && truthy(get(&rows[j], "name")) && same_player(&py_str(&rows[j]["name"]), &name)
                });
                if let Some(j) = j {
                    place.push((i, j));
                    free.retain(|&x| x != j);
                }
            }
            for (i, p) in got.iter().enumerate() {
                if !place.iter().any(|(a, _)| *a == i) && !free.is_empty() {
                    let j;
                    if pname(p).is_empty() {
                        // (its name wasn't read: the slot in the same place, as it is)
                        j = if free.contains(&i) { i } else { free[0] };
                    } else {
                        j = free.iter().copied().find(|&j| !truthy(get(&rows[j], "name"))).unwrap_or(free[0]);
                        rows[j] = blank_player(p["name"].clone());
                    }
                    place.push((i, j));
                    free.retain(|&x| x != j);
                }
            }
            for (i, j) in place {
                let p = &got[i];
                if !truthy(get(&rows[j], "name")) {
                    rows[j]["name"] = p.get("name").cloned().unwrap_or(Value::Null);
                }
                for k in ["kills", "assists", "deaths", "score"] {
                    let v = get(p, k);
                    if !v.is_null() {
                        rows[j][k] = json!(py::to_int(v)?);
                    }
                }
                if rounds != 0 {
                    rows[j]["rounds"] = json!(rounds);
                }
                if n_of(&rows[j], "kost_rounds") == 0 {
                    rows[j]["kost_known"] = json!(false);
                }
                read += 1;
            }
        }
        let src = get(&m, "source");
        let src = if truthy(src) { py_str(src) } else { String::new() };
        let status = format!("Map {}: read {} players off the scoreboard{}", n, read, if swapped { " (teams the other way up)" } else { "" });
        *self.status.lock() = status.clone();
        let source = if src.starts_with("match replay") { src } else { "scoreboard on screen".into() };
        self.save_map(n, m, Some(source))?;
        Ok(status)
    }

    /// `watch(config, rosters, map_n)`: while postgame.auto is on, a new
    /// round's replay is read in as it's written.
    pub fn watch(
        self: &Arc<Self>,
        config: Arc<crate::config::Config>,
        rosters: impl Fn() -> Value + Send + 'static,
        map_n: impl Fn() -> i64 + Send + 'static,
    ) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("replays".into()).spawn(move || {
            while !me.stop.wait(5.0) {
                let cfg = config.with(|c| c.get("postgame").cloned().unwrap_or(Value::Null));
                if !truthy(get(&cfg, "auto")) {
                    continue;
                }
                let rd = get(&cfg, "replay_dir");
                let folder = if truthy(rd) { py_str(rd) } else { replay_folders().into_iter().next().unwrap_or_default() };
                let Some(found) = latest_match(&folder) else { continue };
                let rs = recs(&found);
                let newest = rs.iter().map(|r| mtime_f(r)).fold(0.0, f64::max);
                let key = (found.clone(), rs.len(), newest);
                {
                    let mut seen = me.seen.lock();
                    if seen.as_ref() == Some(&key) {
                        continue;
                    }
                    *seen = Some(key);
                }
                if let Err(e) = me.read_replays(&found.to_string_lossy(), &rosters(), map_n()) {
                    *me.status.lock() = e.to_string();
                }
            }
        });
    }

    pub fn stop(&self) {
        self.stop.set();
    }
}

fn n_of(p: &Value, k: &str) -> i64 {
    n(p, k)
}
