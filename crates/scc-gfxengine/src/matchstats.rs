//! Port of apps/gfxengine/gfxengine/matchstats.py: saved match stats ("Save
//! stats and export data"): one JSON file a save in `match-stats/`, Recent
//! Results from the saves, Head to Head over the last N matches, and the
//! CSV / zip exports.
//!
//! (crates/scc-matchstats has an earlier, partial copy of these sums for the
//! Python wheel; the engine uses this full port, which works on the same
//! files and keeps every field of a save.)

use crate::csvpy;
use crate::py::{self, g, list};
use crate::stats::{self, kd, values};
use parking_lot::Mutex;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const SIDES: [&str; 2] = ["left", "right"];
pub const MAX_KEEP: usize = 5000;
pub const COUNTS: [i64; 8] = [0, 3, 5, 10, 15, 20, 30, -1];

fn low(v: &Value) -> String {
    py::squash_ws(&py::or_str(v)).to_lowercase()
}

pub fn ign_key(v: &Value) -> String {
    py::or_str(v).split('#').next().unwrap_or("").trim().to_lowercase()
}

fn ign_key_s(v: &str) -> String {
    v.split('#').next().unwrap_or("").trim().to_lowercase()
}

fn new_id() -> String {
    format!("{}-{}", scc_core::util::strftime("%Y%m%d-%H%M%S"), &uuid::Uuid::new_v4().simple().to_string()[..6])
}

/// `float(str(v).strip().rstrip("%"))`, or None.
fn num(v: &Value) -> Option<f64> {
    let s = match v {
        Value::Null => "None".to_string(),
        other => py::pystr(other),
    };
    py::parse_float(s.trim().trim_end_matches('%').replace(',', "").as_str())
}

pub fn clean_count(v: &Value) -> i64 {
    let n = match v {
        Value::Bool(b) => *b as i64,
        Value::Number(_) => match py::pyint(v) {
            Some(n) => n,
            None => return 0,
        },
        Value::String(s) => match s.trim().replace('_', "").parse::<i64>() {
            Ok(n) => n,
            Err(_) => return 0,
        },
        _ => return 0,
    };
    if n < 0 {
        -1
    } else {
        n.min(500)
    }
}

/// What the averages count: single maps (games), or whole series.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unit {
    Maps,
    Series,
}

impl Unit {
    pub fn of(v: &Value, default: Unit) -> Unit {
        match v.as_str() {
            Some("maps") => Unit::Maps,
            Some("series") => Unit::Series,
            _ => default,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Unit::Maps => "maps",
            Unit::Series => "series",
        }
    }
}

/// Which saved games a graphic's numbers come from: the last `n` maps or
/// series (-1: all of them), against anyone or only `vs`.
#[derive(Clone, Copy, Debug)]
pub struct Window<'a> {
    pub unit: Unit,
    pub n: i64,
    pub vs: Option<&'a str>,
}

/// `count_label` of what was found (fewer than asked for: that many).
pub fn found_label(asked: i64, found: usize, unit: Unit, game: &str) -> String {
    match found {
        0 => "NO SAVED GAMES".into(),
        n if asked < 0 => format!("{} ({})", count_label(-1, unit, game), n),
        n => count_label(n as i64, unit, game),
    }
}

/// "LAST 5 MAPS", "LAST 1 SERIES", "LAST 3 GAMES" (the games without maps).
pub fn count_label(n: i64, unit: Unit, game: &str) -> String {
    let one = n == 1;
    let what = match unit {
        Unit::Series => "SERIES",
        Unit::Maps if matches!(game, "lol" | "rl" | "eafc" | "smash") => if one { "GAME" } else { "GAMES" },
        Unit::Maps => if one { "MAP" } else { "MAPS" },
    };
    if n == 0 {
        "THIS GAME".into()
    } else if n < 0 {
        format!("ALL {}", what)
    } else {
        format!("LAST {} {}", n, what)
    }
}

fn local_date(t: f64, fmt: &str) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(t.floor() as i64, 0) {
        chrono::LocalResult::Single(x) | chrono::LocalResult::Ambiguous(x, _) => x.format(fmt).to_string(),
        _ => String::new(),
    }
}

fn team_part(t: &Value) -> Value {
    let mut m = Map::new();
    for k in ["name", "short", "logo", "color", "score"] {
        m.insert(k.into(), t.get(k).cloned().unwrap_or(json!("")));
    }
    Value::Object(m)
}

/// A saved match from Global (g), the game's stats and the HUDs' fields.
pub fn make(gl: &Value, stats_data: Option<&Value>, feeds: &Map<String, Value>, previous: &[Value], workspace: &str, tournament: &str, now: Option<f64>) -> Value {
    let now = now.unwrap_or_else(scc_core::util::now);
    let mut game = stats_data.map(|s| py::or_str(g(s, "game"))).unwrap_or_default();
    let mut hud = Map::new();
    for (name, f) in feeds {
        let mut fields = Map::new();
        for r in list(g(f, "rows")).iter().skip(1) {
            if let Some(a) = r.as_array() {
                if a.len() >= 2 {
                    fields.insert(py::pystr(&a[0]), a[1].clone());
                }
            }
        }
        let fg = f.get("game").cloned().unwrap_or(json!(""));
        hud.insert(name.clone(), json!({"game": fg.clone(), "fields": fields}));
        if game.is_empty() {
            game = py::or_str(&fg);
        }
    }
    let gname = match stats::game_name(&game) {
        Some(n) => json!(n),
        None => {
            let lg = g(g(gl, "left"), "game");
            if py::truthy(lg) {
                lg.clone()
            } else {
                json!(game)
            }
        }
    };
    let mut rec = json!({
        "version": 2, "id": new_id(), "saved_at": now, "date": local_date(now, "%Y-%m-%d"),
        "workspace": workspace, "tournament": tournament,
        "event": gl.get("event").cloned().unwrap_or(json!("")), "stage": gl.get("stage").cloned().unwrap_or(json!("")),
        "best_of": gl.get("best_of").cloned().unwrap_or(json!(3)),
        "game": game, "game_name": gname,
        "left": team_part(g(gl, "left")), "right": team_part(g(gl, "right")),
        "stats": stats_data.filter(|s| py::truthy(s)).cloned().unwrap_or(Value::Null), "hud": hud,
    });
    place(&mut rec, previous, false);
    rec
}

