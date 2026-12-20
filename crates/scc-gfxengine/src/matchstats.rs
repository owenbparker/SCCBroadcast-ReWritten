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
    py::parse_float(s.trim().trim_end_matches('%'))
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

pub fn count_label(n: i64) -> String {
    if n == 0 {
        "THIS GAME".into()
    } else if n < 0 {
        "ALL MATCHES".into()
    } else {
        format!("LAST {} MATCH{}", n, if n == 1 { "" } else { "ES" })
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
        "version": 1, "id": new_id(), "saved_at": now, "date": local_date(now, "%Y-%m-%d"),
        "workspace": workspace, "tournament": tournament,
        "event": gl.get("event").cloned().unwrap_or(json!("")), "stage": gl.get("stage").cloned().unwrap_or(json!("")),
        "best_of": gl.get("best_of").cloned().unwrap_or(json!(3)),
        "game": game, "game_name": gname,
        "left": team_part(g(gl, "left")), "right": team_part(g(gl, "right")),
        "stats": stats_data.filter(|s| py::truthy(s)).cloned().unwrap_or(Value::Null), "hud": hud,
    });
    let sid = series_of(&rec, previous);
    let map = previous.iter().filter(|r| r.get("series_id").map(|x| x == &json!(sid)).unwrap_or(false)).count() + 1;
    rec["series_id"] = json!(sid);
    rec["map"] = json!(map);
    rec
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

/// The series this save is a map of.
fn series_of(rec: &Value, previous: &[Value]) -> String {
    for r in previous.iter().rev() {
        if g(r, "date") == &rec["date"] && team_set(r) == team_set(rec) && low(g(r, "stage")) == low(&rec["stage"]) && low(g(r, "event")) == low(&rec["event"]) {
            return series_id(r);
        }
        if g(r, "date") != &rec["date"] {
            break;
        }
    }
    rid(rec)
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
    let map_score = if py::truthy(st_o) {
        let a = g(st_o, "left").get("score").map(py::pystr).unwrap_or_default();
        let b = g(st_o, "right").get("score").map(py::pystr).unwrap_or_default();
        format!("{}-{}", a, b)
    } else {
        String::new()
    };
    json!({"id": r["id"], "date": gv("date", json!("")), "saved_at": gv("saved_at", json!(0)), "game": gv("game", json!("")),
           "game_name": gv("game_name", json!("")), "event": gv("event", json!("")), "stage": gv("stage", json!("")),
           "team1": r["left"]["name"], "team2": r["right"]["name"],
           "score1": sc(&r["left"]), "score2": sc(&r["right"]),
           "map": gv("map", json!(1)), "series_id": r.get("series_id").cloned().unwrap_or_else(|| r["id"].clone()), "players": players,
           "map_score": map_score,
           "tournament": gv("tournament", json!("")), "workspace": gv("workspace", json!(""))})
}

fn saved_at(r: &Value) -> f64 {
    py::pyfloat(g(r, "saved_at")).unwrap_or(0.0)
}

/// One result a series, oldest first.
pub fn series(records: &[&Value]) -> Vec<Value> {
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

/// As Global "results" (results.py), for the Recent Results graphic.
pub fn results_list(records: &[Value]) -> Value {
    let refs: Vec<&Value> = records.iter().collect();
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

/// The saves in the last n series (newest series first).
fn last_matches<'a>(recs: &[&'a Value], n: i64) -> Vec<&'a Value> {
    if n < 0 {
        return recs.to_vec();
    }
    let mut sorted: Vec<&Value> = recs.to_vec();
    sorted.sort_by(|a, b| saved_at(b).partial_cmp(&saved_at(a)).unwrap_or(std::cmp::Ordering::Equal));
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

pub type Game<'a> = (&'a Value, &'static str, &'a Value);

/// [(save, side, player)] of the player (any of ids) in their last n matches.
pub fn player_games<'a>(records: &'a [Value], game: &str, ids: &[&Value], n: i64) -> Vec<Game<'a>> {
    let ids: HashSet<String> = ids.iter().map(|i| ign_key(i)).filter(|i| !i.is_empty()).collect();
    let mine: Vec<&Value> = records
        .iter()
        .filter(|r| (game.is_empty() || g(r, "game") == game) && players(r, None).iter().any(|(_, p)| ids.contains(&ign_key(&p["name"]))))
        .collect();
    let mut out = vec![];
    for r in last_matches(&mine, n) {
        for (s, p) in players(r, None) {
            if ids.contains(&ign_key(&p["name"])) {
                out.push((r, s, p));
                break;
            }
        }
    }
    out
}

