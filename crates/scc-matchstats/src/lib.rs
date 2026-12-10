//! Saved match stats: "Save stats and export data" (owen, 2026-12-10).
//!
//! The Rust side of SCCBE `apps/gfxengine/gfxengine/matchstats.py` (PR #162),
//! same files and same sums, so both apps read each other's saves:
//!
//! - One JSON file a save in `<data>/gfxengine/match-stats/<id>.json`: both
//!   teams and the series score from Global, the game's final stats (every
//!   player's numbers), the connected HUDs' fields (map picks and bans...).
//!   Records are kept as JSON values, so fields this crate doesn't know are
//!   never dropped. Delete moves the file to `.deleted/` (never thrown away).
//! - Saves on the same day with the same two teams, stage and event are one
//!   match (a series), so saving after every map works.
//! - Recent Results ("Recent match data"): one row a series.
//! - Head to Head over the last N matches: a player's average a game, K/D and
//!   KP% from the totals; the two teams' record against each other.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const SIDES: [&str; 2] = ["left", "right"];
pub const MAX_KEEP: usize = 5000;
/// Control's choices: 0 = this game (live), -1 = every saved match.
pub const COUNTS: [i64; 8] = [0, 3, 5, 10, 15, 20, 30, -1];

fn low(v: &Value) -> String {
    v.as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

pub fn ign_key(v: &str) -> String {
    v.split('#').next().unwrap_or("").trim().to_lowercase()
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn f(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(t) => t.trim().trim_end_matches('%').parse().ok(),
        _ => None,
    }
}

fn saved_at(r: &Value) -> f64 {
    r.get("saved_at").and_then(f).unwrap_or(0.0)
}

fn series_id(r: &Value) -> String {
    let sid = s(r, "series_id");
    if sid.is_empty() { s(r, "id").to_string() } else { sid.to_string() }
}

pub fn clean_count(v: &Value) -> i64 {
    match f(v) {
        Some(n) if n < 0.0 => -1,
        Some(n) => (n as i64).min(500),
        None => 0,
    }
}

pub fn count_label(n: i64) -> String {
    match n {
        0 => "THIS GAME".into(),
        n if n < 0 => "ALL MATCHES".into(),
        1 => "LAST 1 MATCH".into(),
        n => format!("LAST {n} MATCHES"),
    }
}

fn teams(r: &Value) -> [String; 2] {
    let mut t = [low(&r["left"]["name"]), low(&r["right"]["name"])];
    t.sort();
    t
}

/// The series a new save joins: the last save of the same day with the same
/// two teams, stage and event; else its own id.
pub fn series_of(rec: &Value, previous: &[Value]) -> String {
    for r in previous.iter().rev() {
        if s(r, "date") != s(rec, "date") {
            break;
        }
        if teams(r) == teams(rec) && low(&r["stage"]) == low(&rec["stage"]) && low(&r["event"]) == low(&rec["event"]) {
            return series_id(r);
        }
    }
    s(rec, "id").to_string()
}

/// Gives a new record (id, date, left/right, stats, hud... filled in by the
/// caller) its series and map number.
pub fn place(mut rec: Value, previous: &[Value]) -> Value {
    let sid = series_of(&rec, previous);
    let map = previous.iter().filter(|r| series_id(r) == sid).count() + 1;
    rec["series_id"] = json!(sid);
    rec["map"] = json!(map);
    rec
}

fn players<'a>(rec: &'a Value, side: Option<&'a str>) -> impl Iterator<Item = (&'a str, &'a Value)> + 'a {
    let sides: Vec<&str> = match side { Some(x) => vec![x], None => SIDES.to_vec() };
    sides.into_iter().flat_map(move |sd| {
        rec["stats"][sd]["players"].as_array().map(|a| a.as_slice()).unwrap_or(&[]).iter()
            .filter(|p| !s(p, "name").is_empty()).map(move |p| (sd, p))
    })
}

fn score_str(v: &Value) -> String {
    match v { Value::String(t) => t.clone(), Value::Null => String::new(), o => o.to_string() }
}

/// One result a series, oldest first: its last save's series score (or the
/// map's score when the series score was never set).
pub fn series(records: &[Value]) -> Vec<Value> {
    let mut order: Vec<String> = Vec::new();
    let mut last: HashMap<String, &Value> = HashMap::new();
    for r in records {
        let sid = series_id(r);
        if !last.contains_key(&sid) { order.push(sid.clone()); }
        last.insert(sid, r);
    }
    let mut list: Vec<(&String, &Value)> = order.iter().map(|k| (k, last[k])).collect();
    list.sort_by(|a, b| saved_at(a.1).partial_cmp(&saved_at(b.1)).unwrap_or(std::cmp::Ordering::Equal));
    list.into_iter().map(|(sid, r)| {
        let (mut s1, mut s2) = (r["left"]["score"].clone(), r["right"]["score"].clone());
        let zero = |v: &Value| f(v).unwrap_or(0.0) == 0.0;
        if zero(&s1) && zero(&s2) && r["stats"].is_object() {
            s1 = r["stats"]["left"]["score"].clone();
            s2 = r["stats"]["right"]["score"].clone();
        }
        let stage = s(r, "stage");
        let label = if !stage.is_empty() { stage } else if !s(r, "game_name").is_empty() { s(r, "game_name") } else { s(r, "event") };
        json!({"id": sid, "label": label, "date": s(r, "date"), "team1": r["left"]["name"], "score1": score_str(&s1),
               "team2": r["right"]["name"], "score2": score_str(&s2)})
    }).collect()
}

/// As Global "results", for the Recent Results graphic.
pub fn results_list(records: &[Value]) -> Vec<Value> {
    series(records)
}

/// The saves in the last n series (newest first; n < 0: all).
fn last_matches<'a>(recs: &[&'a Value], n: i64) -> Vec<&'a Value> {
    let mut sorted = recs.to_vec();
    sorted.sort_by(|a, b| saved_at(b).partial_cmp(&saved_at(a)).unwrap_or(std::cmp::Ordering::Equal));
    if n < 0 { return sorted; }
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for r in sorted {
        let sid = series_id(r);
        if !seen.contains(&sid) {
            if seen.len() as i64 >= n { continue; }
            seen.push(sid);
        }
        out.push(r);
    }
    out
}

