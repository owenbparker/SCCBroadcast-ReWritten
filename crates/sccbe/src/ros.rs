//! Port of sccbe/ros.py: run of show, the evening's segments on the left of
//! Control.
//!
//! Built by hand from TEMPLATES, one or more per game (Settings > Run of show):
//!
//! ```text
//! template = {"id", "name", "game": "val" | "lol" | ... | "any", "best_of": 3,
//!             "blocks": [{"id", "name", "color", "repeat": False,   # True: once per map in the series
//!                         "segments": [{"id", "title", "notes", "color",
//!                                       "mins": 15, "game": False, "skip_last": False,
//!                                       "graphics": ["Caster L3", ...]}]}]}
//! ```
//!
//! Tonight's SHOW is a template laid out for the newest match in the GFX
//! Engine's Schedule; times are worked out, not stored (see [`timeline`]).
//! Templates travel between PCs as .sccros files ([`export_doc`] /
//! [`read_doc`]).

use chrono::{Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use parking_lot::Mutex;
use regex::Regex;
use scc_core::pyjson::{self, truthy};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const GAMES: [(&str, &str); 10] = [
    ("lol", "League of Legends"),
    ("val", "VALORANT"),
    ("cod", "Call of Duty"),
    ("rl", "Rocket League"),
    ("smash", "Smash"),
    ("ow", "Overwatch"),
    ("r6", "Rainbow Six Siege"),
    ("eafc", "EA SPORTS FC"),
    ("cs2", "Counter-Strike 2"),
    ("any", "Any game"),
];
pub const COLOURS: [&str; 7] = ["#ffffff", "#ffd60a", "#64d2ff", "#30d158", "#ff9f0a", "#ff375f", "#bf5af2"];
pub const FORMAT: &str = "scc-ros";
pub const FORMAT_VERSION: i64 = 1;
pub const EXT: &str = ".sccros";

fn game_words() -> &'static [(&'static str, Regex)] {
    static W: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    W.get_or_init(|| {
        [
            ("lol", r"league|\blol\b"),
            ("val", r"valorant|\bval\b"),
            ("cod", r"call of duty|\bcod\b|\bcdl\b"),
            ("rl", r"rocket"),
            ("smash", r"smash"),
            ("ow", r"overwatch|\bow\b"),
            ("r6", r"rainbow|siege|\br6\b"),
            ("eafc", r"ea ?sports ?fc|\beafc|\bea fc\b|fifa|\bfc ?2[4-9]\b"),
            ("cs2", r"counter.?strike|\bcs ?2\b|\bcs:? ?go\b"),
        ]
        .iter()
        .map(|(k, p)| (*k, Regex::new(p).unwrap()))
        .collect()
    })
}

pub fn games_json() -> Value {
    Value::Object(GAMES.iter().map(|(k, v)| (k.to_string(), json!(v))).collect())
}

fn is_game(g: &str) -> bool {
    GAMES.iter().any(|(k, _)| *k == g)
}

/// `uuid.uuid4().hex[:10]`.
pub fn new_id() -> String {
    use rand::Rng;
    let mut r = rand::rng();
    (0..10).map(|_| std::char::from_digit(r.random_range(0..16), 16).unwrap()).collect()
}

/// `game_of(text)`: "ROCKET LEAGUE | PLAYOFFS" -> "rl" ("" when it doesn't say).
pub fn game_of(text: &str) -> String {
    let t = text.to_lowercase();
    for (k, re) in game_words() {
        if re.is_match(&t) {
            return k.to_string();
        }
    }
    String::new()
}

/// `str(v or "")`.
pub fn pys(v: &Value) -> String {
    if !truthy(v) {
        String::new()
    } else {
        pyjson::py_str(v)
    }
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `_str(v, n)`: `str(v or "").strip()[:n]`.
pub fn s_(v: &Value, n: usize) -> String {
    cut(pys(v).trim(), n)
}

fn g<'a>(v: &'a Value, k: &str) -> &'a Value {
    scc_core::util::get(v, k)
}

fn colour_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^#[0-9a-fA-F]{6}$").unwrap())
}

fn colour(v: &Value, default: &str) -> String {
    let s = pys(v);
    if colour_re().is_match(&s) {
        s
    } else {
        default.to_string()
    }
}

/// Items of a value Python would iterate as a list (`x or []`).
fn items(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
        Value::Object(o) => o.keys().map(|k| Value::String(k.clone())).collect(),
        _ => vec![],
    }
}

/// `int(x)` the Python way, or None (ValueError/TypeError).
pub fn py_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::Bool(b) => Some(*b as i64),
        Value::String(s) => s.trim().replace('_', "").parse::<i64>().ok(),
        _ => None,
    }
}

/// `float(x)` the Python way, or None.
pub fn py_float(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::String(s) => {
            let t = s.trim().to_ascii_lowercase();
            match t.as_str() {
                "nan" | "+nan" | "-nan" => Some(f64::NAN),
                "inf" | "+inf" | "infinity" | "+infinity" => Some(f64::INFINITY),
                "-inf" | "-infinity" => Some(f64::NEG_INFINITY),
                _ => t.replace('_', "").parse::<f64>().ok(),
            }
        }
        _ => None,
    }
}

fn or_v<'a>(a: &'a Value, b: &'a Value) -> &'a Value {
    if truthy(a) {
        a
    } else {
        b
    }
}

fn clean_segment(s: &Value) -> Value {
    let mins = py_float(or_v(g(s, "mins"), &json!(0))).map(|m| 0.0f64.max(600.0f64.min(m))).unwrap_or(0.0);
    let mins = if mins.is_nan() { 0.0 } else { mins };
    let graphics: Vec<Value> =
        items(g(s, "graphics")).iter().map(|x| s_(x, 80)).filter(|x| !x.is_empty()).take(12).map(Value::String).collect();
    let id = s_(g(s, "id"), 20);
    let title = s_(g(s, "title"), 120);
    json!({"id": if id.is_empty() { new_id() } else { id },
           "title": if title.is_empty() { "Segment".to_string() } else { title },
           "notes": s_(g(s, "notes"), 300), "color": colour(g(s, "color"), "#ffffff"),
           "mins": mins, "game": truthy(g(s, "game")), "skip_last": truthy(g(s, "skip_last")),
           "graphics": graphics})
}