/// The series a save is a map of, and which map. `auto`: a save the engine
/// made itself, where a rematch the same day (the last series was decided)
/// is a new series.
pub fn place(rec: &mut Value, previous: &[Value], auto: bool) {
    let sid = series_of(rec, previous, auto);
    let map = previous.iter().filter(|r| r.get("series_id").map(|x| x == &json!(sid)).unwrap_or(false)).count() + 1;
    rec["series_id"] = json!(sid);
    rec["map"] = json!(map);
}

fn teams_of(r: &Value) -> (String, String) {
    let (a, b) = (low(&r["left"]["name"]), low(&r["right"]["name"]));
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

fn team_set(r: &Value) -> HashSet<String> {
    [low(&r["left"]["name"]), low(&r["right"]["name"])].into_iter().collect()
}

fn rid(r: &Value) -> String {
    py::str_or_blank(g(r, "id"))
}

fn series_id(r: &Value) -> String {
    let s = py::or_str(g(r, "series_id"));
    if s.is_empty() {
        rid(r)
    } else {
        s
    }
}

/// Seconds between two maps of one series, at most (one that runs past midnight).
const SERIES_GAP: f64 = 6.0 * 3600.0;

/// The series this save is a map of.
fn series_of(rec: &Value, previous: &[Value], auto: bool) -> String {
    for r in previous.iter().rev() {
        let same_day = g(r, "date") == &rec["date"] || (saved_at(rec) - saved_at(r)).abs() < SERIES_GAP;
        if !same_day {
            break;
        }
        let games = (py::or_str(g(r, "game")), py::or_str(&rec["game"]));
        let same_game = games.0.is_empty() || games.1.is_empty() || games.0 == games.1;
        if same_game && team_set(r) == team_set(rec) && low(g(r, "stage")) == low(&rec["stage"]) && low(g(r, "event")) == low(&rec["event"]) {
            let sid = series_id(r);
            if auto && series_over(r, rec, previous, &sid) {
                break;
            }
            return sid;
        }
    }
    rid(rec)
}

fn score_of(t: &Value) -> i64 {
    num(g(t, "score")).unwrap_or(0.0) as i64
}

/// Is the series `last` belongs to finished, so that `rec` starts another?
fn series_over(last: &Value, rec: &Value, previous: &[Value], sid: &str) -> bool {
    let need = py::pyint(g(last, "best_of")).unwrap_or(3).max(1) / 2 + 1;
    let maps: Vec<&Value> = previous.iter().filter(|r| series_id(r) == sid).collect();
    let (a, b) = tally(&maps, last);
    let (s1, s2) = (score_of(&last["left"]), score_of(&last["right"]));
    if a.max(b) >= need || s1.max(s2) >= need {
        return true;
    }
    // (the score was put back to 0-0, or a new match is a map in)
    let now = score_of(&rec["left"]) + score_of(&rec["right"]);
    now <= 1 && s1 + s2 >= 2
}

/// The maps won by `last`'s left and right teams, from each map's winner.
fn tally(maps: &[&Value], last: &Value) -> (i64, i64) {
    let (l, r) = (low(&last["left"]["name"]), low(&last["right"]["name"]));
    let (mut a, mut b) = (0, 0);
    for m in maps {
        let w = match g(m, "winner").as_str() {
            Some(s) if SIDES.contains(&s) => low(&m[s]["name"]),
            _ => continue,
        };
        if w == l {
            a += 1;
        } else if w == r {
            b += 1;
        }
    }
    (a, b)
}

/// Left out of averages, results and records on Control (the save's kept).
pub fn excluded(r: &Value) -> bool {
    py::truthy(g(r, "excluded"))
}

/// The saves that count, of one game ("" : of any).
///
/// Rainbow Six saves made by hand hold the whole series' totals, not a
/// map's: only a series' last one counts, and none where its maps were
/// saved one by one.
pub fn counted<'a>(records: &'a [Value], game: &str) -> Vec<&'a Value> {
    let totals = |r: &Value| g(r, "game") == "r6" && !py::truthy(g(r, "game_key"));
    let mut per_map: HashSet<String> = HashSet::new();
    let mut last_total: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (i, r) in records.iter().enumerate() {
        if excluded(r) || g(r, "game") != "r6" {
            continue;
        }
        if totals(r) {
            last_total.insert(series_id(r), i);
        } else {
            per_map.insert(series_id(r));
        }
    }
    records
        .iter()
        .enumerate()
        .filter(|(i, r)| {
            !excluded(r)
                && (game.is_empty() || g(r, "game") == game)
                && (!totals(r) || {
                    let sid = series_id(r);
                    !per_map.contains(&sid) && last_total.get(&sid) == Some(i)
                })
        })
        .map(|(_, r)| r)
        .collect()
}

/// How many maps' stats a save holds (the by-hand Rainbow Six ones: the series').
fn maps_in(r: &Value) -> i64 {
    if g(r, "game") == "r6" && !py::truthy(g(r, "game_key")) {
        (score_of(&r["left"]) + score_of(&r["right"])).max(1)
    } else {
        1
    }
}