/// (save, side, player) of the player (any of ids) in their last n matches.
pub fn player_games<'a>(records: &'a [Value], game: &str, ids: &[&str], n: i64) -> Vec<(&'a Value, &'a str, &'a Value)> {
    let ids: Vec<String> = ids.iter().map(|i| ign_key(i)).filter(|i| !i.is_empty()).collect();
    let mine: Vec<&Value> = records.iter()
        .filter(|r| game.is_empty() || s(r, "game") == game)
        .filter(|r| players(r, None).any(|(_, p)| ids.contains(&ign_key(s(p, "name")))))
        .collect();
    last_matches(&mine, n).into_iter().filter_map(|r| {
        players(r, None).find(|(_, p)| ids.contains(&ign_key(s(p, "name")))).map(|(sd, p)| (r, sd, p))
    }).collect()
}

fn base(game: &str) -> [&'static str; 3] {
    if game == "rl" { ["goals", "saves", "score"] } else { ["kills", "deaths", "assists"] }
}

pub fn kd(k: i64, d: i64) -> String {
    if d != 0 { format!("{:.2}", k as f64 / d as f64) } else if k != 0 { format!("{k:.2}") } else { "0.00".into() }
}

fn fmt1(x: f64) -> String {
    let x = (x * 10.0).round() / 10.0;
    if x == x.trunc() { format!("{}", x as i64) } else { format!("{x:.1}") }
}