fn fmt(x: f64) -> String {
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

/// A player's numbers over their saved games -> ({key: shown}, played).
pub fn aggregate(game: &str, games: &[Game]) -> (Map<String, Value>, usize) {
    if games.is_empty() {
        return (Map::new(), 0);
    }
    let n = games.len();
    let mut tot: Vec<(String, f64, i64)> = vec![];
    let (mut k, mut d, mut a, mut team_kills) = (0i64, 0i64, 0i64, 0i64);
    let mut r6 = [0i64; 5]; // _ek _ed _kost _rounds eps_w
    for (rec, side, p) in games {
        k += stat_of(p, 0);
        d += stat_of(p, 1);
        a += stat_of(p, 2);
        team_kills += players(rec, Some(side)).iter().map(|(_, q)| stat_of(q, 0)).sum::<i64>();
        for (key, v) in values(game, p) {
            if let Value::Number(num) = &v {
                let f = num.as_f64().unwrap_or(0.0);
                if let Some(e) = tot.iter_mut().find(|e| e.0 == key) {
                    e.1 += f;
                    e.2 += 1;
                } else {
                    tot.push((key, f, 1));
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
    for (key, s, c) in &tot {
        if *c != 0 {
            out.insert(key.clone(), json!(fmt(s / *c as f64)));
        }
    }
    let nf = n as f64;
    out.insert("kills".into(), json!(fmt(k as f64 / nf)));
    out.insert("deaths".into(), json!(fmt(d as f64 / nf)));
    out.insert("assists".into(), json!(fmt(a as f64 / nf)));
    out.insert("kda".into(), json!(format!("{}/{}/{}", fmt(k as f64 / nf), fmt(d as f64 / nf), fmt(a as f64 / nf))));
    out.insert("kd".into(), json!(kd(k, d)));
    out.insert("kp".into(), json!(if team_kills != 0 { format!("{}%", py::round0(100.0 * (k + a) as f64 / team_kills as f64)) } else { "0%".into() }));
    if game == "r6" {
        out.insert("kdl".into(), json!(format!("{}-{}", k, d)));
        out.insert("entry".into(), json!(format!("{}/{}", r6[0], r6[1])));
        out.insert("kost".into(), json!(if r6[3] != 0 { format!("{}%", py::round0(100.0 * r6[2] as f64 / r6[3] as f64)) } else { "-".into() }));
        let eps = if r6[3] != 0 { json!(py::round0(r6[4] as f64 / r6[3] as f64).to_string()) } else { out.get("eps").cloned().unwrap_or(json!("0")) };
        out.insert("eps".into(), eps);
    }
    (out, n)
}

/// For "top player": the last H2H row when it's a number, then kills.
pub fn rank_key(agg: &Map<String, Value>, row_keys: &[String]) -> (f64, f64) {
    let first = row_keys.last().and_then(|k| agg.get(k)).and_then(num);
    let kills = agg.get("kills").and_then(num);
    let k0 = kills.filter(|x| *x != 0.0).unwrap_or(0.0);
    (first.unwrap_or(k0), k0)
}

/// In-game names that played for the team in its last n matches (most games first).
pub fn team_players(records: &[Value], game: &str, team: &str, n: i64) -> Vec<String> {
    let mine: Vec<&Value> = records.iter().filter(|r| (game.is_empty() || g(r, "game") == game) && side_of(r, team).is_some()).collect();
    let mut counts: Vec<(String, i64, String)> = vec![];
    for r in last_matches(&mine, n) {
        for (_, p) in players(r, side_of(r, team)) {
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

/// The two teams' series against each other (last n): (team1 wins, team2 wins, played).
pub fn meetings(records: &[Value], team1: &Value, team2: &Value, n: i64) -> (i64, i64, usize) {
    let pair: HashSet<String> = [low(team1), low(team2)].into_iter().collect();
    let mine: Vec<&Value> = records.iter().filter(|r| team_set(r) == pair).collect();
    let mut played = series(&mine);
    if n >= 0 {
        played = if n == 0 {
            vec![]
        } else {
            let skip = played.len().saturating_sub(n as usize);
            played.split_off(skip)
        };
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
pub const MATCH_COLS: [&str; 15] = ["Saved", "Date", "Event", "Stage", "Game", "Series", "Map", "Team 1", "Score 1", "Score 2", "Team 2",
    "Map score 1", "Map score 2", "Tournament", "Workspace"];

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
            let vals = g(p, "values");
            let sc = |t: &Value| t.get("score").map(cell).unwrap_or_default();
            let mut row = vec![when(r), cell(&getd(r, "date", json!(""))), cell(&getd(r, "event", json!(""))), cell(&getd(r, "stage", json!(""))),
                cell(&getd(r, "game_name", json!(""))), cell(&getd(r, "series_id", json!(""))), cell(&getd(r, "map", json!(1))),
                cell(&r[side]["name"]), cell(&r[other]["name"]), side.to_string(),
                format!("{}-{}", sc(&r[side]), sc(&r[other])),
                format!("{}-{}", sc(g(st, side)), sc(g(st, other))),
                cell(&getd(p, "name", json!(""))), cell(&getd(p, "character", json!(""))),
                cell(&s_raw[0]), cell(&s_raw[1]), cell(&s_raw[2]), kd(s[0], s[1])];
            for k in &extra {
                row.push(cell(g(vals, k)));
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
            sc(g(st, "left")), sc(g(st, "right")), cell(&getd(r, "tournament", json!(""))), cell(&getd(r, "workspace", json!("")))];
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
        let mut inner = self.inner.lock();
        let rec = make(gl, stats_data, feeds, &inner.1, workspace, tournament, None);
        std::fs::create_dir_all(&self.folder)?;
        scc_core::safefile::write_json(&self.folder.join(format!("{}.json", rid(&rec))), &rec, true, Some(1))?;
        let mut v = (*inner.1).clone();
        v.push(rec.clone());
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
        assert_eq!(meetings(&recs, &json!("scc"), &json!("GMU"), -1), (1, 0, 1));
        let games = player_games(&recs, "valorant", &[&json!("ace#NA1")], 5);
        assert_eq!(games.len(), 2);
        let (agg, n) = aggregate("valorant", &games);
        assert_eq!(n, 2);
        assert_eq!(agg["kda"], "20/10/5");
        assert_eq!(agg["acs"], "250");
        assert_eq!(agg["kp"], "125%");
        assert_eq!(team_players(&recs, "valorant", "SCC", 5), vec!["Ace".to_string()]);
        assert_eq!(summary(&a)["map_score"], "13-9");
        assert_eq!(count_label(5), "LAST 5 MATCHES");
        assert_eq!(clean_count(&json!("x")), 0);
        assert_eq!(clean_count(&json!(-3)), -1);
        let z = export_zip(&recs).unwrap();
        assert!(z.len() > 100);
        assert!(players_csv(&recs).contains("ACS"));
    }
}