/// `clean_template(t)`.
pub fn clean_template(t: &Value) -> Value {
    let empty = json!({});
    let t = if t.is_object() { t } else { &empty };
    let game = g(t, "game").as_str().filter(|x| is_game(x)).unwrap_or("any").to_string();
    let best_of = py_int(or_v(g(t, "best_of"), &json!(3))).map(|b| b.clamp(1, 9)).unwrap_or(3);
    let mut blocks = vec![];
    let bl = g(t, "blocks").as_array().cloned().unwrap_or_default();
    for b in bl.iter().take(40) {
        if !b.is_object() {
            continue;
        }
        let mut segs = vec![];
        let sl = g(b, "segments").as_array().cloned().unwrap_or_default();
        for s in sl.iter().take(80) {
            if !s.is_object() {
                continue;
            }
            segs.push(clean_segment(s));
        }
        let id = s_(g(b, "id"), 20);
        let name = s_(g(b, "name"), 60);
        blocks.push(json!({"id": if id.is_empty() { new_id() } else { id },
                           "name": if name.is_empty() { "Block".to_string() } else { name },
                           "color": colour(g(b, "color"), "#bf5af2"), "repeat": truthy(g(b, "repeat")), "segments": segs}));
    }
    let id = s_(g(t, "id"), 20);
    let name = s_(g(t, "name"), 80);
    json!({"id": if id.is_empty() { new_id() } else { id },
           "name": if name.is_empty() { "Run of show".to_string() } else { name },
           "game": game, "best_of": best_of, "blocks": blocks})
}

fn seg(title: &str, mins: i64, color: &str, notes: &str, graphics: &[&str]) -> Value {
    json!({"id": new_id(), "title": title, "mins": mins, "color": color, "notes": notes, "graphics": graphics})
}

/// `starter_template(game, best_of)`: a first template to start from.
pub fn starter_template(game: &str, best_of: i64) -> Value {
    let name = GAMES.iter().find(|(k, _)| *k == game).map(|(_, v)| *v).unwrap_or("Show");
    let mut map = seg("Map {{Map.N}}", 40, "#30d158", "Live game", &["Scorebug"]);
    map["game"] = json!(true);
    let mut between = seg("Between maps", 5, "#ff9f0a", "Skipped after the last map", &["Sponsor board"]);
    between["skip_last"] = json!(true);
    clean_template(&json!({
        "name": format!("{} · Best of {}", name, best_of), "game": game, "best_of": best_of,
        "blocks": [
            {"name": "Pre-show", "color": "#bf5af2", "segments": [
                seg("Countdown", 15, "#bf5af2", "Starting soon, sponsors", &["Countdown bug"]),
                seg("Desk · Casters", 10, "#ffffff", "Casters introduce {{Match.TeamA}} vs {{Match.TeamB}}", &["Caster L3"])]},
            {"name": "Match", "color": "#64d2ff", "repeat": true, "segments": [map, between]},
            {"name": "Post-show", "color": "#bf5af2", "segments": [
                seg("Wrap-up", 10, "#bf5af2", "Result, standings, what's next", &["Standings"])]},
        ]}))
}

/// `fill(text, match, map_n)`.
pub fn fill(text: &str, m: &Value, map_n: Option<i64>) -> String {
    let mut out = text.to_string();
    let or = |k: &str, d: &str| {
        let s = pys(g(m, k));
        if s.is_empty() {
            d.to_string()
        } else {
            s
        }
    };
    let mut pairs = vec![
        ("Match.TeamA", or("team1", "Team A")),
        ("Match.TeamB", or("team2", "Team B")),
        ("Match.BestOf", pys(g(m, "best_of"))),
        ("Match.Game", pys(g(m, "game"))),
        ("Match.Tournament", pys(g(m, "tournament"))),
        ("Match.Start", pys(g(m, "time"))),
    ];
    if let Some(n) = map_n {
        pairs.push(("Map.N", n.to_string()));
    }
    for (k, v) in pairs {
        out = out.replace(&format!("{{{{{}}}}}", k), &v);
    }
    out
}

/// `match_key(m)`.
pub fn match_key(m: &Value) -> String {
    ["date", "time", "team1", "team2", "game"].iter().map(|k| pys(g(m, k))).collect::<Vec<_>>().join("|")
}

/// `build_show(template, match)`.
pub fn build_show(template: Option<&Value>, m: &Value) -> Value {
    let mut m = if m.is_object() { m.clone() } else { json!({}) };
    let mut segs = vec![];
    if let Some(t) = template {
        let bo = or_v(g(&m, "best_of"), or_v(g(t, "best_of"), &json!(1))).clone();
        let best_of = py_int(&bo).unwrap_or(1);
        m["best_of"] = json!(best_of);
        for b in g(t, "blocks").as_array().into_iter().flatten() {
            let rounds: Vec<Option<i64>> =
                if truthy(g(b, "repeat")) { (1..=best_of).map(Some).collect() } else { vec![None] };
            for n in rounds {
                for s in g(b, "segments").as_array().into_iter().flatten() {
                    if n.is_some() && truthy(g(s, "skip_last")) && n == Some(best_of) {
                        continue;
                    }
                    segs.push(json!({"id": new_id(), "title": fill(&pys(g(s, "title")), &m, n),
                                     "notes": fill(&pys(g(s, "notes")), &m, n), "color": g(s, "color"),
                                     "mins": g(s, "mins"), "game": g(s, "game"), "graphics": g(s, "graphics"),
                                     "block": g(b, "name"), "block_color": g(b, "color"), "map": n}));
                }
            }
        }
    }
    let key = match_key(&m);
    json!({"template_id": template.map(|t| g(t, "id").clone()).unwrap_or(json!("")),
           "template_name": template.map(|t| g(t, "name").clone()).unwrap_or(json!("")),
           "match": m, "match_key": key, "segments": segs, "current": -1,
           "times": {}, "built": scc_core::util::now()})
}

