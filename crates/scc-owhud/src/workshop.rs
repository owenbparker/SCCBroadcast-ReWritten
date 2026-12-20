//! Port of apps/owhud/owhud/workshop.py: the post-game stats from the
//! Overwatch Workshop's log.
//!
//! The lobby host runs a stats-logging Workshop mode (ScrimTime, the one
//! Parsertime reads) with Settings > Gameplay > Enable Workshop Inspector Log
//! File on. Overwatch then writes each match to Documents\Overwatch\Workshop
//! as Log-YYYY-MM-DD-HH-MM-SS.txt, one event a line:
//!
//! ```text
//! [00:20:03] ,player_stat,661.03,3,Team 1,Gray,Mei,27,14,3,38321.31,...
//! ```
//!
//! player_stat lines come at the end of each round, one per player per hero
//! they played, with the match's totals so far; the last lot is the map's.

use regex::Regex;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// player_stat's fields after the event name (from ScrimTime's documentation).
pub const STAT_FIELDS: [&str; 38] = [
    "time", "round", "team", "name", "hero", "eliminations", "final_blows", "deaths", "all_damage", "barrier_damage", "hero_damage",
    "healing", "healing_received", "self_healing", "damage_taken", "damage_blocked", "defensive_assists", "offensive_assists",
    "ultimates_earned", "ultimates_used", "multikill_best", "multikills", "solo_kills", "objective_kills", "environmental_kills",
    "environmental_deaths", "critical_hits", "critical_hit_accuracy", "scoped_accuracy", "scoped_critical_hit_accuracy",
    "scoped_critical_hit_kills", "shots_fired", "shots_hit", "shots_missed", "scoped_shots", "scoped_shots_hit", "weapon_accuracy",
    "time_played",
];

fn is_text(k: &str) -> bool {
    matches!(k, "team" | "name" | "hero")
}

fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("~"))
}

/// `folders()`: where Overwatch may keep its Workshop logs (OneDrive can
/// move Documents).
pub fn folders() -> Vec<PathBuf> {
    let home = home();
    let mut docs = vec![home.join("Documents")];
    for var in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
        if let Some(v) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            docs.push(PathBuf::from(v).join("Documents"));
        }
    }
    docs.push(home.join("OneDrive").join("Documents"));
    docs.into_iter().map(|d| d.join("Overwatch").join("Workshop")).collect()
}

/// `folder(setting)`: the Workshop log folder: the one set, else the first
/// that exists.
pub fn folder(setting: &str) -> String {
    if !setting.is_empty() {
        return setting.to_string();
    }
    let all = folders();
    all.iter().find(|f| f.is_dir()).unwrap_or(&all[0]).to_string_lossy().into_owned()
}

fn mtime(p: &Path) -> Option<f64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    })
}

/// `os.path.getmtime(path)`.
pub fn getmtime(p: &Path) -> f64 {
    mtime(p).unwrap_or(0.0)
}

/// `latest(where)`: the newest log in the folder (path), or None.
pub fn latest(dir: &str) -> Option<PathBuf> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(f64, PathBuf)> = None;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // (glob: "*.txt", hidden files left out)
        if name.starts_with('.') || !name.ends_with(".txt") {
            continue;
        }
        let p = e.path();
        let Some(t) = mtime(&p) else { continue };
        if best.as_ref().map_or(true, |(bt, _)| t > *bt) {
            best = Some((t, p));
        }
    }
    best.map(|b| b.1)
}