/// The map's score: the save's own, else its stats'.
pub fn map_score(r: &Value) -> Option<(Value, Value)> {
    for from in [g(r, "map_score"), g(r, "stats")] {
        if from.is_object() {
            let of = |s: &str| match g(from, s) {
                t if t.is_object() => t.get("score").cloned().unwrap_or(Value::Null),
                v => v.clone(),
            };
            let (a, b) = (of("left"), of("right"));
            if !a.is_null() && !b.is_null() {
                return Some((a, b));
            }
        }
    }
    None
}

/// One line of the list in Control.
pub fn summary(r: &Value) -> Value {
    let st = g(r, "stats");
    let st_e = py::obj();
    let st_o = if py::truthy(st) { st } else { &st_e };
    let players: usize = SIDES.iter().map(|s| list(g(g(st_o, s), "players")).iter().filter(|p| py::truthy(g(p, "name"))).count()).sum();
    let gv = |k: &str, d: Value| r.get(k).cloned().unwrap_or(d);
    let sc = |t: &Value| match t.get("score") {
        Some(v) => py::pystr(v),
        None => String::new(),
    };
    let map_score = map_score(r).map(|(a, b)| format!("{}-{}", py::pystr(&a), py::pystr(&b))).unwrap_or_default();
    json!({"id": r["id"], "date": gv("date", json!("")), "saved_at": gv("saved_at", json!(0)), "game": gv("game", json!("")),
           "game_name": gv("game_name", json!("")), "event": gv("event", json!("")), "stage": gv("stage", json!("")),
           "team1": r["left"]["name"], "team2": r["right"]["name"],
           "score1": sc(&r["left"]), "score2": sc(&r["right"]),
           "map": gv("map", json!(1)), "series_id": r.get("series_id").cloned().unwrap_or_else(|| r["id"].clone()), "players": players,
           "map_score": map_score, "auto": py::truthy(g(r, "auto")), "excluded": excluded(r), "winner": gv("winner", json!("")),
           "map_name": gv("map_name", json!("")), "mode": gv("mode", json!("")), "best_of": gv("best_of", json!(3)),
           "tournament": gv("tournament", json!("")), "workspace": gv("workspace", json!(""))})
}

fn saved_at(r: &Value) -> f64 {
    py::pyfloat(g(r, "saved_at")).unwrap_or(0.0)
}

/// One result a series, oldest first.
pub fn series(records: &[&Value]) -> Vec<Value> {
    let mut by_series: std::collections::HashMap<String, Vec<&Value>> = std::collections::HashMap::new();
    for r in records {
        by_series.entry(series_id(r)).or_default().push(r);
    }
    let mut last: Vec<(String, &Value)> = vec![];
    for r in records {
        let k = series_id(r);
        if let Some(e) = last.iter_mut().find(|e| e.0 == k) {
            e.1 = r;
        } else {
            last.push((k, r));
        }
    }
    let mut vals: Vec<&Value> = last.into_iter().map(|e| e.1).collect();
    vals.sort_by(|a, b| saved_at(a).partial_cmp(&saved_at(b)).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = vec![];
    for r in vals {
        let mut s1 = r["left"].get("score").cloned().unwrap_or(json!(0));
        let mut s2 = r["right"].get("score").cloned().unwrap_or(json!(0));
        // (the maps' winners say more than a series score that wasn't clicked up)
        let (w1, w2) = tally(&by_series[&series_id(r)], r);
        if w1 + w2 > score_of(&r["left"]) + score_of(&r["right"]) {
            s1 = json!(w1);
            s2 = json!(w2);
        }
        if !py::truthy(&s1) && !py::truthy(&s2) && py::truthy(g(r, "stats")) {
            s1 = r["stats"]["left"].get("score").cloned().unwrap_or(json!(""));
            s2 = r["stats"]["right"].get("score").cloned().unwrap_or(json!(""));
        }
        let stage = py::or_str(g(r, "stage"));
        let parts: Vec<String> = [stage.clone(), if stage.is_empty() { py::or_str(g(r, "game_name")) } else { String::new() }]
            .into_iter()
            .filter(|x| !x.is_empty())
            .collect();
        let label = parts.join(" - ");
        out.push(json!({"id": series_id(r), "label": if label.is_empty() { r.get("event").cloned().unwrap_or(json!("")) } else { json!(label) },
            "date": r.get("date").cloned().unwrap_or(json!("")),
            "team1": r["left"]["name"], "score1": py::pystr(&s1), "team2": r["right"]["name"], "score2": py::pystr(&s2),
            "_at": r.get("saved_at").cloned().unwrap_or(json!(0))}));
    }
    out
}

fn is_vs(r: &Value, team: &str, vs: Option<&str>) -> bool {
    let sides = team_set(r);
    (team.is_empty() || sides.contains(&low(&json!(team)))) && vs.map_or(true, |v| sides.contains(&low(&json!(v))))
}

/// One result a map, oldest first.
fn map_results(records: &[&Value]) -> Vec<Value> {
    let mut recs: Vec<&Value> = records.to_vec();
    recs.sort_by(|a, b| saved_at(a).partial_cmp(&saved_at(b)).unwrap_or(std::cmp::Ordering::Equal));
    recs.into_iter()
        .map(|r| {
            let (a, b) = match (map_score(r), g(r, "winner").as_str()) {
                // (a League game's score is its kills: they don't say who won)
                (Some((a, b)), _) if g(r, "game") != "lol" && (py::truthy(&a) || py::truthy(&b)) => (a, b),
                (_, Some("left")) => (json!(1), json!(0)),
                (_, Some("right")) => (json!(0), json!(1)),
                (Some(x), _) if g(r, "game") != "lol" => x,
                _ => (json!(""), json!("")),
            };
            let name = py::or_str(g(r, "map_name"));
            let n = py::pystr(&getd(r, "map", json!(1)));
            let label = if name.is_empty() { format!("{} {}", if matches!(g(r, "game").as_str(), Some("lol" | "rl" | "eafc" | "smash")) { "GAME" } else { "MAP" }, n) } else { name };
            json!({"id": rid(r), "label": label, "date": getd(r, "date", json!("")), "team1": r["left"]["name"], "score1": py::pystr(&a),
                   "team2": r["right"]["name"], "score2": py::pystr(&b)})
        })
        .collect()
}

/// The team's last results of one game, as Global "results": each map's or
/// each series', against anyone or one team.
pub fn results_of(records: &[Value], game: &str, team: &str, w: Window) -> Value {
    let mine: Vec<&Value> = counted(records, game).into_iter().filter(|r| is_vs(r, team, w.vs)).collect();
    let mut out = match w.unit {
        Unit::Series => series(&mine),
        Unit::Maps => map_results(&mine),
    };
    if w.n >= 0 {
        out = out.split_off(out.len().saturating_sub(w.n as usize));
    }
    for x in &mut out {
        if let Some(m) = x.as_object_mut() {
            m.retain(|k, _| !k.starts_with('_'));
        }
    }
    Value::Array(out)
}

/// As Global "results" (results.py), for the Recent Results graphic.
pub fn results_list(records: &[Value]) -> Value {
    let refs: Vec<&Value> = counted(records, "");
    Value::Array(
        series(&refs)
            .into_iter()
            .map(|mut x| {
                if let Some(m) = x.as_object_mut() {
                    m.retain(|k, _| !k.starts_with('_'));
                }
                x
            })
            .collect(),
    )
}

/// (side, player) of each named player in a save (one side or both).
pub fn players<'a>(rec: &'a Value, side: Option<&str>) -> Vec<(&'static str, &'a Value)> {
    let st = g(rec, "stats");
    let mut out = vec![];
    for s in SIDES {
        if side.is_some() && side != Some(s) {
            continue;
        }
        for p in list(g(g(st, s), "players")) {
            if py::truthy(g(p, "name")) {
                out.push((s, p));
            }
        }
    }
    out
}