/// `datetime.fromisoformat(f"{date}T{time}")` (the forms the Schedule
/// writes), as a naive local date-time.
pub fn from_iso(date: &str, time: &str) -> Option<NaiveDateTime> {
    let d = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok().filter(|_| date.len() == 10)?;
    let t = time;
    let tm = match t.len() {
        2 => NaiveTime::from_hms_opt(t.parse().ok()?, 0, 0),
        4 if !t.contains(':') => NaiveTime::parse_from_str(t, "%H%M").ok(),
        5 => NaiveTime::parse_from_str(t, "%H:%M").ok(),
        6 if !t.contains(':') => NaiveTime::parse_from_str(t, "%H%M%S").ok(),
        8 => NaiveTime::parse_from_str(t, "%H:%M:%S").ok(),
        n if n > 8 => NaiveTime::parse_from_str(t, "%H:%M:%S%.f").ok(),
        _ => None,
    }?;
    if !t.chars().take(2).all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(NaiveDateTime::new(d, tm))
}

fn local_ts(dt: &NaiveDateTime) -> f64 {
    match Local.from_local_datetime(dt).earliest() {
        Some(x) => x.timestamp() as f64 + dt.and_utc().timestamp_subsec_micros() as f64 / 1e6,
        None => dt.and_utc().timestamp() as f64,
    }
}

/// `pick_match(matches, now)`: the next match still to come in the
/// Schedule (else the last one listed).
pub fn pick_match(matches: &[Value], now: Option<NaiveDateTime>) -> Option<Value> {
    let now = now.unwrap_or_else(|| Local::now().naive_local());
    let mut best: Option<&Value> = None;
    let mut best_t: Option<NaiveDateTime> = None;
    for m in matches {
        let time = {
            let s = pys(g(m, "time"));
            if s.is_empty() {
                "00:00".to_string()
            } else {
                s
            }
        };
        let date = match g(m, "date") {
            Value::Null => "None".to_string(),
            v => pyjson::py_str(v),
        };
        let Some(t) = from_iso(&date, &time) else { continue };
        if t.date() >= now.date() && best_t.map(|b| t < b).unwrap_or(true) {
            best = Some(m);
            best_t = Some(t);
        }
    }
    if best.is_none() && !matches.is_empty() {
        best = matches.last();
    }
    best.map(|b| if b.is_object() { b.clone() } else { json!({}) })
}