/// `_split(line)`: a line's fields: commas inside (x, y, z) positions don't split.
pub fn split(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth: i64 = 0;
    for ch in line.chars() {
        depth += (ch == '(') as i64;
        depth -= (ch == ')') as i64;
        if ch == ',' && depth == 0 {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    out.push(cur);
    out
}

/// Python's `str.strip()` (its whitespace).
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// `float(text)`, or None ("****": Overwatch censors a number now and then).
pub fn num(text: &str) -> Option<f64> {
    let t = py_strip(text);
    if t.is_empty() {
        return None;
    }
    // (underscores only between digits)
    let b: Vec<char> = t.chars().collect();
    for (i, c) in b.iter().enumerate() {
        if *c == '_' && !(i > 0 && i + 1 < b.len() && b[i - 1].is_ascii_digit() && b[i + 1].is_ascii_digit()) {
            return None;
        }
    }
    let t: String = t.chars().filter(|c| *c != '_').collect();
    let low = t.to_ascii_lowercase();
    let body = low.trim_start_matches(['+', '-']);
    if matches!(body, "inf" | "infinity" | "nan") {
        return t.parse::<f64>().ok().or(Some(if low.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY }));
    }
    if !t.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')) {
        return None;
    }
    t.parse::<f64>().ok()
}

/// `events(text)`: each line as (event, fields).
pub fn events(text: &str) -> Vec<(String, Vec<String>)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^\x{feff}?\[[\d:]+\]\s*").unwrap());
    let mut out = Vec::new();
    for line in py_lines(text) {
        let l = py_strip(line);
        let l = re.replace(l, "").into_owned();
        if l.is_empty() {
            continue;
        }
        let mut fields: Vec<String> = split(&l).into_iter().map(|f| py_strip(&f).to_string()).collect();
        if fields.first().is_some_and(|f| f.is_empty()) {
            fields.remove(0);
        }
        if !fields.is_empty() {
            let rest = fields.split_off(1);
            out.push((fields.pop().unwrap(), rest));
        }
    }
    out
}

/// `str.splitlines()`.
fn py_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;
    while i < bytes.len() {
        let (at, c) = bytes[i];
        let brk = matches!(c, '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}');
        if brk {
            out.push(&text[start..at]);
            let mut next = at + c.len_utf8();
            if c == '\r' && i + 1 < bytes.len() && bytes[i + 1].1 == '\n' {
                i += 1;
                next += 1;
            }
            start = next;
        }
        i += 1;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Python's `sum()` of floats (3.12+: Neumaier's compensated sum).
pub fn py_sum(xs: impl IntoIterator<Item = f64>) -> f64 {
    let (mut f, mut c) = (0.0f64, 0.0f64);
    for x in xs {
        let t = f + x;
        if f.abs() >= x.abs() {
            c += (f - t) + x;
        } else {
            c += (x - t) + f;
        }
        f = t;
    }
    if c != 0.0 && c.is_finite() {
        f += c;
    }
    f
}

/// Python's `round(x)` (half to even) as an int.
pub fn py_round(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        (2.0 * (x / 2.0).round()) as i64
    } else {
        r as i64
    }
}

#[derive(Clone, Debug)]
enum F {
    T(String),
    N(f64),
}

impl F {
    fn n(&self) -> f64 {
        match self {
            F::N(x) => *x,
            F::T(_) => 0.0,
        }
    }
    fn t(&self) -> &str {
        match self {
            F::T(s) => s,
            F::N(_) => "",
        }
    }
}