fn side_of(rec: &Value, team: &str) -> Option<&'static str> {
    let t = low(&json!(team));
    SIDES.into_iter().find(|s| !t.is_empty() && low(&rec[*s]["name"]) == t)
}

/// The saves in the last n maps or series (newest first).
fn last_matches<'a>(recs: &[&'a Value], unit: Unit, n: i64) -> Vec<&'a Value> {
    let mut sorted: Vec<&Value> = recs.to_vec();
    sorted.sort_by(|a, b| saved_at(b).partial_cmp(&saved_at(a)).unwrap_or(std::cmp::Ordering::Equal));
    if n < 0 {
        return sorted;
    }
    if unit == Unit::Maps {
        sorted.truncate(n as usize);
        return sorted;
    }
    let (mut seen, mut out): (Vec<String>, Vec<&Value>) = (vec![], vec![]);
    for r in sorted {
        let sid = series_id(r);
        if !seen.contains(&sid) {
            if seen.len() as i64 >= n {
                continue;
            }
            seen.push(sid);
        }
        out.push(r);
    }
    out
}

/// How many maps or series these saves are.
pub fn units_in(recs: &[&Value], unit: Unit) -> usize {
    match unit {
        Unit::Maps => recs.iter().map(|r| maps_in(r) as usize).sum(),
        Unit::Series => recs.iter().map(|r| series_id(r)).collect::<HashSet<_>>().len(),
    }
}

/// The team's saves with player stats in the window, newest first.
pub fn team_games<'a>(records: &'a [Value], game: &str, team: &str, w: Window) -> Vec<(&'a Value, &'static str)> {
    let mine: Vec<&Value> = counted(records, game)
        .into_iter()
        .filter(|r| side_of(r, team).is_some_and(|s| !players(r, Some(s)).is_empty()) && is_vs(r, team, w.vs))
        .collect();
    last_matches(&mine, w.unit, w.n).into_iter().filter_map(|r| side_of(r, team).map(|s| (r, s))).collect()
}

pub type Game<'a> = (&'a Value, &'static str, &'a Value);

/// [(save, side, player)] of the player (any of ids) in the window, newest first.
pub fn player_games<'a>(records: &'a [Value], game: &str, ids: &[&Value], w: Window) -> Vec<Game<'a>> {
    let ids: HashSet<String> = ids.iter().map(|i| ign_key(i)).filter(|i| !i.is_empty()).collect();
    let find = |r: &'a Value| players(r, None).into_iter().find(|(_, p)| ids.contains(&ign_key(&p["name"])));
    let mine: Vec<&Value> = counted(records, game)
        .into_iter()
        .filter(|r| {
            find(r).is_some_and(|(s, _)| {
                // (only against `vs`: the player on the other side)
                let other = if s == "left" { "right" } else { "left" };
                w.vs.map_or(true, |v| low(&r[other]["name"]) == low(&json!(v)))
            })
        })
        .collect();
    last_matches(&mine, w.unit, w.n).into_iter().filter_map(|r| find(r).map(|(s, p)| (r, s, p))).collect()
}

pub fn fmt(x: f64) -> String {
    let x = py::round_n(x, 1);
    if x == x.trunc() {
        format!("{}", x as i64)
    } else {
        format!("{:.1}", x)
    }
}

fn stat_of(p: &Value, i: usize) -> i64 {
    match p.get("stats") {
        Some(s) if py::truthy(s) => s.get(i).map(|v| py::pyint(v).unwrap_or(0)).unwrap_or(0),
        _ => 0,
    }
}