/// `series_over(show, scores)`.
pub fn series_over(show: &Value, scores: &[i64]) -> bool {
    let best_of = py_int(or_v(g(g(show, "match"), "best_of"), &json!(1))).unwrap_or(1);
    let need = best_of.div_euclid(2) + 1;
    !scores.is_empty() && scores.iter().copied().max().unwrap_or(0) >= need
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

fn current(show: &Value) -> i64 {
    g(show, "current").as_i64().unwrap_or(-1)
}

/// `timeline(show, now)`: each segment's start and end (epoch seconds) and
/// whether it's an estimate.
pub fn timeline(show: &Value, now: Option<f64>) -> Vec<Value> {
    let now = now.unwrap_or_else(scc_core::util::now);
    let empty = vec![];
    let segs = g(show, "segments").as_array().unwrap_or(&empty);
    let times = g(show, "times");
    let m = g(show, "match");
    let date = match g(m, "date") {
        Value::Null => "None".to_string(),
        v => pyjson::py_str(v),
    };
    let time = match g(m, "time") {
        Value::Null => "None".to_string(),
        v => pyjson::py_str(v),
    };
    let mut start = from_iso(&date, &time).map(|dt| local_ts(&dt));
    if let Some(st) = start.as_mut() {
        let first_map = segs.iter().position(|x| truthy(g(x, "map"))).unwrap_or(0);
        *st -= segs[..first_map].iter().map(|x| num(g(x, "mins"))).sum::<f64>() * 60.0;
    }
    // (`start or now`: a start of exactly 0 counts as none)
    let start = start.filter(|s| *s != 0.0);
    let cur = current(show);
    let mut out = vec![];
    let mut t: Option<f64> = None;
    let mut est = false;
    for (i, s) in segs.iter().enumerate() {
        let real = g(times, g(s, "id").as_str().unwrap_or(""));
        let (begin, b_est) = if truthy(g(real, "start")) {
            (num(g(real, "start")), false)
        } else {
            (t.unwrap_or(start.unwrap_or(now)), est || (t.is_none() && start.is_none()))
        };
        let (end, e_est) = if truthy(g(real, "end")) {
            (num(g(real, "end")), false)
        } else {
            let mut end = begin + num(g(s, "mins")) * 60.0;
            if i as i64 == cur && end < now {
                end = now;
            }
            (end, b_est || truthy(g(s, "game")) || i as i64 == cur)
        };
        out.push(json!({"start": begin, "end": end, "est_start": b_est, "est_end": e_est}));
        t = Some(end);
        est = e_est;
    }
    out
}

fn clock(t: f64) -> String {
    let dt = Local.timestamp_opt(t.floor() as i64, 0).single().unwrap_or_else(Local::now);
    let s = dt.format("%I:%M %p").to_string();
    s.trim_start_matches('0').to_string()
}

/// Python `str(round(x))` (round half to even).
fn round_str(x: f64) -> String {
    format!("{}", x.round_ties_even() as i64)
}

/// `graphic_rows(show, now)`: the GFX Engine's "Run of show" table.
pub fn graphic_rows(show: &Value, now: Option<f64>) -> Vec<(String, String)> {
    let r = |a: &str, b: &str| (a.to_string(), b.to_string());
    let segs = match g(show, "segments").as_array() {
        Some(s) if !s.is_empty() && truthy(show) => s,
        _ => return vec![r("Shown", "")],
    };
    let n = segs.len() as i64;
    let tl = timeline(show, now);
    let cur = current(show);
    let title = |i: i64| -> String {
        if 0 <= i && i < n {
            pys(g(&segs[i as usize], "title")).to_uppercase()
        } else {
            String::new()
        }
    };
    let now_i = if 0 <= cur && cur < n { cur } else { -1 };
    let nxt = if now_i >= 0 {
        now_i + 1
    } else if cur < 0 {
        0
    } else {
        n
    };
    let mut rows = vec![r("Shown", "1"), r("Now", &title(now_i)), r("Next", &title(nxt)), r("Later", &title(nxt + 1))];
    for (k, v) in [("Now", title(now_i)), ("Next", title(nxt)), ("Later", title(nxt + 1))] {
        rows.push((format!("{} text", k), if v.is_empty() { String::new() } else { format!("{} - {}", k.to_uppercase(), v) }));
    }
    for (k, i) in [("Now", now_i), ("Next", nxt), ("Later", nxt + 1)] {
        rows.push((format!("{} time", k), if 0 <= i && i < n { clock(num(&tl[i as usize]["start"])) } else { String::new() }));
    }
    rows.push(r("Now ends", &if now_i >= 0 { round_str(num(&tl[now_i as usize]["end"])) } else { String::new() }));
    rows.push(r("Next at", &if nxt < n { round_str(num(&tl[nxt as usize]["start"])) } else { String::new() }));
    let first = if cur >= 0 { cur + 1 } else { 0 };
    let any_game = segs.iter().any(|x| truthy(g(x, "game")));
    let is_map = |x: &Value| if any_game { truthy(g(x, "map")) && truthy(g(x, "game")) } else { truthy(g(x, "map")) };
    let nm = (first.max(0)..n).find(|i| is_map(&segs[*i as usize]));
    let (label, at) = if let Some(nm) = nm {
        (format!("MAP {}", pys(g(&segs[nm as usize], "map"))), num(&tl[nm as usize]["start"]))
    } else if nxt < n {
        (title(nxt), num(&tl[nxt as usize]["start"]))
    } else {
        (String::new(), 0.0)
    };
    rows.push(r("Next map", &label));
    rows.push(r("Next map in", &if label.is_empty() { String::new() } else { format!("{} IN", label) }));
    rows.push(r("Next map at", &if at != 0.0 { round_str(at) } else { String::new() }));
    rows.push(r("Map", &if now_i >= 0 { pys(g(&segs[now_i as usize], "map")) } else { String::new() }));
    rows
}

pub fn rows_json(rows: &[(String, String)]) -> Value {
    Value::Array(rows.iter().map(|(a, b)| json!([a, b])).collect())
}

/// `export_doc(templates, source)`.
pub fn export_doc(templates: &[Value], source: &str) -> Value {
    json!({"format": FORMAT, "version": FORMAT_VERSION, "app": "SCC Broadcast Engine",
           "from": cut(source.trim(), 80),
           "exported": Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
           "templates": templates.iter().map(clean_template).collect::<Vec<_>>()})
}

const NOT_ONE: &str = "That file isn't a run of show template (.sccros)";

/// `read_doc(data)` for text.
pub fn read_doc_text(text: &str) -> Result<Vec<Value>, String> {
    match pyjson::loads(text) {
        Ok(v) => read_doc(&v),
        Err(_) => Err(NOT_ONE.into()),
    }
}

/// `read_doc(data)`: the templates in an .sccros file (parsed JSON; a JSON
/// string is read as the file's text). Also takes a bare template or a list.
pub fn read_doc(data: &Value) -> Result<Vec<Value>, String> {
    if let Value::String(s) = data {
        return read_doc_text(s.strip_prefix('\u{feff}').unwrap_or(s));
    }
    let items_v: Value = if data.is_object() && g(data, "format") == FORMAT {
        let v = py_int(or_v(g(data, "version"), &json!(1))).ok_or_else(|| {
            format!("invalid literal for int() with base 10: {}", py_repr(g(data, "version")))
        })?;
        if v > FORMAT_VERSION {
            return Err("That file is from a newer SCC Broadcast Engine: update this one first".into());
        }
        g(data, "templates").clone()
    } else if data.is_object() && g(data, "blocks").is_array() {
        json!([data])
    } else if data.is_array() {
        data.clone()
    } else {
        return Err(NOT_ONE.into());
    };
    let out: Vec<Value> =
        items(&items_v).iter().take(200).filter(|t| t.is_object()).map(clean_template).collect();
    if out.is_empty() {
        return Err("There are no run of show templates in that file".into());
    }
    Ok(out)
}

/// Python `repr()` of a JSON value, enough for error messages.
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => {
            if s.contains('\'') && !s.contains('"') {
                format!("\"{}\"", s)
            } else {
                format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
            }
        }
        other => pyjson::py_str(other),
    }
}

fn free_name(name: &str, taken: &[String]) -> String {
    let mut n = 2;
    while taken.contains(&format!("{} {}", name, n).to_lowercase()) {
        n += 1;
    }
    format!("{} {}", name, n)
}

fn name_key(t: &Value) -> String {
    pys(g(t, "name")).trim().to_lowercase()
}

/// `RunOfShow`: data/shell/run-of-show.json.
pub struct RunOfShow {
    pub path: PathBuf,
    /// {"templates", "show", "auto", ("received")}
    pub data: Mutex<Value>,
}

impl RunOfShow {
    pub fn open(path: impl AsRef<Path>) -> RunOfShow {
        let path = path.as_ref().to_path_buf();
        let mut data = json!({"templates": [], "show": null, "auto": true});
        if path.exists() {
            if let Some(d) = std::fs::read_to_string(&path).ok().and_then(|t| pyjson::loads(&t).ok()) {
                // (d.get(...) on a non-dict: AttributeError, not caught: the Python app stops; here: nothing loaded)
                if d.is_object() {
                    data["templates"] = Value::Array(items(g(&d, "templates")).iter().map(clean_template).collect());
                    data["show"] = g(&d, "show").clone();
                    data["auto"] = json!(d.get("auto").map(|a| a != &json!(false)).unwrap_or(true));
                    if g(&d, "received").is_object() {
                        data["received"] = g(&d, "received").clone();
                    }
                }
            }
        }
        RunOfShow { path, data: Mutex::new(data) }
    }

