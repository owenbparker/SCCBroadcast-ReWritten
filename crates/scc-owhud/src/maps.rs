//! Port of apps/owhud/owhud/maps.py: Overwatch's maps and the map veto: the
//! competitive pool, OWCS's and NACE's rules for who bans and picks each map,
//! and what the map bans graphic (/map-bans) shows.
//!
//! The control panel keeps the veto in `config["map_bans"]`:
//!
//! ```text
//! rules     "owcs" or "nace" (see RULES)
//! team_a    "left" or "right": Team A, the higher seed
//! pool      {mode: [maps]}, or None for the current competitive pool
//! steps     [{"map"}]: what was chosen at each step of the veto, in order
//! results   ["left" / "right" / "draw" / ""]: who won each map played
//! ```
//!
//! OWCS: map 1 is Control, picked by the higher seed; after that the loser of
//! each map picks the next map, from a mode that hasn't been played yet
//! (once every mode has been played, from a mode not played since). A map is
//! never played twice. NACE (FACEIT's veto): each map has a fixed mode; teams
//! ban maps of that mode in turn, then one picks; the tiebreakers are the map
//! of that mode left over. A draw adds a map to the series.

use crate::config::Dirs;
use scc_core::pyjson::{py_str, truthy};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use unicode_normalization::UnicodeNormalization;

/// The graphic's columns, left to right (its mode icons).
pub const MODES: [&str; 5] = ["control", "hybrid", "escort", "push", "flashpoint"];

pub fn mode_name(mode: &str) -> &'static str {
    match mode {
        "control" => "Control",
        "hybrid" => "Hybrid",
        "escort" => "Escort",
        "push" => "Push",
        "flashpoint" => "Flashpoint",
        _ => "",
    }
}

/// `MODE_NAMES` as JSON.
pub fn mode_names() -> Value {
    let mut m = Map::new();
    for mode in MODES {
        m.insert(mode.into(), json!(mode_name(mode)));
    }
    Value::Object(m)
}

/// `ALL_MAPS`.
pub const ALL_MAPS: [(&str, &[&str]); 5] = [
    ("control", &["Antarctic Peninsula", "Busan", "Ilios", "Lijiang Tower", "Nepal", "Oasis", "Samoa"]),
    ("hybrid", &["Blizzard World", "Eichenwalde", "Hollywood", "King's Row", "Midtown", "Numbani", "Paraíso"]),
    (
        "escort",
        &["Circuit Royal", "Dorado", "Grímsvötn", "Havana", "Junkertown", "Rialto", "Route 66", "Shambali Monastery", "Watchpoint: Gibraltar"],
    ),
    ("push", &["Colosseo", "Esperança", "New Queen Street", "Runasapi"]),
    ("flashpoint", &["Aatlis", "New Junk City", "Suravasa"]),
];

/// The current competitive pool (OWCS 2026 Stage 3, October 2026).
pub const CURRENT_POOL: [(&str, &[&str]); 5] = [
    ("control", &["Busan", "Ilios", "Oasis"]),
    ("hybrid", &["Eichenwalde", "Midtown", "Paraíso"]),
    ("escort", &["Grímsvötn", "Havana", "Route 66"]),
    ("push", &["Esperança", "New Queen Street", "Runasapi"]),
    ("flashpoint", &["Aatlis", "New Junk City", "Suravasa"]),
];

pub const RULES: [(&str, &str); 2] = [("owcs", "OWCS"), ("nace", "NACE")];

fn table(t: &[(&str, &[&str])]) -> Value {
    let mut m = Map::new();
    for (mode, maps) in t {
        m.insert((*mode).into(), json!(maps));
    }
    Value::Object(m)
}

pub fn all_maps_json() -> Value {
    table(&ALL_MAPS)
}

pub fn current_pool_json() -> Value {
    table(&CURRENT_POOL)
}

pub fn rules_json() -> Value {
    let mut m = Map::new();
    for (k, v) in RULES {
        m.insert(k.into(), json!(v));
    }
    Value::Object(m)
}

fn all_of(mode: &str) -> &'static [&'static str] {
    ALL_MAPS.iter().find(|(m, _)| *m == mode).map(|x| x.1).unwrap_or(&[])
}