/// One of a player's three main numbers, or None where it was never read.
fn known(p: &Value, game: &str, i: usize) -> Option<i64> {
    let keys = stats::base(game).unwrap_or(["kills", "deaths", "assists"]);
    if stats::is_missing(p, keys[i]) {
        None
    } else {
        Some(stat_of(p, i))
    }
}

/// A sum, and how many maps it's over.
#[derive(Clone, Copy, Default)]
struct Sum {
    total: f64,
    maps: i64,
}

impl Sum {
    fn add(&mut self, v: f64, maps: i64) {
        self.total += v;
        self.maps += maps;
    }

    fn avg(&self) -> f64 {
        if self.maps > 0 { self.total / self.maps as f64 } else { 0.0 }
    }

    fn shown(&self) -> String {
        if self.maps > 0 { fmt(self.avg()) } else { "–".into() }
    }
}

/// Damage and gold the way the graphics write them (12,345 and 12.3K).
fn pretty(key: &str, x: f64) -> String {
    match key {
        "dmg" | "healing" => py::thousands(py::round0(x)),
        "gold" if x != 0.0 => format!("{:.1}K", x / 1000.0),
        _ => fmt(x),
    }
}

/// A player's averages a map over their saved games -> ({key: shown}, maps
/// played). Numbers that were never read are left out, not counted as 0.
pub fn aggregate(game: &str, games: &[Game]) -> (Map<String, Value>, usize) {
    if games.is_empty() {
        return (Map::new(), 0);
    }
    let mut n = 0i64;
    let mut tot: Vec<(String, Sum)> = vec![];
    let mut main = [Sum::default(); 3];
    let mut duel = (0i64, 0i64); // (kills and deaths where both are known)
    let mut part = (0i64, 0i64); // (kills + assists, the team's kills)
    let mut r6 = [0i64; 5]; // _ek _ed _kost _rounds eps_w
    for (rec, side, p) in games {
        let maps = maps_in(rec);
        n += maps;
        let v3 = [known(p, game, 0), known(p, game, 1), known(p, game, 2)];
        for (sum, v) in main.iter_mut().zip(v3) {
            if let Some(v) = v {
                sum.add(v as f64, maps);
            }
        }
        if let (Some(k), Some(d)) = (v3[0], v3[1]) {
            duel.0 += k;
            duel.1 += d;
        }
        if let (Some(k), Some(a)) = (v3[0], v3[2]) {
            part.0 += k + a;
            part.1 += players(rec, Some(side)).iter().map(|(_, q)| stat_of(q, 0)).sum::<i64>();
        }
        for (key, v) in values(game, p) {
            if stats::is_missing(p, &key) {
                continue;
            }
            if let Value::Number(num) = &v {
                let f = num.as_f64().unwrap_or(0.0);
                match tot.iter_mut().find(|e| e.0 == key) {
                    Some(e) => e.1.add(f, maps),
                    None => tot.push((key, Sum { total: f, maps })),
                }
            }
        }
        let vals = g(p, "values");
        let vi = |k: &str| {
            let v = g(vals, k);
            if py::truthy(v) {
                py::pyint(v).unwrap_or(0)
            } else {
                0
            }
        };
        r6[0] += vi("_ek");
        r6[1] += vi("_ed");
        r6[2] += vi("_kost");
        r6[3] += vi("_rounds");
        r6[4] += vi("eps") * vi("_rounds");
    }
    let mut out = Map::new();
    for (key, sum) in &tot {
        out.insert(key.clone(), json!(pretty(key, sum.avg())));
    }
    // (Rocket League's three are goals, saves and score: "kills" is only what
    // `rank_key` falls back on, and its assists are its own number)
    let three = stats::base(game).map_or(3, |b| if b[0] == "kills" { 3 } else { 1 });
    for (k, sum) in ["kills", "deaths", "assists"].iter().zip(&main).take(three) {
        out.insert((*k).into(), json!(sum.shown()));
    }
    out.insert("kda".into(), json!(format!("{}/{}/{}", main[0].shown(), main[1].shown(), main[2].shown())));
    out.insert("kd".into(), json!(kd(duel.0, duel.1)));
    out.insert("kp".into(), json!(if part.1 != 0 { format!("{}%", py::round0(100.0 * part.0 as f64 / part.1 as f64)) } else { "0%".into() }));
    if game == "r6" {
        let per = |x: i64| fmt(x as f64 / n.max(1) as f64);
        out.insert("kdl".into(), json!(format!("{}-{}", main[0].shown(), main[1].shown())));
        out.insert("entry".into(), json!(format!("{}/{}", per(r6[0]), per(r6[1]))));
        out.insert("kost".into(), json!(if r6[3] != 0 { format!("{}%", py::round0(100.0 * r6[2] as f64 / r6[3] as f64)) } else { "-".into() }));
        let eps = if r6[3] != 0 { json!(py::round0(r6[4] as f64 / r6[3] as f64).to_string()) } else { out.get("eps").cloned().unwrap_or(json!("0")) };
        out.insert("eps".into(), eps);
        if r6[3] != 0 {
            out.insert("kpr".into(), json!(format!("{:.2}", duel.0 as f64 / r6[3] as f64)));
        }
    }
    (out, n as usize)
}