    fn save_locked(&self, d: &Value) {
        let _ = std::fs::create_dir_all(self.path.parent().unwrap_or(Path::new(".")));
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        if std::fs::write(&tmp, pyjson::dumps_indent(d, 1)).is_ok() {
            let _ = scc_core::safefile::replace(&tmp, &self.path);
        }
    }

    pub fn save(&self) {
        let d = self.data.lock();
        self.save_locked(&d);
    }

    pub fn templates(&self) -> Vec<Value> {
        self.data.lock()["templates"].as_array().cloned().unwrap_or_default()
    }

    pub fn template(&self, tid: &Value) -> Option<Value> {
        self.data.lock()["templates"].as_array()?.iter().find(|t| g(t, "id") == tid).cloned()
    }

    pub fn save_template(&self, t: &Value) -> Value {
        let t = clean_template(t);
        let mut d = self.data.lock();
        let ts = d["templates"].as_array_mut().unwrap();
        match ts.iter().position(|x| x["id"] == t["id"]) {
            None => ts.push(t.clone()),
            Some(i) => ts[i] = t.clone(),
        }
        self.save_locked(&d);
        t
    }

    pub fn delete_template(&self, tid: &Value) {
        let mut d = self.data.lock();
        d["templates"].as_array_mut().unwrap().retain(|t| g(t, "id") != tid);
        self.save_locked(&d);
    }

    /// Names of these templates that this PC already has.
    pub fn clashes(&self, templates: &[Value]) -> Vec<Value> {
        let d = self.data.lock();
        let have: Vec<String> = d["templates"].as_array().unwrap().iter().map(name_key).collect();
        templates.iter().filter(|t| have.contains(&name_key(t))).map(|t| t["name"].clone()).collect()
    }

    /// `import_templates(templates, mode, source)`.
    pub fn import_templates(&self, templates: &[Value], mode: &str, source: &str) -> Result<Value, String> {
        if mode != "replace" && mode != "keep" {
            return Err("Pick replace or keep both".into());
        }
        let mut added = vec![];
        let mut replaced = vec![];
        let mut d = self.data.lock();
        {
            let ts = d["templates"].as_array_mut().unwrap();
            for t in templates {
                let mut t = clean_template(t);
                let names: Vec<String> = ts.iter().map(name_key).collect();
                // (a dict: the last index of a name wins)
                let i = names.iter().rposition(|n| *n == name_key(&t));
                if let (Some(i), "replace") = (i, mode) {
                    t["id"] = ts[i]["id"].clone();
                    replaced.push(t["name"].clone());
                    ts[i] = t;
                    continue;
                }
                if i.is_some() {
                    let mut uniq: Vec<String> = vec![];
                    for n in names {
                        if !uniq.contains(&n) {
                            uniq.push(n);
                        }
                    }
                    t["name"] = json!(free_name(&pys(&t["name"]), &uniq));
                }
                if ts.iter().any(|x| x["id"] == t["id"]) {
                    t["id"] = json!(new_id());
                }
                added.push(t["name"].clone());
                ts.push(t);
            }
        }
        if !source.is_empty() {
            let n = g(g(&d, "received"), "n").as_i64().unwrap_or(0) + 1;
            let names: Vec<Value> = added.iter().chain(replaced.iter()).cloned().collect();
            d["received"] = json!({"n": n, "from": cut(source.trim(), 80), "names": names, "t": scc_core::util::now()});
        }
        self.save_locked(&d);
        Ok(json!({"added": added, "replaced": replaced}))
    }

    pub fn export(&self, ids: Option<&[String]>, source: &str) -> Result<Value, String> {
        let mut ts = self.templates();
        if let Some(ids) = ids.filter(|i| !i.is_empty()) {
            ts.retain(|t| t["id"].as_str().map(|i| ids.iter().any(|x| x == i)).unwrap_or(false));
        }
        if ts.is_empty() {
            return Err("No templates to export".into());
        }
        Ok(export_doc(&ts, source))
    }

    pub fn for_game(&self, game: &str) -> Option<Value> {
        let ts = self.templates();
        ts.iter().find(|t| t["game"] == game).or_else(|| ts.iter().find(|t| t["game"] == "any")).cloned()
    }

    /// `apply(match, template_id, best_of)`.
    pub fn apply(&self, m: &Value, template_id: &Value, best_of: &Value) -> Value {
        let mut m = if m.is_object() { m.clone() } else { json!({}) };
        if truthy(best_of) {
            m["best_of"] = best_of.clone();
        }
        let game = {
            let k = g(&m, "game_key");
            if truthy(k) {
                k.clone()
            } else {
                json!(game_of(&pys(g(&m, "game"))))
            }
        };
        m["game_key"] = game.clone();
        let template = if truthy(template_id) { self.template(template_id) } else { self.for_game(&pys(&game)) };
        if let Some(t) = template.as_ref().filter(|_| !truthy(g(&m, "best_of"))) {
            m["best_of"] = t["best_of"].clone();
        }
        let show = build_show(template.as_ref(), &m);
        let mut d = self.data.lock();
        d["show"] = show.clone();
        self.save_locked(&d);
        show
    }

    /// `auto_apply(matches, global_best_of)`.
    pub fn auto_apply(&self, matches: &[Value], global_best_of: &Value) -> bool {
        if !truthy(g(&self.data.lock(), "auto")) {
            return false;
        }
        let Some(mut m) = pick_match(matches, None) else { return false };
        let show = self.data.lock()["show"].clone();
        if truthy(global_best_of) && !truthy(g(&m, "best_of")) {
            m["best_of"] = global_best_of.clone();
        }
        if truthy(&show) && (show.get("current").and_then(Value::as_i64).unwrap_or(-1) >= 0 || g(&show, "match_key") == &json!(match_key(&m))) {
            return false;
        }
        self.apply(&m, &Value::Null, &Value::Null);
        true
    }