/// A player's numbers over their saved games -> ({key: shown}, played).
pub fn aggregate(game: &str, games: &[(&Value, &str, &Value)]) -> (Map<String, Value>, usize) {
    let mut out = Map::new();
    let n = games.len();
    if n == 0 { return (out, 0); }
    let (mut k, mut d, mut a, mut team_kills) = (0i64, 0i64, 0i64, 0i64);
    let mut tot: HashMap<String, (f64, usize)> = HashMap::new();
    let (mut ek, mut ed, mut kost, mut rounds, mut eps_w) = (0i64, 0i64, 0i64, 0i64, 0i64);
    let int = |v: &Value| f(v).unwrap_or(0.0) as i64;
    for (rec, side, p) in games {
        let st = &p["stats"];
        let (pk, pd, pa) = (int(&st[0]), int(&st[1]), int(&st[2]));
        k += pk; d += pd; a += pa;
        team_kills += players(rec, Some(side)).map(|(_, q)| int(&q["stats"][0])).sum::<i64>();
        for (i, key) in base(game).iter().enumerate() {
            let e = tot.entry(key.to_string()).or_insert((0.0, 0));
            e.0 += [pk, pd, pa][i] as f64; e.1 += 1;
        }
        if let Some(vals) = p["values"].as_object() {
            for (key, v) in vals {
                if let Value::Number(num) = v {
                    if key.starts_with('_') { continue; }
                    let e = tot.entry(key.clone()).or_insert((0.0, 0));
                    e.0 += num.as_f64().unwrap_or(0.0); e.1 += 1;
                }
            }
            ek += int(&vals.get("_ek").cloned().unwrap_or_default());
            ed += int(&vals.get("_ed").cloned().unwrap_or_default());
            kost += int(&vals.get("_kost").cloned().unwrap_or_default());
            let r = int(&vals.get("_rounds").cloned().unwrap_or_default());
            rounds += r;
            eps_w += int(&vals.get("eps").cloned().unwrap_or_default()) * r;
        }
    }
    for (key, (sum, c)) in &tot {
        if *c > 0 { out.insert(key.clone(), json!(fmt1(sum / *c as f64))); }
    }
    let nf = n as f64;
    out.insert("kills".into(), json!(fmt1(k as f64 / nf)));
    out.insert("deaths".into(), json!(fmt1(d as f64 / nf)));
    out.insert("assists".into(), json!(fmt1(a as f64 / nf)));
    out.insert("kda".into(), json!(format!("{}/{}/{}", fmt1(k as f64 / nf), fmt1(d as f64 / nf), fmt1(a as f64 / nf))));
    out.insert("kd".into(), json!(kd(k, d)));
    out.insert("kp".into(), json!(if team_kills > 0 { format!("{}%", (100.0 * (k + a) as f64 / team_kills as f64).round() as i64) } else { "0%".into() }));
    if game == "r6" {
        out.insert("kdl".into(), json!(format!("{k}-{d}")));
        out.insert("entry".into(), json!(format!("{ek}/{ed}")));
        out.insert("kost".into(), json!(if rounds > 0 { format!("{}%", (100.0 * kost as f64 / rounds as f64).round() as i64) } else { "-".into() }));
        if rounds > 0 { out.insert("eps".into(), json!(((eps_w as f64) / rounds as f64).round() as i64).to_string().into()); }
    }
    (out, n)
}