/// A whole team's numbers in one save, as one player's (`aggregate` averages them).
pub fn team_line(rec: &Value, side: &str) -> Value {
    let ps: Vec<&Value> = players(rec, Some(side)).into_iter().map(|(_, p)| p).collect();
    let mut missing: Vec<String> = vec![];
    for p in &ps {
        for k in list(g(p, "missing")) {
            let k = py::pystr(k);
            if !missing.contains(&k) {
                missing.push(k);
            }
        }
    }
    let mut keys: Vec<String> = vec![];
    for p in &ps {
        for (k, v) in g(p, "values").as_object().into_iter().flatten() {
            if v.is_number() && !keys.contains(k) {
                keys.push(k.clone());
            }
        }
    }
    let rounds: i64 = ps.iter().map(|p| py::int_loose(g(g(p, "values"), "_rounds"))).sum();
    let mut vals = Map::new();
    for k in keys {
        let xs: Vec<f64> = ps.iter().filter_map(|p| g(g(p, "values"), &k).as_f64()).collect();
        let sum: f64 = xs.iter().sum();
        let v = if k == "eps" && rounds > 0 {
            ps.iter().map(|p| py::int_loose(g(g(p, "values"), "eps")) * py::int_loose(g(g(p, "values"), "_rounds"))).sum::<i64>() as f64 / rounds as f64
        } else if stats::per_player(&k) || k == "eps" {
            sum / xs.len().max(1) as f64
        } else {
            sum
        };
        // (whole numbers stay whole: a map's own totals)
        vals.insert(k, if v == v.trunc() { json!(v as i64) } else { json!(v) });
    }
    let three: Vec<i64> = (0..3).map(|i| ps.iter().map(|p| stat_of(p, i)).sum()).collect();
    json!({"name": "team", "stats": three, "values": vals, "missing": missing})
}

/// For "top player": the last H2H row when it's a number, then kills.
pub fn rank_key(agg: &Map<String, Value>, row_keys: &[String]) -> (f64, f64) {
    let first = row_keys.last().and_then(|k| agg.get(k)).and_then(num);
    let kills = agg.get("kills").and_then(num);
    let k0 = kills.filter(|x| *x != 0.0).unwrap_or(0.0);
    (first.unwrap_or(k0), k0)
}

/// In-game names that played for the team in the window (most games first).
pub fn team_players(records: &[Value], game: &str, team: &str, w: Window) -> Vec<String> {
    let mut counts: Vec<(String, i64, String)> = vec![];
    for (r, side) in team_games(records, game, team, w) {
        for (_, p) in players(r, Some(side)) {
            let k = ign_key(&p["name"]);
            if let Some(e) = counts.iter_mut().find(|e| e.0 == k) {
                e.1 += 1;
            } else {
                counts.push((k, 1, py::str_or_blank(&p["name"])));
            }
        }
    }
    counts.sort_by_key(|e| std::cmp::Reverse(e.1));
    counts.into_iter().map(|e| e.2).collect()
}

/// The two teams' maps or series against each other in one game (last n):
/// (team1 wins, team2 wins, played).
pub fn meetings(records: &[Value], game: &str, team1: &Value, team2: &Value, unit: Unit, n: i64) -> (i64, i64, usize) {
    let pair: HashSet<String> = [low(team1), low(team2)].into_iter().collect();
    let mine: Vec<&Value> = counted(records, game).into_iter().filter(|r| team_set(r) == pair).collect();
    let mut played = match unit {
        Unit::Series => series(&mine),
        Unit::Maps => map_results(&mine),
    };
    if n >= 0 {
        let skip = played.len().saturating_sub(n as usize);
        played = played.split_off(skip);
    }
    let (mut w1, mut w2) = (0, 0);
    for x in &played {
        let (a, b) = (num(&x["score1"]), num(&x["score2"]));
        let (Some(a), Some(b)) = (a, b) else { continue };
        if a == b {
            continue;
        }
        let winner = if a > b { &x["team1"] } else { &x["team2"] };
        if low(winner) == low(team1) {
            w1 += 1;
        } else {
            w2 += 1;
        }
    }
    (w1, w2, played.len())
}

// --- exports ----------------------------------------------------------------------------

pub const PLAYER_COLS: [&str; 18] = ["Saved", "Date", "Event", "Stage", "Game", "Series", "Map", "Team", "Opponent", "Side",
    "Series score", "Map score", "Player", "Character", "Kills", "Deaths", "Assists", "K/D"];
pub const MATCH_COLS: [&str; 19] = ["Saved", "Date", "Event", "Stage", "Game", "Series", "Map", "Team 1", "Score 1", "Score 2", "Team 2",
    "Map score 1", "Map score 2", "Tournament", "Workspace", "Map name", "Mode", "Map winner", "Counted"];

fn when(r: &Value) -> String {
    local_date(saved_at(r), "%Y-%m-%d %H:%M")
}

/// `str(x)` for a CSV cell (None -> "").
fn cell(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        other => py::pystr(other),
    }
}

fn getd(r: &Value, k: &str, d: Value) -> Value {
    r.get(k).cloned().unwrap_or(d)
}

pub fn players_csv(records: &[Value]) -> String {
    let mut extra: Vec<String> = vec![];
    for r in records {
        for (_, p) in players(r, None) {
            if let Some(m) = p.get("values").and_then(Value::as_object) {
                for k in m.keys() {
                    if !k.starts_with('_') && !extra.contains(k) {
                        extra.push(k.clone());
                    }
                }
            }
        }
    }
    let mut out = String::new();
    let mut head: Vec<String> = PLAYER_COLS.iter().map(|s| s.to_string()).collect();
    head.extend(extra.iter().map(|k| k.to_uppercase()));
    out.push_str(&csvpy::row(&head, ',', "\r\n"));
    for r in records {
        let st = g(r, "stats");
        for (side, p) in players(r, None) {
            let other = if side == "left" { "right" } else { "left" };
            let s: Vec<i64> = (0..3).map(|i| stat_of(p, i)).collect();
            let s_raw = match p.get("stats") {
                Some(x) if py::truthy(x) => x.clone(),
                _ => json!([0, 0, 0]),
            };
            // (a number that was never read: an empty cell, not a 0)
            let pgame = py::or_str(g(r, "game"));
            let read = |i: usize| if known(p, &pgame, i).is_some() { cell(&s_raw[i]) } else { String::new() };
            let vals = g(p, "values");
            let sc = |t: &Value| t.get("score").map(cell).unwrap_or_default();
            let mut row = vec![when(r), cell(&getd(r, "date", json!(""))), cell(&getd(r, "event", json!(""))), cell(&getd(r, "stage", json!(""))),
                cell(&getd(r, "game_name", json!(""))), cell(&getd(r, "series_id", json!(""))), cell(&getd(r, "map", json!(1))),
                cell(&r[side]["name"]), cell(&r[other]["name"]), side.to_string(),
                format!("{}-{}", sc(&r[side]), sc(&r[other])),
                format!("{}-{}", sc(g(st, side)), sc(g(st, other))),
                cell(&getd(p, "name", json!(""))), cell(&getd(p, "character", json!(""))),
                read(0), read(1), read(2), if read(0).is_empty() || read(1).is_empty() { String::new() } else { kd(s[0], s[1]) }];
            for k in &extra {
                row.push(if stats::is_missing(p, k) { String::new() } else { cell(g(vals, k)) });
            }
            out.push_str(&csvpy::row(&row, ',', "\r\n"));
        }
    }
    out
}