    /// `edit_show(segments, start)`.
    pub fn edit_show(&self, segments: Option<&Value>, start: Option<&Value>) -> Value {
        let mut d = self.data.lock();
        let mut show = if truthy(&d["show"]) { d["show"].clone() } else { build_show(None, &json!({})) };
        if let Some(segments) = segments {
            let keep: Vec<Value> = show["segments"].as_array().cloned().unwrap_or_default();
            let find = |id: &Value| keep.iter().find(|s| &s["id"] == id).cloned().unwrap_or(json!({}));
            let mut new = vec![];
            for s in items(segments) {
                let old = find(g(&s, "id"));
                let mut base = old.as_object().cloned().unwrap_or_default();
                for k in ["title", "notes", "color", "mins", "game", "graphics"] {
                    if let Some(v) = s.get(k) {
                        base.insert(k.into(), v.clone());
                    }
                }
                let mut c = clean_segment(&Value::Object(base));
                for k in ["block", "block_color", "map"] {
                    let v = old.get(k).cloned().unwrap_or_else(|| s.get(k).cloned().unwrap_or(json!("")));
                    c[k] = v;
                }
                if truthy(g(&old, "id")) {
                    c["id"] = old["id"].clone();
                }
                new.push(c);
            }
            let segs = show["segments"].as_array().cloned().unwrap_or_default();
            let cur_i = show.get("current").and_then(Value::as_i64).unwrap_or(-1);
            let cur = if 0 <= cur_i && (cur_i as usize) < segs.len() { Some(segs[cur_i as usize]["id"].clone()) } else { None };
            let ci = new.iter().position(|s| Some(&s["id"]) == cur.as_ref()).map(|i| i as i64).unwrap_or(-1);
            show["segments"] = Value::Array(new);
            show["current"] = json!(ci);
        }
        if let Some(start) = start {
            static T: OnceLock<Regex> = OnceLock::new();
            let ok = start.as_str().map(|s| T.get_or_init(|| Regex::new(r"^\d{1,2}:\d{2}$").unwrap()).is_match(s)).unwrap_or(false);
            if !show["match"].is_object() {
                show["match"] = json!({});
            }
            show["match"]["time"] = if ok { start.clone() } else { show["match"].get("time").cloned().unwrap_or(json!("")) };
            if !truthy(g(&show["match"], "date")) {
                show["match"]["date"] = json!(Local::now().format("%Y-%m-%d").to_string());
            }
        }
        d["show"] = show.clone();
        self.save_locked(&d);
        show
    }

    /// `go(index, scores, now)`: make segment `index` the one on air.
    pub fn go(&self, index: i64, scores: Option<&[i64]>, now: Option<f64>) -> Result<Value, String> {
        let now = now.unwrap_or_else(scc_core::util::now);
        let mut d = self.data.lock();
        if !truthy(&d["show"]) {
            return Err("No run of show yet".into());
        }
        let show = d["show"].as_object_mut().ok_or("No run of show yet")?;
        let segs: Vec<Value> = show.get("segments").and_then(Value::as_array).cloned().unwrap_or_default();
        let n = segs.len() as i64;
        let mut index = (-1i64).max(index.min(n));
        let cur = show.get("current").and_then(Value::as_i64).unwrap_or(-1);
        if let Some(scores) = scores {
            if index == cur + 1 && 0 <= index && index < n && truthy(g(&segs[index as usize], "map"))
                && cur >= 0 && truthy(g(&segs[cur as usize], "map")) && series_over(&Value::Object(show.clone()), scores)
            {
                while index < n && truthy(g(&segs[index as usize], "map")) {
                    index += 1;
                }
            }
        }
        if !show.get("times").map(Value::is_object).unwrap_or(false) {
            show.insert("times".into(), json!({}));
        }
        let times = show.get_mut("times").unwrap().as_object_mut().unwrap();
        let sid = |i: i64| pys(&segs[i as usize]["id"]);
        if 0 <= cur && cur < n {
            let e = times.entry(sid(cur)).or_insert_with(|| json!({}));
            if !e.is_object() {
                *e = json!({});
            }
            e["end"] = json!(now);
        }
        if index < cur {
            // (Python's segs[index:]: index -1 is only the last segment)
            let from = if index < 0 { (n + index).max(0) } else { index };
            for i in from..n {
                times.remove(&sid(i));
            }
        }
        if 0 <= index && index < n {
            let e = times.entry(sid(index)).or_insert_with(|| json!({}));
            if !e.is_object() {
                *e = json!({});
            }
            e["start"] = json!(now);
            e.as_object_mut().unwrap().remove("end");
        }
        show.insert("current".into(), json!(if index < n { index } else { n }));
        let out = d["show"].clone();
        self.save_locked(&d);
        Ok(out)
    }

    pub fn reset(&self) -> Value {
        let mut d = self.data.lock();
        if truthy(&d["show"]) {
            d["show"]["current"] = json!(-1);
            d["show"]["times"] = json!({});
            self.save_locked(&d);
        }
        d["show"].clone()
    }

    pub fn set_auto(&self, on: bool) {
        let mut d = self.data.lock();
        d["auto"] = json!(on);
        self.save_locked(&d);
    }

    pub fn show(&self) -> Value {
        self.data.lock()["show"].clone()
    }

    /// `state(now)`.
    pub fn state(&self, now: Option<f64>) -> Value {
        let d = self.data.lock();
        let mut show = d["show"].clone();
        if truthy(&show) {
            let tl = timeline(&show, now);
            show["timeline"] = Value::Array(tl);
        }
        json!({"templates": d["templates"], "show": show, "auto": d.get("auto").cloned().unwrap_or(json!(true)),
               "games": games_json(), "colours": COLOURS, "received": d.get("received").cloned().unwrap_or(Value::Null)})
    }
}

/// The template without its id and name, as one string (to tell whether a
/// workspace brings a template this PC has already, maybe under "Name 2").
pub fn strip_key(t: &Value) -> String {
    let c = clean_template(t);
    let mut m: Map<String, Value> = c.as_object().cloned().unwrap_or_default();
    m.remove("id");
    m.remove("name");
    sorted_dumps(&Value::Object(m))
}