struct Row(Vec<(&'static str, F)>);

impl Row {
    fn get(&self, k: &str) -> Option<&F> {
        self.0.iter().find(|(x, _)| *x == k).map(|x| &x.1)
    }
    fn n(&self, k: &str) -> f64 {
        self.get(k).map(F::n).unwrap_or(0.0)
    }
    fn t(&self, k: &str) -> String {
        self.get(k).map(|f| f.t().to_string()).unwrap_or_default()
    }
}

fn int_of(x: Option<f64>) -> i64 {
    match x {
        Some(v) if v != 0.0 && v.is_finite() => v.trunc() as i64,
        _ => 0,
    }
}

/// `parse(text)`: the log's last match: `{"map", "mode", "teams": [name 1,
/// name 2], "score": [1, 2], "ended", "players": [[team 1's], [team 2's]]}`,
/// each player `{"name", "hero" (the one played longest), kills, assists,
/// deaths, damage, healing}`. None if there's no match in it.
pub fn parse(text: &str) -> Option<Value> {
    let mut m: Option<(String, String, [String; 2], [i64; 2], bool)> = None;
    let mut stats: Vec<((String, String, String), Row)> = Vec::new();
    let mut last_time: Option<f64> = None;
    for (event, f) in events(text) {
        if event == "match_start" && f.len() >= 5 {
            m = Some((f[1].clone(), f[2].clone(), [f[3].clone(), f[4].clone()], [0, 0], false));
            stats.clear();
            last_time = None;
            continue;
        }
        let Some(mm) = m.as_mut() else { continue };
        if event == "match_end" && f.len() >= 4 {
            mm.3 = [int_of(num(&f[2])), int_of(num(&f[3]))];
            mm.4 = true;
        } else if event == "round_end" && f.len() >= 5 {
            mm.3 = [int_of(num(&f[3])), int_of(num(&f[4]))];
        } else if event == "player_stat" && f.len() >= 17 {
            let mut row: Vec<(&'static str, Option<F>)> = STAT_FIELDS
                .iter()
                .zip(f.iter())
                .map(|(k, v)| (*k, if is_text(k) { Some(F::T(v.clone())) } else { num(v).map(F::N) }))
                .collect();
            let get = |row: &Vec<(&str, Option<F>)>, k: &str| row.iter().find(|(x, _)| *x == k).and_then(|x| x.1.clone());
            if get(&row, "all_damage").is_none() {
                let v = get(&row, "hero_damage").map(|x| x.n()).unwrap_or(0.0) + get(&row, "barrier_damage").map(|x| x.n()).unwrap_or(0.0);
                if let Some(e) = row.iter_mut().find(|(x, _)| *x == "all_damage") {
                    e.1 = Some(F::N(v));
                }
            }
            let row = Row(row.into_iter().map(|(k, v)| (k, v.unwrap_or(F::N(0.0)))).collect());
            // (row["time"] is 0 when it was None; a text never: time isn't a text field)
            let t = row.n("time");
            if last_time != Some(t) {
                stats.clear();
                last_time = Some(t);
            }
            let k = (row.t("team"), row.t("name"), row.t("hero"));
            match stats.iter_mut().find(|(x, _)| *x == k) {
                Some(e) => e.1 = row,
                None => stats.push((k, row)),
            }
        }
    }
    let (map, mode, teams, score, ended) = m?;
    let mut players: Vec<Vec<Value>> = vec![vec![], vec![]];
    for (i, team) in teams.iter().enumerate() {
        let mut by_name: Vec<(String, Vec<&Row>)> = Vec::new();
        for (_, r) in &stats {
            let name = r.t("name");
            if r.t("team") == *team && !name.is_empty() {
                match by_name.iter_mut().find(|(n, _)| *n == name) {
                    Some(e) => e.1.push(r),
                    None => by_name.push((name, vec![r])),
                }
            }
        }
        let mut ps: Vec<(f64, Value)> = Vec::new();
        for (name, rows) in by_name {
            let total = |k: &str| py_round(py_sum(rows.iter().map(|r| r.n(k))));
            let mut hero_row = rows[0];
            for r in &rows[1..] {
                if r.n("time_played") > hero_row.n("time_played") {
                    hero_row = r;
                }
            }
            let time: f64 = py_sum(rows.iter().map(|r| r.n("time_played")));
            ps.push((
                time,
                json!({"name": name, "hero": hero_row.t("hero"), "kills": total("eliminations"),
                       "assists": total("offensive_assists") + total("defensive_assists"),
                       "deaths": total("deaths"), "damage": total("all_damage"), "healing": total("healing")}),
            ));
        }
        // (5 a side: whoever played the most, in case someone swapped in)
        ps.sort_by(|a, b| (-a.0).partial_cmp(&-b.0).unwrap_or(std::cmp::Ordering::Equal));
        players[i] = ps.into_iter().take(5).map(|x| x.1).collect();
    }
    Some(json!({"map": map, "mode": mode, "teams": teams, "score": score, "ended": ended, "players": players}))
}

/// `read_file(path)`.
pub fn read_file(path: &Path) -> std::io::Result<Option<Value>> {
    let b = std::fs::read(path)?;
    Ok(parse(&String::from_utf8_lossy(&b)))
}