/// Every map in `MODE_OF`'s order (by mode, then name).
pub fn every_map() -> impl Iterator<Item = &'static str> {
    ALL_MAPS.iter().flat_map(|(_, maps)| maps.iter().copied())
}

/// `MODE_OF[name]`.
pub fn mode_of(name: &str) -> Option<&'static str> {
    ALL_MAPS.iter().find(|(_, maps)| maps.contains(&name)).map(|x| x.0)
}

/// NACE: each map of a first to 2 / 3 / 4: (mode, the bans in order, who
/// picks the map); a pick of None is a tiebreaker.
pub fn nace(ft: i64) -> &'static [(&'static str, &'static str, Option<&'static str>)] {
    const N2: [(&str, &str, Option<&str>); 4] =
        [("control", "AB", Some("A")), ("hybrid", "BA", Some("B")), ("escort", "AB", Some("A")), ("flashpoint", "", Some("A"))];
    const N3: [(&str, &str, Option<&str>); 7] = [
        ("control", "AB", Some("A")),
        ("hybrid", "BA", Some("B")),
        ("push", "B", Some("A")),
        ("flashpoint", "", Some("B")),
        ("escort", "AB", Some("A")),
        ("control", "", None),
        ("push", "", None),
    ];
    const N4: [(&str, &str, Option<&str>); 10] = [
        ("control", "AB", Some("A")),
        ("hybrid", "BA", Some("B")),
        ("push", "B", Some("A")),
        ("flashpoint", "", Some("B")),
        ("escort", "AB", Some("A")),
        ("control", "A", Some("B")),
        ("escort", "B", Some("A")),
        ("push", "", None),
        ("escort", "", None),
        ("control", "", None),
    ];
    match ft {
        2 => &N2,
        3 => &N3,
        _ => &N4,
    }
}

/// `slug(name)`: "Watchpoint: Gibraltar" -> "watchpoint-gibraltar".
pub fn slug(name: &str) -> String {
    let plain: String = name.nfkd().filter(|c| c.is_ascii()).collect();
    let low = plain.to_lowercase().replace('\'', "");
    let mut out = String::new();
    let mut dash = false;
    for c in low.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c);
        } else {
            dash = true;
        }
    }
    out
}

/// `find(name)`: a map's proper name from any spelling (case, accents), or None.
pub fn find(name: &str) -> Option<&'static str> {
    let s = slug(name);
    every_map().find(|m| slug(m) == s)
}

/// `find(value)` of a JSON value (`str(value)`).
pub fn find_v(v: &Value) -> Option<&'static str> {
    find(&py_str(v))
}

pub fn other(side: &str) -> &'static str {
    if side == "left" {
        "right"
    } else {
        "left"
    }
}

/// `x in chosen`: a list's items, a string's substrings, a dict's keys.
fn py_in(x: &str, chosen: &Value) -> bool {
    match chosen {
        Value::Array(a) => a.iter().any(|v| v.as_str() == Some(x)),
        Value::String(s) => s.contains(x),
        Value::Object(o) => o.contains_key(x),
        _ => false,
    }
}

/// The pool by mode, in `MODES` order.
pub type Pool = Vec<(&'static str, Vec<&'static str>)>;

fn pool_of<'a>(pool: &'a Pool, mode: &str) -> &'a [&'static str] {
    pool.iter().find(|(m, _)| *m == mode).map(|x| x.1.as_slice()).unwrap_or(&[])
}

/// `settings(cfg)`: (rules, team_a, pool).
pub fn settings(cfg: &Value) -> (&'static str, &'static str, Pool) {
    let mb = cfg.get("map_bans").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let rules = match mb.get("rules").and_then(Value::as_str) {
        Some("nace") => "nace",
        _ => "owcs",
    };
    let team_a = if mb.get("team_a").and_then(Value::as_str) == Some("right") { "right" } else { "left" };
    let p = mb.get("pool").filter(|v| truthy(v)).cloned().unwrap_or_else(current_pool_json);
    let mut pool = Vec::new();
    for mode in MODES {
        let chosen = p.get(mode).filter(|v| truthy(v)).cloned().unwrap_or(json!([]));
        pool.push((mode, all_of(mode).iter().copied().filter(|m| py_in(m, &chosen)).collect()));
    }
    (rules, team_a, pool)
}