pub fn matches_csv(records: &[Value]) -> String {
    let mut out = csvpy::row(&MATCH_COLS.iter().map(|s| s.to_string()).collect::<Vec<_>>(), ',', "\r\n");
    for r in records {
        let st = g(r, "stats");
        let sc = |t: &Value| t.get("score").map(cell).unwrap_or_default();
        let row = vec![when(r), cell(&getd(r, "date", json!(""))), cell(&getd(r, "event", json!(""))), cell(&getd(r, "stage", json!(""))),
            cell(&getd(r, "game_name", json!(""))), cell(&getd(r, "series_id", json!(""))), cell(&getd(r, "map", json!(1))),
            cell(&r["left"]["name"]), sc(&r["left"]), sc(&r["right"]), cell(&r["right"]["name"]),
            map_score(r).map(|x| cell(&x.0)).unwrap_or_else(|| sc(g(st, "left"))), map_score(r).map(|x| cell(&x.1)).unwrap_or_else(|| sc(g(st, "right"))),
            cell(&getd(r, "tournament", json!(""))), cell(&getd(r, "workspace", json!(""))),
            cell(g(r, "map_name")), cell(g(r, "mode")),
            g(r, "winner").as_str().filter(|w| SIDES.contains(w)).map(|w| cell(&r[w]["name"])).unwrap_or_default(),
            if excluded(r) { "No" } else { "Yes" }.to_string()];
        out.push_str(&csvpy::row(&row, ',', "\r\n"));
    }
    out
}

/// matches.csv + players.csv (with a BOM, for Excel) + matches.json, zipped.
pub fn export_zip(records: &[Value]) -> std::io::Result<Vec<u8>> {
    use std::io::Write;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        z.start_file("matches.csv", o)?;
        z.write_all(format!("\u{feff}{}", matches_csv(records)).as_bytes())?;
        z.start_file("players.csv", o)?;
        z.write_all(format!("\u{feff}{}", players_csv(records)).as_bytes())?;
        z.start_file("matches.json", o)?;
        z.write_all(scc_core::pyjson::dumps_indent_utf8(&Value::Array(records.to_vec()), 1).as_bytes())?;
        z.finish()?;
    }
    Ok(buf.into_inner())
}

pub fn export_name(records: &[Value]) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let name = if records.len() == 1 {
        let r = &records[0];
        let side = |s: &str| {
            let sh = py::or_str(g(&r[s], "short"));
            if sh.is_empty() {
                py::str_or_blank(&r[s]["name"])
            } else {
                sh
            }
        };
        let mut n = format!("{} {} vs {}", cell(&getd(r, "date", json!(""))), side("left"), side("right"));
        let map = py::pyint(&getd(r, "map", json!(1))).unwrap_or(1);
        if map > 1 {
            n.push_str(&format!(" map {}", map));
        }
        n
    } else {
        format!("SCC match stats {}", scc_core::util::strftime("%Y-%m-%d"))
    };
    let re = R.get_or_init(|| Regex::new(r"[^\w\- .()&]+").unwrap());
    let out = re.replace_all(&name, "").trim().to_string();
    if out.is_empty() {
        "match stats".into()
    } else {
        out
    }
}

// --- the folder --------------------------------------------------------------------------

/// The saves on this PC (DATA_DIR/match-stats), kept in memory too.
pub struct MatchStore {
    pub folder: PathBuf,
    inner: Mutex<(u64, std::sync::Arc<Vec<Value>>)>,
}

impl MatchStore {
    pub fn open(folder: PathBuf) -> MatchStore {
        let recs = load(&folder);
        MatchStore { folder, inner: Mutex::new((0, std::sync::Arc::new(recs))) }
    }

    pub fn rev(&self) -> u64 {
        self.inner.lock().0
    }

    /// The saves, oldest first (shared: never changed in place).
    pub fn all(&self) -> std::sync::Arc<Vec<Value>> {
        self.inner.lock().1.clone()
    }

    pub fn get(&self, id: &str) -> Option<Value> {
        self.all().iter().find(|r| r["id"] == id).cloned()
    }

    pub fn save(&self, gl: &Value, stats_data: Option<&Value>, feeds: &Map<String, Value>, workspace: &str, tournament: &str) -> std::io::Result<Value> {
        let rec = {
            let inner = self.inner.lock();
            make(gl, stats_data, feeds, &inner.1, workspace, tournament, None)
        };
        self.put(rec)
    }