/// In-game names that played for the team in its last n matches (most games first).
pub fn team_players(records: &[Value], game: &str, team: &str, n: i64) -> Vec<String> {
    let t = team.trim().to_lowercase();
    let side_of = |r: &Value| SIDES.into_iter().find(|sd| !t.is_empty() && low(&r[*sd]["name"]) == t);
    let mine: Vec<&Value> = records.iter().filter(|r| (game.is_empty() || s(r, "game") == game) && side_of(r).is_some()).collect();
    let mut counts: Vec<(String, usize, String)> = Vec::new();
    for r in last_matches(&mine, n) {
        for (_, p) in players(r, side_of(r)) {
            let key = ign_key(s(p, "name"));
            match counts.iter_mut().find(|c| c.0 == key) {
                Some(c) => c.1 += 1,
                None => counts.push((key, 1, s(p, "name").to_string())),
            }
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    counts.into_iter().map(|c| c.2).collect()
}

/// The two teams' series against each other (last n): (team1 wins, team2 wins, played).
pub fn meetings(records: &[Value], team1: &str, team2: &str, n: i64) -> (usize, usize, usize) {
    let mut pair = [team1.trim().to_lowercase(), team2.trim().to_lowercase()];
    pair.sort();
    let mine: Vec<Value> = records.iter().filter(|r| teams(r) == pair).cloned().collect();
    let mut played = series(&mine);
    if n >= 0 { let keep = (n as usize).min(played.len()); played = played.split_off(played.len() - keep); }
    let (mut w1, mut w2) = (0, 0);
    for x in &played {
        if let (Some(a), Some(b)) = (f(&x["score1"]), f(&x["score2"])) {
            if a == b { continue; }
            let winner = if a > b { &x["team1"] } else { &x["team2"] };
            if low(winner) == team1.trim().to_lowercase() { w1 += 1 } else { w2 += 1 }
        }
    }
    (w1, w2, played.len())
}

// --- exports --------------------------------------------------------------------------

fn csv_cell(v: &str) -> String {
    if v.contains([',', '"', '\n', '\r']) { format!("\"{}\"", v.replace('"', "\"\"")) } else { v.to_string() }
}

fn csv_row(cells: &[String]) -> String {
    cells.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(",") + "\r\n"
}

fn txt(v: &Value) -> String { score_str(v) }

pub const MATCH_COLS: [&str; 15] = ["Saved", "Date", "Event", "Stage", "Game", "Series", "Map", "Team 1", "Score 1", "Score 2",
                                    "Team 2", "Map score 1", "Map score 2", "Tournament", "Workspace"];

/// matches.csv (the caller adds a BOM for Excel). `when` formats saved_at.
pub fn matches_csv(records: &[Value], when: impl Fn(f64) -> String) -> String {
    let mut out = csv_row(&MATCH_COLS.map(String::from));
    for r in records {
        out += &csv_row(&[when(saved_at(r)), txt(&r["date"]), txt(&r["event"]), txt(&r["stage"]), txt(&r["game_name"]),
                          series_id(r), txt(&r["map"]), txt(&r["left"]["name"]), txt(&r["left"]["score"]), txt(&r["right"]["score"]),
                          txt(&r["right"]["name"]), txt(&r["stats"]["left"]["score"]), txt(&r["stats"]["right"]["score"]),
                          txt(&r["tournament"]), txt(&r["workspace"])]);
    }
    out
}

pub const PLAYER_COLS: [&str; 18] = ["Saved", "Date", "Event", "Stage", "Game", "Series", "Map", "Team", "Opponent", "Side",
                                     "Series score", "Map score", "Player", "Character", "Kills", "Deaths", "Assists", "K/D"];

/// players.csv: one row a player a save, the game's own numbers after the common ones.
pub fn players_csv(records: &[Value], when: impl Fn(f64) -> String) -> String {
    let mut extra: Vec<String> = Vec::new();
    for r in records {
        for (_, p) in players(r, None) {
            for k in p["values"].as_object().map(|m| m.keys().cloned().collect::<Vec<_>>()).unwrap_or_default() {
                if !k.starts_with('_') && !extra.contains(&k) { extra.push(k); }
            }
        }
    }
    let mut head: Vec<String> = PLAYER_COLS.map(String::from).to_vec();
    head.extend(extra.iter().map(|k| k.to_uppercase()));
    let mut out = csv_row(&head);
    for r in records {
        for (side, p) in players(r, None) {
            let other = if side == "left" { "right" } else { "left" };
            let st = &p["stats"];
            let int = |v: &Value| f(v).unwrap_or(0.0) as i64;
            let mut row = vec![when(saved_at(r)), txt(&r["date"]), txt(&r["event"]), txt(&r["stage"]), txt(&r["game_name"]),
                               series_id(r), txt(&r["map"]), txt(&r[side]["name"]), txt(&r[other]["name"]), side.to_string(),
                               format!("{}-{}", txt(&r[side]["score"]), txt(&r[other]["score"])),
                               format!("{}-{}", txt(&r["stats"][side]["score"]), txt(&r["stats"][other]["score"])),
                               txt(&p["name"]), txt(&p["character"]), txt(&st[0]), txt(&st[1]), txt(&st[2]), kd(int(&st[0]), int(&st[1]))];
            row.extend(extra.iter().map(|k| txt(&p["values"][k])));
            out += &csv_row(&row);
        }
    }
    out
}

// --- the folder -----------------------------------------------------------------------

/// The saves on this PC, kept in memory too.
pub struct MatchStore {
    pub folder: PathBuf,
    pub rev: u64,
    records: Vec<Value>,
}

fn safe_id(id: &str) -> String {
    id.chars().filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_').collect()
}

impl MatchStore {
    pub fn open(folder: impl AsRef<Path>) -> Self {
        let mut st = MatchStore { folder: folder.as_ref().to_path_buf(), rev: 0, records: Vec::new() };
        st.load();
        st
    }

    fn load(&mut self) {
        let mut names: Vec<PathBuf> = fs::read_dir(&self.folder).map(|d| d.filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "json")).collect()).unwrap_or_default();
        names.sort();
        let skip = names.len().saturating_sub(MAX_KEEP);
        let mut out: Vec<Value> = names.into_iter().skip(skip).filter_map(|p| fs::read_to_string(p).ok())
            .filter_map(|t| serde_json::from_str::<Value>(&t).ok())
            .filter(|r| !s(r, "id").is_empty() && r["left"].is_object() && r["right"].is_object())
            .collect();
        out.sort_by(|a, b| saved_at(a).partial_cmp(&saved_at(b)).unwrap_or(std::cmp::Ordering::Equal));
        self.records = out;
    }

    pub fn all(&self) -> &[Value] { &self.records }

    /// Saves a new record (written to a temp file then moved, so a crash never leaves half a file).
    pub fn save(&mut self, rec: Value) -> io::Result<Value> {
        let rec = place(rec, &self.records);
        fs::create_dir_all(&self.folder)?;
        let path = self.folder.join(format!("{}.json", safe_id(s(&rec, "id"))));
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&rec)?)?;
        fs::rename(&tmp, &path)?;
        self.records.push(rec.clone());
        self.rev += 1;
        Ok(rec)
    }

    /// Moved to .deleted/, never thrown away.
    pub fn delete(&mut self, id: &str) -> io::Result<()> {
        let name = format!("{}.json", safe_id(id));
        let src = self.folder.join(&name);
        if !src.is_file() { return Err(io::Error::new(io::ErrorKind::NotFound, "No such saved match")); }
        let bin = self.folder.join(".deleted");
        fs::create_dir_all(&bin)?;
        fs::rename(&src, bin.join(&name))?;
        self.records.retain(|r| s(r, "id") != id);
        self.rev += 1;
        Ok(())
    }

    /// Puts back every deleted save; returns how many.
    pub fn restore_all(&mut self) -> io::Result<usize> {
        let bin = self.folder.join(".deleted");
        let mut n = 0;
        if bin.is_dir() {
            for e in fs::read_dir(&bin)?.flatten() {
                let to = self.folder.join(e.file_name());
                if e.path().extension().is_some_and(|x| x == "json") && !to.exists() {
                    fs::rename(e.path(), to)?;
                    n += 1;
                }
            }
        }
        self.load();
        self.rev += 1;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str, at: f64, stage: &str, ls: i64, rs: i64, lp: &[(&str, [i64; 3], i64)], rp: &[(&str, [i64; 3], i64)]) -> Value {
        let side = |ps: &[(&str, [i64; 3], i64)], score: i64| json!({"score": score, "players": ps.iter().map(|(n, s, acs)|
            json!({"name": n, "character": "Jett", "stats": s, "values": {"acs": acs, "fk": 1, "adr": null}})).collect::<Vec<_>>()});
        json!({"version": 1, "id": id, "saved_at": at, "date": "2026-12-10", "event": "NACE", "stage": stage, "game": "valorant",
               "game_name": "VALORANT", "left": {"name": "St. Clair Saints", "score": ls}, "right": {"name": "Fuel", "score": rs},
               "stats": {"game": "valorant", "left": side(lp, 13), "right": side(rp, 7)}, "hud": {}})
    }

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("scc-ms-{}-{}", std::process::id(), std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn series_results_and_store() {
        let dir = tmp();
        let mut st = MatchStore::open(&dir);
        st.save(rec("a", 1.0, "Week 1", 1, 0, &[("jazii", [20, 10, 5], 250)], &[("kale", [15, 14, 2], 230)])).unwrap();
        let b = st.save(rec("b", 2.0, "Week 1", 2, 0, &[("jazii", [30, 10, 5], 300)], &[("kale", [9, 14, 2], 150)])).unwrap();
        assert_eq!(b["series_id"], "a");
        assert_eq!(b["map"], 2);
        let again = MatchStore::open(&dir);
        assert_eq!(again.all().len(), 2);
        let rs = results_list(again.all());
        assert_eq!(rs.len(), 1);
        assert_eq!((rs[0]["score1"].as_str(), rs[0]["score2"].as_str()), (Some("2"), Some("0")));
        let mut st = again;
        st.delete("a").unwrap();
        assert!(dir.join(".deleted/a.json").is_file());
        assert_eq!(st.restore_all().unwrap(), 1);
        assert_eq!(st.all().len(), 2);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn last_n_and_meetings() {
        let recs = vec![rec("a", 1.0, "Week 1", 2, 0, &[("jazii", [20, 10, 5], 250)], &[("kale", [10, 10, 0], 200)]),
                        rec("b", 2.0, "Week 2", 0, 2, &[("jazii", [10, 10, 5], 150)], &[("kale", [30, 10, 0], 300)])];
        let g1 = player_games(&recs, "valorant", &["jazii#NA1"], 1);
        assert_eq!(aggregate("valorant", &g1).0["kda"], "10/10/5");
        let all = player_games(&recs, "valorant", &["jazii"], -1);
        let (agg, n) = aggregate("valorant", &all);
        assert_eq!((agg["kda"].as_str(), agg["acs"].as_str(), n), (Some("15/10/5"), Some("200"), 2));
        assert_eq!(agg["kp"], "133%"); // (k+a over the team's kills: jazii is the only one here)
        assert_eq!(meetings(&recs, "St. Clair Saints", "Fuel", -1), (1, 1, 2));
        assert_eq!(meetings(&recs, "St. Clair Saints", "Fuel", 1), (0, 1, 1));
        assert_eq!(team_players(&recs, "valorant", "fuel", 5), vec!["kale".to_string()]);
        assert_eq!(count_label(10), "LAST 10 MATCHES");
        assert_eq!(clean_count(&json!("-3")), -1);
        let csv = players_csv(&recs, |t| t.to_string());
        assert!(csv.starts_with("Saved,Date,"));
        assert!(csv.contains(",jazii,Jett,20,10,5,2.00,250,1,"));
        assert!(matches_csv(&recs, |t| t.to_string()).contains("St. Clair Saints,2,0,Fuel"));
    }
}