/// The pool as JSON.
pub fn pool_json(pool: &Pool) -> Value {
    let mut m = Map::new();
    for (mode, maps) in pool {
        m.insert((*mode).into(), json!(maps));
    }
    Value::Object(m)
}

/// `int(cfg.get("first_to") or 3)`'s error, if any (Python raises it from
/// every view of the series: the HUD answers it as an error).
pub fn first_to_error(cfg: &Value) -> Option<String> {
    let v = cfg.get("first_to").cloned().unwrap_or(Value::Null);
    if truthy(&v) {
        crate::py::to_int(&v).err().map(|e| e.to_string())
    } else {
        None
    }
}

/// `first_to(cfg)`: 2, 3 or 4.
pub fn first_to(cfg: &Value) -> i64 {
    let v = cfg.get("first_to").cloned().unwrap_or(Value::Null);
    let n = if truthy(&v) { crate::py::to_int(&v).unwrap_or(3) } else { 3 };
    n.clamp(2, 4)
}

pub fn series_over(results: &[String], ft: i64) -> bool {
    ["left", "right"].iter().any(|s| results.iter().filter(|r| r == s).count() as i64 >= ft)
}

fn clean_results(mb: &Value) -> Vec<String> {
    mb.get("results")
        .filter(|v| truthy(v))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|r| match r.as_str() {
                    Some(s @ ("left" | "right" | "draw")) => s.to_string(),
                    _ => String::new(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn s_str<'a>(s: &'a Value, k: &str) -> &'a str {
    s.get(k).and_then(Value::as_str).unwrap_or("")
}

/// `steps(cfg)`: the veto, step by step: `[{"n", "action" ("ban" / "pick" /
/// "decider"), "team" (whose turn, or None: not known yet), "mode", "map",
/// "options", "map_no", "winner"}]`, up to the last map the series can need.
pub fn steps(cfg: &Value) -> Vec<Value> {
    let (rules, team_a, pool) = settings(cfg);
    let ft = first_to(cfg);
    let mb = cfg.get("map_bans").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let saved: Vec<Value> = mb
        .get("steps")
        .filter(|v| truthy(v))
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|s| if s.is_object() { s.get("map").cloned().unwrap_or(Value::Null) } else { json!("") }).collect())
        .unwrap_or_default();
    let results = clean_results(&mb);
    let who = |t: &str| if t == "A" { team_a } else { other(team_a) };
    let mut out: Vec<Value> = Vec::new();
    let mut banned: Vec<&str> = Vec::new();
    let mut picked: Vec<&str> = Vec::new();
    let mut played_modes: Vec<String> = Vec::new();
    let maps_needed = 2 * ft - 1 + results.iter().filter(|r| *r == "draw").count() as i64;

    let choose = |i: usize, options: &[&'static str]| -> &'static str {
        let m = if i < saved.len() && truthy(&saved[i]) { find_v(&saved[i]) } else { None };
        match m {
            Some(m) if options.contains(&m) => m,
            _ => "",
        }
    };
    let add = |out: &mut Vec<Value>, action: &str, team: Option<&str>, mode: Option<&str>, options: Vec<&'static str>, map_no: Option<i64>| {
        let i = out.len();
        let mut s = Map::new();
        s.insert("n".into(), json!(i + 1));
        s.insert("action".into(), json!(action));
        s.insert("team".into(), json!(team));
        s.insert("mode".into(), json!(mode));
        let chosen = choose(i, &options);
        s.insert("options".into(), json!(options));
        s.insert("map".into(), json!(chosen));
        s.insert("map_no".into(), json!(map_no));
        if let Some(no) = map_no {
            let w = results.get((no - 1) as usize).cloned().unwrap_or_default();
            s.insert("winner".into(), json!(w));
        }
        out.push(Value::Object(s));
    };

    if rules == "owcs" {
        let mut prev: Option<Value> = None;
        for k in 1..=maps_needed.min(12) {
            let (team, modes): (Option<&str>, Vec<&str>) = if k == 1 {
                (Some(team_a), vec!["control"])
            } else {
                let p = prev.as_ref().unwrap();
                let w = s_str(p, "winner");
                let pt = p.get("team").and_then(Value::as_str);
                let team = if w == "left" || w == "right" {
                    Some(other(w))
                } else if w == "draw" && pt.is_some_and(|t| !t.is_empty()) {
                    Some(other(pt.unwrap()))
                } else {
                    None
                };
                let start = played_modes.len() - played_modes.len() % MODES.len();
                let this_round = &played_modes[start..];
                let mut modes: Vec<&str> =
                    MODES.iter().copied().filter(|m| !this_round.iter().any(|x| x == m) && !pool_of(&pool, m).is_empty()).collect();
                if modes.is_empty() {
                    modes = MODES.iter().copied().filter(|m| !pool_of(&pool, m).is_empty()).collect();
                }
                (team, modes)
            };
            let mut options: Vec<&'static str> =
                modes.iter().flat_map(|m| pool_of(&pool, m).iter().copied()).filter(|m| !picked.contains(m)).collect();
            if options.is_empty() {
                // (every map of those modes played: they can come back)
                options = modes.iter().flat_map(|m| pool_of(&pool, m).iter().copied()).collect();
            }
            add(&mut out, "pick", team, if k == 1 { Some("control") } else { None }, options, Some(k));
            let s = out.last_mut().unwrap();
            let map = s_str(s, "map").to_string();
            if !map.is_empty() {
                let m = find(&map).unwrap();
                s["mode"] = json!(mode_of(m));
                picked.push(m);
            }
            let mode = s.get("mode").and_then(Value::as_str).filter(|m| !m.is_empty()).unwrap_or("?").to_string();
            played_modes.push(mode);
            prev = Some(s.clone());
        }
    } else {
        let plan = nace(ft);
        for (k, (mode, bans, pick)) in plan.iter().take(maps_needed.max(0) as usize).enumerate() {
            let k = k as i64 + 1;
            for t in bans.chars() {
                let options: Vec<&'static str> =
                    pool_of(&pool, mode).iter().copied().filter(|m| !banned.contains(m) && !picked.contains(m)).collect();
                add(&mut out, "ban", Some(who(&t.to_string())), Some(mode), options, None);
                let map = s_str(out.last().unwrap(), "map");
                if !map.is_empty() {
                    banned.push(find(map).unwrap());
                }
            }
            let left: Vec<&'static str> =
                pool_of(&pool, mode).iter().copied().filter(|m| !banned.contains(m) && !picked.contains(m)).collect();
            let options = if left.is_empty() { pool_of(&pool, mode).iter().copied().filter(|m| !picked.contains(m)).collect() } else { left };
            add(&mut out, if pick.is_some() { "pick" } else { "decider" }, pick.map(who), Some(mode), options, Some(k));
            let s = out.last_mut().unwrap();
            let opts = s["options"].as_array().cloned().unwrap_or_default();
            if s_str(s, "map").is_empty() && opts.len() == 1 {
                s["map"] = opts[0].clone();
                s["auto"] = json!(true);
            }
            let map = s_str(s, "map");
            if !map.is_empty() {
                picked.push(find(map).unwrap());
            }
        }
    }
    out
}