    /// Writes a save: a new one, or the same one (by id) changed.
    pub fn put(&self, rec: Value) -> std::io::Result<Value> {
        let mut inner = self.inner.lock();
        std::fs::create_dir_all(&self.folder)?;
        scc_core::safefile::write_json(&self.folder.join(format!("{}.json", rid(&rec))), &rec, true, Some(1))?;
        let mut v = (*inner.1).clone();
        match v.iter_mut().find(|r| r["id"] == rec["id"]) {
            Some(r) => *r = rec.clone(),
            None => v.push(rec.clone()),
        }
        inner.1 = std::sync::Arc::new(v);
        inner.0 += 1;
        Ok(rec)
    }

    /// Moved to .deleted/, never thrown away.
    pub fn delete(&self, id: &str) -> crate::error::R<()> {
        static R: OnceLock<Regex> = OnceLock::new();
        let mut inner = self.inner.lock();
        let safe = R.get_or_init(|| Regex::new(r"[^\w\-]").unwrap()).replace_all(id, "").into_owned();
        let src = self.folder.join(format!("{}.json", safe));
        if !src.is_file() {
            return Err(crate::error::key("No such saved match"));
        }
        let bin = self.folder.join(".deleted");
        std::fs::create_dir_all(&bin)?;
        scc_core::safefile::replace(&src, &bin.join(src.file_name().unwrap()))?;
        let v: Vec<Value> = inner.1.iter().filter(|r| r["id"] != id).cloned().collect();
        inner.1 = std::sync::Arc::new(v);
        inner.0 += 1;
        Ok(())
    }

    /// Puts back every deleted save.
    pub fn restore_all(&self) -> std::io::Result<usize> {
        let bin = self.folder.join(".deleted");
        let mut n = 0;
        let mut inner = self.inner.lock();
        if bin.is_dir() {
            for name in crate::util::listdir(&bin) {
                if name.ends_with(".json") && !self.folder.join(&name).exists() {
                    scc_core::safefile::replace(&bin.join(&name), &self.folder.join(&name))?;
                    n += 1;
                }
            }
        }
        inner.1 = std::sync::Arc::new(load(&self.folder));
        inner.0 += 1;
        Ok(n)
    }
}

fn load(folder: &Path) -> Vec<Value> {
    let mut out = vec![];
    if folder.is_dir() {
        let names = crate::util::listdir(folder);
        let skip = names.len().saturating_sub(MAX_KEEP);
        let log = crate::log();
        for name in names.into_iter().skip(skip) {
            if !name.ends_with(".json") {
                continue;
            }
            let what = format!("Saved match stats ({})", name);
            let r = scc_core::safefile::read_json_with(
                &folder.join(&name),
                None,
                &scc_core::safefile::ReadOpts { what: Some(&what), log: Some(&log), ..Default::default() },
            );
            if let Some(r) = r {
                if py::truthy(g(&r, "id")) && g(&r, "left").is_object() && g(&r, "right").is_object() {
                    out.push(r);
                }
            }
        }
    }
    out.sort_by(|a, b| saved_at(a).partial_cmp(&saved_at(b)).unwrap_or(std::cmp::Ordering::Equal));
    out
}

#[allow(dead_code)]
fn _unused() -> Option<(String, String)> {
    let _ = ign_key_s("");
    Some(teams_of(&json!({"left": {"name": ""}, "right": {"name": ""}})))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gl(l: &str, r: &str, ls: i64, rs: i64) -> Value {
        json!({"event": "E", "stage": "", "best_of": 3, "left": {"name": l, "short": "", "logo": "", "color": "", "score": ls, "game": ""},
               "right": {"name": r, "short": "", "logo": "", "color": "", "score": rs, "game": ""}})
    }

    #[test]
    fn series_and_meetings() {
        let st = json!({"game": "valorant", "left": {"score": 13, "players": [{"name": "Ace", "stats": [20, 10, 5], "values": {"acs": 250}}]},
                        "right": {"score": 9, "players": [{"name": "Bee", "stats": [10, 20, 2], "values": {"acs": 150}}]}});
        let a = make(&gl("SCC", "GMU", 1, 0), Some(&st), &Map::new(), &[], "W", "T", Some(1_700_000_000.0));
        let b = make(&gl("SCC", "GMU", 2, 0), Some(&st), &Map::new(), std::slice::from_ref(&a), "W", "T", Some(1_700_000_100.0));
        assert_eq!(b["series_id"], a["id"]);
        assert_eq!(b["map"], 2);
        let recs = vec![a.clone(), b.clone()];
        let res = results_list(&recs);
        assert_eq!(res.as_array().unwrap().len(), 1);
        assert_eq!(res[0]["score1"], "2");
        assert_eq!(meetings(&recs, "valorant", &json!("scc"), &json!("GMU"), Unit::Series, -1), (1, 0, 1));
        let games = player_games(&recs, "valorant", &[&json!("ace#NA1")], Window { unit: Unit::Series, n: 5, vs: None });
        assert_eq!(games.len(), 2);
        let (agg, n) = aggregate("valorant", &games);
        assert_eq!(n, 2);
        assert_eq!(agg["kda"], "20/10/5");
        assert_eq!(agg["acs"], "250");
        assert_eq!(agg["kp"], "125%");
        assert_eq!(team_players(&recs, "valorant", "SCC", Window { unit: Unit::Series, n: 5, vs: None }), vec!["Ace".to_string()]);
        assert_eq!(summary(&a)["map_score"], "13-9");
        assert_eq!(count_label(5, Unit::Maps, "valorant"), "LAST 5 MAPS");
        assert_eq!(count_label(1, Unit::Series, "lol"), "LAST 1 SERIES");
        assert_eq!(clean_count(&json!("x")), 0);
        assert_eq!(clean_count(&json!(-3)), -1);
        let z = export_zip(&recs).unwrap();
        assert!(z.len() > 100);
        assert!(players_csv(&recs).contains("ACS"));
    }
}