/// `json.dumps(v, sort_keys=True)`.
pub fn sorted_dumps(v: &Value) -> String {
    fn sort(v: &Value) -> Value {
        match v {
            Value::Object(o) => {
                let mut keys: Vec<&String> = o.keys().collect();
                keys.sort();
                Value::Object(keys.into_iter().map(|k| (k.clone(), sort(&o[k]))).collect())
            }
            Value::Array(a) => Value::Array(a.iter().map(sort).collect()),
            x => x.clone(),
        }
    }
    pyjson::dumps(&sort(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(show: &Value) -> Vec<String> {
        show["segments"].as_array().unwrap().iter().map(|s| s["title"].as_str().unwrap().to_string()).collect()
    }

    fn dt(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, mo, d).unwrap().and_hms_opt(h, mi, 0).unwrap()
    }

    fn hhmm(t: f64) -> String {
        Local.timestamp_opt(t as i64, 0).unwrap().format("%H:%M").to_string()
    }

    #[test]
    fn best_of_three_repeats_maps_and_skips_last_break() {
        let t = starter_template("val", 3);
        let show = build_show(Some(&t), &json!({"team1": "SCC", "team2": "RIT", "best_of": 3}));
        assert_eq!(
            titles(&show),
            ["Countdown", "Desk · Casters", "Map 1", "Between maps", "Map 2", "Between maps", "Map 3", "Wrap-up"]
        );
        assert!(show["segments"][1]["notes"].as_str().unwrap().contains("SCC vs RIT"));
        assert_eq!(show["segments"][0]["mins"], json!(15.0));
        assert_eq!(pyjson::dumps(&show["segments"][0]["mins"]), "15.0");
    }

    #[test]
    fn best_of_one() {
        let show = build_show(Some(&starter_template("lol", 1)), &json!({"best_of": 1}));
        assert_eq!(titles(&show), ["Countdown", "Desk · Casters", "Map 1", "Wrap-up"]);
    }

    #[test]
    fn games() {
        assert_eq!(game_of("VALORANT"), "val");
        assert_eq!(game_of("League of Legends"), "lol");
        assert_eq!(game_of("ROCKET LEAGUE | PLAYOFFS"), "lol"); // (League first, as in Python)
        assert_eq!(game_of("EA SPORTS FC 25"), "eafc");
        assert_eq!(game_of("nothing"), "");
    }

    #[test]
    fn pick_next_match() {
        let now = dt(2026, 11, 13, 12, 0);
        let ms = vec![
            json!({"date": "2026-11-10", "time": "19:00", "team1": "old"}),
            json!({"date": "2026-11-20", "time": "19:00", "team1": "later"}),
            json!({"date": "2026-11-14", "time": "18:00", "team1": "next"}),
        ];
        assert_eq!(pick_match(&ms, Some(now)).unwrap()["team1"], "next");
        assert_eq!(pick_match(&ms[..1], Some(now)).unwrap()["team1"], "old");
        assert!(pick_match(&[], Some(now)).is_none());
    }

    #[test]
    fn now_next_later_and_the_next_map() {
        assert_eq!(graphic_rows(&Value::Null, None), vec![("Shown".to_string(), String::new())]);
        let mut show = build_show(
            Some(&starter_template("val", 3)),
            &json!({"game": "VALORANT", "date": "2026-11-13", "time": "20:30", "best_of": 3}),
        );
        let rows: std::collections::HashMap<_, _> = graphic_rows(&show, Some(0.0)).into_iter().collect();
        assert_eq!(rows["Shown"], "1");
        assert_eq!(rows["Now text"], "");
        assert_eq!(rows["Next text"], "NEXT - COUNTDOWN");
        assert_eq!(rows["Next map in"], "MAP 1 IN");
        assert_eq!(hhmm(rows["Next map at"].parse::<f64>().unwrap()), "20:30");
        show["current"] = json!(2);
        let rows: std::collections::HashMap<_, _> = graphic_rows(&show, Some(0.0)).into_iter().collect();
        assert_eq!(rows["Now text"], "NOW - MAP 1");
        assert_eq!(rows["Next text"], "NEXT - BETWEEN MAPS");
        assert_eq!(rows["Later text"], "LATER - MAP 2");
        assert_eq!(rows["Next map"], "MAP 2");
        assert_eq!(rows["Map"], "1");
        assert!(rows["Next time"].ends_with("AM") || rows["Next time"].ends_with("PM"));
    }

    fn fresh() -> (tempfile::TempDir, RunOfShow) {
        let d = tempfile::tempdir().unwrap();
        let r = RunOfShow::open(d.path().join("ros.json"));
        r.save_template(&starter_template("val", 3));
        (d, r)
    }

    #[test]
    fn times_shift_when_running_long() {
        let (_d, r) = fresh();
        r.apply(&json!({"game": "VALORANT", "date": "2026-11-13", "time": "19:00"}), &Value::Null, &Value::Null);
        r.go(0, None, Some(1000.0)).unwrap();
        let tl = timeline(&r.show(), Some(1000.0));
        assert_eq!(tl[0]["end"], json!(1000.0 + 15.0 * 60.0));
        let late = 1000.0 + 25.0 * 60.0;
        let tl = timeline(&r.show(), Some(late));
        assert_eq!(tl[0]["end"], json!(late));
        assert_eq!(tl[1]["start"], json!(late));
    }

    #[test]
    fn first_map_starts_at_the_match_time() {
        let (_d, r) = fresh();
        let show = r.apply(&json!({"game": "VALORANT", "date": "2026-11-13", "time": "20:30", "best_of": 3}), &Value::Null, &Value::Null);
        let tl = timeline(&show, Some(0.0));
        assert_eq!(titles(&show)[2], "Map 1");
        assert_eq!(hhmm(tl[2]["start"].as_f64().unwrap()), "20:30");
        assert_eq!(hhmm(tl[0]["start"].as_f64().unwrap()), "20:05");
        assert_eq!(hhmm(tl[1]["start"].as_f64().unwrap()), "20:20");
        assert_eq!(hhmm(tl[3]["start"].as_f64().unwrap()), "21:10");
    }

    #[test]
    fn series_won_skips_remaining_maps() {
        let (_d, r) = fresh();
        r.apply(&json!({"game": "VALORANT", "best_of": 3}), &Value::Null, &Value::Null);
        for i in 0..5 {
            r.go(i, Some(&[1, 0]), Some(1000.0 + i as f64)).unwrap();
        }
        let show = r.go(5, Some(&[2, 0]), Some(2000.0)).unwrap();
        let cur = show["current"].as_u64().unwrap() as usize;
        assert_eq!(show["segments"][cur]["title"], "Wrap-up");
    }

    #[test]
    fn old_scores_dont_skip_a_new_show() {
        let (_d, r) = fresh();
        r.apply(&json!({"game": "VALORANT", "best_of": 3}), &Value::Null, &Value::Null);
        r.go(0, Some(&[2, 1]), None).unwrap();
        r.go(1, Some(&[2, 1]), None).unwrap();
        let show = r.go(2, Some(&[2, 1]), None).unwrap();
        let cur = show["current"].as_u64().unwrap() as usize;
        assert_eq!(show["segments"][cur]["title"], "Map 1");
    }

    #[test]
    fn auto_apply_follows_schedule_until_started() {
        let (_d, r) = fresh();
        let far = (Local::now().date_naive() + chrono::Duration::days(3)).format("%Y-%m-%d").to_string();
        let mut ms = vec![json!({"date": far, "time": "19:00", "team1": "A", "team2": "B", "game": "VALORANT"})];
        assert!(r.auto_apply(&ms, &Value::Null));
        assert!(!r.auto_apply(&ms, &Value::Null));
        r.go(0, None, None).unwrap();
        ms[0]["team2"] = json!("C");
        assert!(!r.auto_apply(&ms, &Value::Null));
        r.reset();
        assert!(r.auto_apply(&ms, &Value::Null));
        r.set_auto(false);
        ms[0]["team2"] = json!("D");
        assert!(!r.auto_apply(&ms, &Value::Null));
    }

    #[test]
    fn saved_and_loaded() {
        let (_d, r) = fresh();
        r.apply(&json!({"game": "VALORANT"}), &Value::Null, &Value::Null);
        let again = RunOfShow::open(&r.path);
        assert_eq!(again.templates().len(), 1);
        assert_eq!(titles(&again.show()), titles(&r.show()));
    }

    fn two() -> (tempfile::TempDir, RunOfShow, RunOfShow, Value) {
        let d = tempfile::tempdir().unwrap();
        let a = RunOfShow::open(d.path().join("a.json"));
        let b = RunOfShow::open(d.path().join("b.json"));
        let t = a.save_template(&starter_template("val", 3));
        (d, a, b, t)
    }

    #[test]
    fn export_then_import_on_another_pc() {
        let (_d, a, b, t) = two();
        let doc = a.export(None, "CONTROL-PC").unwrap();
        assert_eq!(doc["format"], "scc-ros");
        let got = read_doc_text(&pyjson::dumps(&doc)).unwrap();
        assert!(b.clashes(&got).is_empty());
        let r = b.import_templates(&got, "keep", "").unwrap();
        assert_eq!(r, json!({"added": [t["name"]], "replaced": []}));
        assert_eq!(b.templates()[0]["blocks"], t["blocks"]);
    }

    #[test]
    fn name_taken_replace_keeps_its_id() {
        let (_d, a, b, t) = two();
        let mut mine = starter_template("val", 3);
        mine["blocks"] = json!([]);
        let mine = b.save_template(&mine);
        let got = read_doc_text(&pyjson::dumps(&a.export(None, "").unwrap())).unwrap();
        assert_eq!(b.clashes(&got), vec![t["name"].clone()]);
        let r = b.import_templates(&got, "replace", "").unwrap();
        assert_eq!(r["replaced"], json!([t["name"]]));
        assert_eq!(b.templates().len(), 1);
        assert_eq!(b.templates()[0]["id"], mine["id"]);
        assert_eq!(b.templates()[0]["blocks"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn name_taken_keep_both() {
        let (_d, a, b, t) = two();
        let got = read_doc_text(&pyjson::dumps(&a.export(None, "").unwrap())).unwrap();
        for _ in 0..3 {
            b.import_templates(&got, "keep", "").unwrap();
        }
        let names: Vec<String> = b.templates().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect();
        let n = t["name"].as_str().unwrap();
        assert_eq!(names, [n.to_string(), format!("{} 2", n), format!("{} 3", n)]);
        let ids: std::collections::HashSet<String> = b.templates().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn export_some() {
        let (_d, a, _b, _t) = two();
        let other = a.save_template(&starter_template("lol", 1));
        let doc = a.export(Some(&[other["id"].as_str().unwrap().to_string()]), "").unwrap();
        assert_eq!(doc["templates"].as_array().unwrap().len(), 1);
        assert_eq!(doc["templates"][0]["name"], other["name"]);
    }

    #[test]
    fn bad_files() {
        let (_d, _a, _b, t) = two();
        for bad in ["not json", "{}", r#"{"format": "scc-ros", "templates": []}"#, "\u{0}\u{1}"] {
            assert!(read_doc_text(bad).is_err(), "{}", bad);
        }
        assert!(read_doc(&json!({"format": "scc-ros", "version": 99, "templates": [t]})).is_err());
        assert_eq!(read_doc(&t).unwrap().len(), 1);
    }

    #[test]
    fn back_to_nothing_on_air_forgets_only_the_last_segment() {
        // (Python's segs[index:] with index -1: the last segment only)
        let d = tempfile::tempdir().unwrap();
        let r = RunOfShow::open(d.path().join("r.json"));
        let t = r.save_template(&starter_template("val", 1));
        r.apply(&json!({"team1": "A"}), &t["id"], &Value::Null);
        r.go(0, None, Some(100.0)).unwrap();
        r.go(1, None, Some(200.0)).unwrap();
        let show = r.go(-1, None, Some(300.0)).unwrap();
        let ids: Vec<String> = show["segments"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_string()).collect();
        assert_eq!(show["current"], -1);
        assert_eq!(show["times"][&ids[0]], json!({"start": 100.0, "end": 200.0}));
        assert_eq!(show["times"][&ids[1]], json!({"start": 200.0, "end": 300.0}));
        assert!(show["times"].get(ids.last().unwrap()).is_none() || ids.len() == 2);
    }
}