/// `series(cfg)`: the maps of the series in order (`[{"no", "map", "mode",
/// "picked_by", "winner"}]`), the score, and which map is being played now.
pub fn series(cfg: &Value) -> Value {
    series_of(cfg, &steps(cfg))
}

/// `series` from steps already worked out.
pub fn series_of(cfg: &Value, st: &[Value]) -> Value {
    let ft = first_to(cfg);
    let maps: Vec<Value> = st
        .iter()
        .filter(|s| truthy(s.get("map_no").unwrap_or(&Value::Null)))
        .map(|s| {
            let mode = s.get("mode").filter(|m| truthy(m)).cloned().unwrap_or(json!(""));
            let picked_by = if s_str(s, "action") == "pick" { s["team"].clone() } else { Value::Null };
            json!({"no": s["map_no"], "map": s["map"], "mode": mode, "picked_by": picked_by, "winner": s["winner"]})
        })
        .collect();
    let results: Vec<String> = maps.iter().map(|m| s_str(m, "winner").to_string()).collect();
    let left = results.iter().filter(|r| *r == "left").count() as i64;
    let right = results.iter().filter(|r| *r == "right").count() as i64;
    let over = series_over(&results, ft);
    let current = if over { None } else { maps.iter().find(|m| s_str(m, "winner").is_empty()).map(|m| m["no"].clone()) };
    let winner = if left >= ft {
        json!("left")
    } else if right >= ft {
        json!("right")
    } else {
        Value::Null
    };
    json!({"maps": maps, "score": {"left": left, "right": right}, "first_to": ft, "over": over,
           "winner": winner, "current": current.unwrap_or(Value::Null)})
}

/// `set_result(cfg, side, delta)`: +1: `side` won the map being played (or
/// "draw"); -1: undo `side`'s last win. Returns the new results list.
pub fn set_result(cfg: &Value, side: &str, delta: i64) -> Vec<String> {
    let mb = cfg.get("map_bans").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let mut results = clean_results(&mb);
    if delta > 0 {
        if series_over(&results, first_to(cfg)) {
            return results;
        }
        match results.iter().position(|r| r.is_empty()) {
            Some(i) => results[i] = side.to_string(),
            None => results.push(side.to_string()),
        }
    } else if let Some(i) = results.iter().rposition(|r| r == side) {
        results[i] = String::new();
    }
    while results.last().is_some_and(|r| r.is_empty()) {
        results.pop();
    }
    results
}

/// `art(name)`: (path on disk, the name is on the picture) for a map's
/// picture, or (None, false).
pub fn art(dirs: &Dirs, name: &str) -> (Option<PathBuf>, bool) {
    let s = slug(name);
    for (folder, named) in [(dirs.uploads(), false), (dirs.art(), true)] {
        for ext in [".png", ".jpg", ".webp"] {
            let p = folder.join(format!("{}{}", s, ext));
            if p.is_file() {
                return (Some(p), named);
            }
        }
    }
    (None, false)
}

fn mtime(p: &std::path::Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64() as i64)
        .unwrap_or(0)
}

/// `view(cfg)`: what the map bans graphic shows: the pool by mode, each
/// map's state, and the series.
pub fn view(dirs: &Dirs, cfg: &Value) -> Value {
    let (rules, _team_a, pool) = settings(cfg);
    let st = steps(cfg);
    let ser = series_of(cfg, &st);
    let mut state: Vec<(String, Map<String, Value>)> = Vec::new();
    for s in &st {
        let map = s_str(s, "map");
        if map.is_empty() {
            continue;
        }
        let mut m = Map::new();
        if s_str(s, "action") == "ban" {
            m.insert("state".into(), json!("ban"));
            m.insert("team".into(), s["team"].clone());
        } else {
            let w = s_str(s, "winner");
            let st = if !w.is_empty() {
                "won"
            } else if s["map_no"] == ser["current"] {
                "next"
            } else {
                "picked"
            };
            m.insert("state".into(), json!(st));
            m.insert("team".into(), if w == "left" || w == "right" { json!(w) } else { Value::Null });
            m.insert("draw".into(), json!(w == "draw"));
            m.insert("picked_by".into(), s["team"].clone());
            m.insert("map_no".into(), s["map_no"].clone());
        }
        match state.iter_mut().find(|(k, _)| k == map) {
            Some(e) => e.1 = m,
            None => state.push((map.to_string(), m)),
        }
    }
    let mut columns = Vec::new();
    for mode in MODES {
        let mut tiles = Vec::new();
        for m in pool_of(&pool, mode) {
            let (path, named) = art(dirs, m);
            let src = path.map(|p| format!("/map-art/{}?v={}", slug(m), mtime(&p))).unwrap_or_default();
            let mut t = Map::new();
            t.insert("map".into(), json!(m));
            t.insert("art".into(), json!(src));
            t.insert("named".into(), json!(named));
            t.insert("state".into(), json!("open"));
            if let Some((_, st)) = state.iter().find(|(k, _)| k == m) {
                for (k, v) in st {
                    t.insert(k.clone(), v.clone());
                }
            }
            tiles.push(Value::Object(t));
        }
        columns.push(json!({"mode": mode, "name": mode_name(mode), "maps": tiles}));
    }
    json!({"rules": rules, "columns": columns, "series": ser})
}
