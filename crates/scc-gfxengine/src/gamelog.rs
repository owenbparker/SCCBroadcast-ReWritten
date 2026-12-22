//! Games saved by themselves: each game HUD says when a game ends
//! ("game_end" in what it sends), and its stats are kept as a save in
//! match-stats/ (see matchstats.rs) with nobody pressing anything. Also the
//! End of stream export: the show's games into a folder of CSV files.
//!
//! What a HUD sends, for as long as the game is the last one it had:
//!   {"key": the same for one game every time, "at": when it ended,
//!    "map": its map, "mode": its mode, "score": {"left", "right"},
//!    "winner": "left" | "right" | "", "teams": {"left", "right"} (names),
//!    "fields": that game's own stats, named as the HUD's fields always are}
//! The same key again with other numbers (a scoreboard read better, damage
//! that came in late) updates the save instead of adding one.

use crate::averages;
use crate::engine::Engine;
use crate::error::{key as key_err, val, R};
use crate::matchstats::{self, ign_key};
use crate::py::{self, g, list};
use crate::{stats, teams, tournaments};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

const SIDES: [&str; 2] = ["left", "right"];
/// A game that ended longer ago than this isn't saved when a HUD connects.
const TOO_OLD: f64 = 12.0 * 3600.0;
/// The series score goes up within this long of the game that did it.
const SCORE_WAIT: f64 = 20.0 * 60.0;
/// The first End of stream (nothing to count from) looks back this far.
const FIRST_SHOW: f64 = 18.0 * 3600.0;
/// ...and this long before it, when it comes first.
const SCORE_JUST: f64 = 120.0;
const KEEP_KEYS: usize = 500;
/// The games whose result is all there is, or can come without a scoreboard:
/// a series score clicked up is a game won.
const BY_SCORE: [&str; 4] = ["smash", "eafc", "cod", "overwatch"];

/// What's remembered between runs, beside the saves: the games not to save
/// (deleted, or played with Record stats off) and the last End of stream.
pub struct State {
    path: PathBuf,
    data: Mutex<Value>,
}

impl State {
    pub fn open(path: PathBuf) -> State {
        let log = crate::log();
        let d = scc_core::safefile::read_json_with(
            &path,
            None,
            &scc_core::safefile::ReadOpts { what: Some("Match stats' settings (match-stats-state.json)"), log: Some(&log), ..Default::default() },
        );
        State { path, data: Mutex::new(d.filter(Value::is_object).unwrap_or_else(|| json!({}))) }
    }

    fn get(&self, k: &str) -> Value {
        g(&self.data.lock(), k).clone()
    }

    fn set(&self, changes: &[(&str, Value)]) {
        let mut d = self.data.lock();
        for (k, v) in changes {
            d[*k] = v.clone();
        }
        if let Err(e) = scc_core::safefile::write_json(&self.path, &d, true, Some(1)) {
            crate::log().warn(format!("Couldn't write {}: {}", self.path.display(), e));
        }
    }

    fn skips(&self, key: &str) -> bool {
        list(g(&self.data.lock(), "skipped")).iter().any(|k| k == key)
    }

    fn skip(&self, key: &str) {
        if key.is_empty() || self.skips(key) {
            return;
        }
        let mut all = list(&self.get("skipped")).to_vec();
        all.push(json!(key));
        let from = all.len().saturating_sub(KEEP_KEYS);
        self.set(&[("skipped", json!(all[from..]))]);
    }

    fn unskip(&self, keys: &[String]) {
        let all = list(&self.get("skipped")).to_vec();
        let left: Vec<&Value> = all.iter().filter(|k| !keys.iter().any(|x| *k == x)).collect();
        if left.len() != all.len() {
            self.set(&[("skipped", json!(left))]);
        }
    }
}

fn low(v: &Value) -> String {
    py::squash_ws(&py::or_str(v)).to_lowercase()
}

fn flip_side(v: &Value) -> Value {
    match v.as_str() {
        Some("left") => json!("right"),
        Some("right") => json!("left"),
        _ => v.clone(),
    }
}

/// Swaps a value's "left" and "right".
fn flip(v: &mut Value) {
    if let Some(o) = v.as_object_mut() {
        let (l, r) = (o.get("left").cloned().unwrap_or(Value::Null), o.get("right").cloned().unwrap_or(Value::Null));
        o.insert("left".into(), r);
        o.insert("right".into(), l);
    }
}

/// How sure the HUD's left is `teams`' right: by the team names it sent.
/// None: they don't say.
fn names_flipped(sent: &Value, left: &Value, right: &Value) -> Option<bool> {
    let (l, r) = (low(left), low(right));
    let (sl, sr) = (low(g(sent, "left")), low(g(sent, "right")));
    if l == r {
        return None;
    }
    let straight = (!l.is_empty() && sl == l) as i32 + (!r.is_empty() && sr == r) as i32;
    let crossed = (!r.is_empty() && sl == r) as i32 + (!l.is_empty() && sr == l) as i32;
    match straight.cmp(&crossed) {
        std::cmp::Ordering::Equal => None,
        o => Some(o == std::cmp::Ordering::Less),
    }
}

/// The same, by the players a save already has on each side.
fn players_flipped(old: &Value, new: &Value) -> Option<bool> {
    let both = |a: &str, b: &str| {
        let x = averages::lineup(old, a);
        averages::lineup(new, b).iter().filter(|n| x.contains(n)).count()
    };
    let straight = both("left", "left") + both("right", "right");
    let crossed = both("left", "right") + both("right", "left");
    match straight.cmp(&crossed) {
        std::cmp::Ordering::Equal => None,
        o => Some(o == std::cmp::Ordering::Less),
    }
}

/// Kills, deaths and assists (or the game's three) of everyone, added up.
fn amount(st: &Value) -> i64 {
    SIDES.iter().flat_map(|s| list(g(g(st, s), "players"))).filter(|p| py::truthy(g(p, "name"))).flat_map(|p| list(g(p, "stats"))).map(py::int_loose).sum()
}

/// Nearly all the same players with the same numbers: one scoreboard, read twice.
fn same_scoreboard(a: &Value, b: &Value) -> bool {
    let rows = |st: &Value| -> Vec<(String, Value)> {
        SIDES.iter().flat_map(|s| list(g(g(st, s), "players"))).filter(|p| py::truthy(g(p, "name"))).map(|p| (ign_key(g(p, "name")), g(p, "stats").clone())).collect()
    };
    let (x, y) = (rows(a), rows(b));
    let (mut same, mut all) = (0, 0);
    for (n, st) in &x {
        for (i, v) in list(st).iter().enumerate() {
            all += 1;
            same += y.iter().any(|(m, w)| m == n && w.get(i) == Some(v)) as i32;
        }
    }
    all >= 6 && x.len() == y.len() && same * 5 >= all * 4
}

/// The names and numbers of a game's stats, whichever side each team is on.
fn numbers(st: &Value) -> Vec<Value> {
    let side = |s: &str| {
        let mut ps: Vec<(String, Value)> =
            list(g(g(st, s), "players")).iter().filter(|p| py::truthy(g(p, "name"))).map(|p| (ign_key(g(p, "name")), g(p, "stats").clone())).collect();
        ps.sort_by(|a, b| a.0.cmp(&b.0));
        json!(ps)
    };
    let mut both = vec![side("left"), side("right")];
    both.sort_by_key(Value::to_string);
    both
}

/// Players on the scoreboard, and any number of theirs read (Overwatch's
/// names stay up when the numbers are cleared for the next map).
fn has_numbers(st: &Value) -> bool {
    let game = py::or_str(g(st, "game"));
    let keys = stats::base(&game).unwrap_or(["kills", "deaths", "assists"]);
    SIDES.iter().flat_map(|s| list(g(g(st, s), "players"))).any(|p| py::truthy(g(p, "name")) && keys.iter().any(|k| !stats::is_missing(p, k)))
}

fn has_players(st: &Value) -> bool {
    SIDES.iter().any(|s| list(g(g(st, s), "players")).iter().any(|p| py::truthy(g(p, "name"))))
}

/// A game HUD's "game_end", oriented and read.
struct Ended {
    key: String,
    at: f64,
    stats: Value,
    rest: Map<String, Value>,
    flipped: bool,
}

impl Ended {
    fn turn(&mut self) {
        flip(&mut self.stats);
        if let Some(s) = self.rest.get_mut("map_score") {
            flip(s);
        }
        if let Some(w) = self.rest.get_mut("winner") {
            *w = flip_side(w);
        }
        self.flipped = !self.flipped;
    }
}

fn read_end(game: &str, end: &Value) -> Option<Ended> {
    let id = py::or_str(g(end, "key"));
    if id.is_empty() {
        return None;
    }
    let mut st = stats::read_marked(game, g(end, "fields")).filter(has_numbers).unwrap_or(Value::Null);
    let score = |s: &str| py::pyint(g(g(end, "score"), s));
    let mut rest = Map::new();
    let mut winner = g(end, "winner").as_str().filter(|w| SIDES.contains(w)).unwrap_or("");
    if let (Some(l), Some(r)) = (score("left"), score("right")) {
        rest.insert("map_score".into(), json!({"left": l, "right": r}));
        if st.is_object() {
            st["left"]["score"] = json!(l);
            st["right"]["score"] = json!(r);
        }
        if winner.is_empty() && l != r {
            winner = if l > r { "left" } else { "right" };
        }
    }
    rest.insert("winner".into(), json!(winner));
    for (k, from) in [("map_name", "map"), ("mode", "mode")] {
        rest.insert(k.into(), json!(py::cut(&py::or_str(g(end, from)), 60)));
    }
    let now = scc_core::util::now();
    let at = py::pyfloat(g(end, "at")).filter(|a| *a > 0.0 && *a <= now + 60.0).unwrap_or(now);
    Some(Ended { key: py::cut(&format!("{}:{}", game, id), 200), at, stats: st, rest, flipped: false })
}

impl Engine {
    fn record_on(&self) -> bool {
        py::not_false(&self.clean_global(), "record_stats")
    }

    fn game_playing(&self, gl: &Value) -> String {
        averages::game_now(gl, &self.live_game(), "")
    }

    fn saves_changed(&self) {
        self.feeds_rev.fetch_add(1, Ordering::SeqCst);
        self.changed();
    }

    /// A HUD's game ended (or its numbers for it changed): into the saves.
    pub fn game_ended(&self, source: &str, game: &str, end: &Value) {
        let Some(mut e) = read_end(game, end) else { return };
        let _one = self.gamelog_lock.lock();
        let saved = self.matches.all();
        if let Some(rec) = saved.iter().rev().find(|r| g(r, "game_key") == e.key.as_str()) {
            return self.update_game(rec, e, end);
        }
        if self.gamelog.skips(&e.key) || scc_core::util::now() - e.at > TOO_OLD {
            return;
        }
        if !self.record_on() {
            self.gamelog.skip(&e.key);
            return;
        }
        let gl = self.clean_global();
        if names_flipped(g(end, "teams"), &gl["left"]["name"], &gl["right"]["name"]) == Some(true) {
            e.turn();
        }
        // (the last game's numbers still up when this one ended: not this one's)
        let last = saved.iter().rev().find(|r| g(r, "game") == game && py::truthy(g(r, "auto")) && has_players(g(r, "stats")));
        if game == "cod" && last.is_some_and(|r| e.at - py::f64_of(g(r, "ended_at")) < 1800.0 && same_scoreboard(g(r, "stats"), &e.stats)) {
            // (Call of Duty's games are known by their scoreboard: the same
            // one back on screen, or dropped in as a screenshot too)
            return;
        }
        if last.is_some_and(|r| has_players(&e.stats) && numbers(g(r, "stats")) == numbers(&e.stats)) {
            crate::log().warn(format!("{}: the game that ended still has the last game's stats: saved without them", source));
            e.stats = Value::Null;
        }
        // (a game the series score saved first, waiting for its stats)
        let waiting = saved
            .iter()
            .rev()
            .find(|r| g(r, "game") == game)
            .filter(|r| py::truthy(g(r, "by_score")) && !py::truthy(g(r, "game_key")) && !py::truthy(g(r, "edited")))
            .filter(|r| (py::f64_of(g(r, "saved_at")) - e.at).abs() < SCORE_WAIT && low(&r["left"]["name"]) == low(&gl["left"]["name"]) && low(&r["right"]["name"]) == low(&gl["right"]["name"]));
        let mut rec = match waiting {
            Some(r) => r.clone(),
            None => self.new_record(&gl, source, game, g(end, "fields"), &saved),
        };
        rec["game_key"] = json!(e.key);
        rec["ended_at"] = json!(e.at);
        fill(&mut rec, e);
        if waiting.is_none() {
            // (the score that went up with this game is this one's)
            let (at, side) = std::mem::replace(&mut *self.score_up.lock(), (0.0, ""));
            let winner = py::or_str(g(&rec, "winner"));
            if scc_core::util::now() - at < SCORE_JUST && (winner.is_empty() || winner == side) {
                rec["winner"] = json!(side);
                rec["scored"] = json!(side);
            }
        }
        self.keep(rec, "Saved the game");
    }

    fn new_record(&self, gl: &Value, source: &str, game: &str, fields: &Value, saved: &[Value]) -> Value {
        let mut rows = vec![json!(["Field", "Value"])];
        for (k, v) in fields.as_object().into_iter().flatten() {
            rows.push(json!([k, v]));
        }
        let mut feeds = Map::new();
        if rows.len() > 1 {
            feeds.insert(source.into(), json!({"game": game, "rows": rows}));
        }
        let project = self.cur().ws.snapshot();
        let mut rec = matchstats::make(
            gl,
            None,
            &feeds,
            &[],
            &py::str_or_blank(g(&project, "name")),
            &tournaments::active_name(g(&project, "tournaments")),
            None,
        );
        rec["game"] = json!(game);
        if let Some(n) = stats::game_name(game) {
            rec["game_name"] = json!(n);
        }
        rec["auto"] = json!(true);
        matchstats::place(&mut rec, saved, true);
        rec
    }

    fn update_game(&self, rec: &Value, mut e: Ended, end: &Value) {
        if py::truthy(g(rec, "edited")) {
            return;
        }
        // (the teams may have changed since: the save's own are what counts)
        let names = names_flipped(g(end, "teams"), &rec["left"]["name"], &rec["right"]["name"]);
        let turned = match (players_flipped(g(rec, "stats"), &e.stats), names) {
            // (only the players changed sides, not the names: Swap sides in the
            // HUD put right which team is which, so the save is put right too)
            (Some(true), Some(false)) => false,
            (players, names) => players.or(names).unwrap_or_else(|| py::truthy(g(rec, "flipped"))),
        };
        if turned {
            e.turn();
        }
        let mut new = rec.clone();
        // (numbers that went down: the next game's, under this one's name)
        if !has_players(&e.stats) || amount(&e.stats) * 2 < amount(g(rec, "stats")) {
            e.stats = g(rec, "stats").clone();
        }
        if e.rest["winner"] == "" {
            e.rest.insert("winner".into(), g(rec, "winner").clone());
        }
        fill(&mut new, e);
        if new != *rec {
            self.keep(new, "Updated the saved game");
        }
    }

    fn keep(&self, rec: Value, what: &str) {
        let line = format!(
            "{} vs {}, {} {}{}",
            py::or_str(&rec["left"]["name"]),
            py::or_str(&rec["right"]["name"]),
            py::or_str(g(&rec, "game_name")),
            if g(&rec, "map_name") == "" || g(&rec, "map_name").is_null() { format!("game {}", py::pystr(g(&rec, "map"))) } else { py::pystr(&rec["map_name"]) },
            matchstats::map_score(&rec).map(|(a, b)| format!(" {}-{}", py::pystr(&a), py::pystr(&b))).unwrap_or_default()
        );
        match self.matches.put(rec) {
            Ok(_) => crate::log().info(format!("{}: {}", what, line)),
            Err(e) => crate::log().warn(format!("Couldn't save the game's stats ({}): {}", line, e)),
        }
        self.saves_changed();
    }

    /// The series score on Global changed: the game just saved gets its
    /// winner from it, and the games with no game data of their own (Smash,
    /// EA FC) are saved from it.
    pub fn score_changed(&self, old: &Value, new: &Value) {
        let name = |gl: &Value, s: &str| low(&gl[s]["name"]);
        if SIDES.iter().any(|s| name(old, s) != name(new, s)) || !self.record_on() {
            return;
        }
        let score = |gl: &Value, s: &str| py::int_loose(&gl[s]["score"]);
        let up: Vec<i64> = SIDES.iter().map(|s| score(new, s) - score(old, s)).collect();
        let (side, by) = match (up[0], up[1]) {
            (a, 0) if a != 0 => (0, a),
            (0, b) if b != 0 => (1, b),
            _ => return,
        };
        let _one = self.gamelog_lock.lock();
        let game = self.game_playing(new);
        let now = scc_core::util::now();
        let saved = self.matches.all();
        let same = |r: &Value| low(&r["left"]["name"]) == name(new, "left") && low(&r["right"]["name"]) == name(new, "right");
        let last = saved.iter().rev().find(|r| py::truthy(g(r, "auto")) && same(r)).filter(|r| now - py::f64_of(g(r, "saved_at")) < SCORE_WAIT);
        let with_score = |r: &Value| {
            let mut r = r.clone();
            for s in SIDES {
                r[s]["score"] = new[s]["score"].clone();
            }
            r
        };
        if by == -1 {
            // Clicked back down: the game it saved goes, unless the series
            // was over (then it's the score put back for the next one).
            let need = py::pyint(&old["best_of"]).unwrap_or(3).max(1) / 2 + 1;
            let Some(r) = last.filter(|r| g(r, "scored") == SIDES[side] && SIDES.iter().all(|s| score(old, s) < need)) else { return };
            if py::truthy(g(r, "by_score")) && !py::truthy(g(r, "game_key")) {
                if let Err(e) = self.matches.delete(&py::or_str(&r["id"])) {
                    crate::log().warn(format!("Couldn't take back a saved result: {}", e));
                }
                self.saves_changed();
            } else {
                let mut r = with_score(r);
                r["scored"] = json!("");
                self.keep(r, "Series score taken back");
            }
            return;
        }
        if by < 0 {
            return;
        }
        let open = last.filter(|r| !py::truthy(g(r, "scored")) && [SIDES[side], ""].contains(&g(r, "winner").as_str().unwrap_or("")));
        if let Some(r) = open {
            let mut r = with_score(r);
            if by == 1 {
                r["winner"] = json!(SIDES[side]);
                r["scored"] = json!(SIDES[side]);
            }
            self.keep(r, "Series score");
        } else if BY_SCORE.contains(&game.as_str()) && by == 1 {
            let mut r = self.new_record(old, "", &game, &Value::Null, &saved);
            r = with_score(&r);
            r["winner"] = json!(SIDES[side]);
            r["scored"] = json!(SIDES[side]);
            r["by_score"] = json!(true);
            r["ended_at"] = json!(now);
            self.keep(r, "Saved the result");
        } else if by == 1 {
            *self.score_up.lock() = (now, SIDES[side]);
        }
    }

    /// The save by hand of a game already saved by itself (None: it's new).
    pub fn already_saved(&self, gl: &Value, st: Option<&Value>) -> Option<Value> {
        let st = st.filter(|s| has_players(s))?;
        let now = scc_core::util::now();
        let pair = |a: &Value| {
            let mut x = [low(&a["left"]["name"]), low(&a["right"]["name"])];
            x.sort();
            x
        };
        let mine = numbers(st);
        self.matches
            .all()
            .iter()
            .rev()
            .take_while(|r| now - py::f64_of(g(r, "saved_at")) < TOO_OLD)
            .find(|r| py::truthy(g(r, "auto")) && pair(r) == pair(gl) && numbers(g(r, "stats")) == mine)
            .cloned()
    }

    /// The person's changes to a save: left out of averages, who won, the
    /// map's name, its stats on the wrong teams.
    pub fn edit_match(&self, id: &str, body: &Value) -> R<Value> {
        let _one = self.gamelog_lock.lock();
        let mut rec = self.matches.get(id).ok_or_else(|| key_err("No such saved match"))?;
        if let Some(x) = g(body, "excluded").as_bool() {
            rec["excluded"] = json!(x);
        }
        if let Some(w) = g(body, "winner").as_str() {
            if !["left", "right", ""].contains(&w) {
                return Err(val("winner must be left, right or empty"));
            }
            rec["winner"] = json!(w);
            rec["edited"] = json!(true);
        }
        if let Some(m) = g(body, "map_name").as_str() {
            rec["map_name"] = json!(py::cut(m.trim(), 60));
            rec["edited"] = json!(true);
        }
        if py::truthy(g(body, "swap")) {
            for k in ["stats", "map_score"] {
                if rec[k].is_object() {
                    flip(&mut rec[k]);
                }
            }
            rec["winner"] = flip_side(g(&rec, "winner"));
            rec["edited"] = json!(true);
        }
        let rec = self.matches.put(rec)?;
        self.saves_changed();
        Ok(matchstats::summary(&rec))
    }

    /// A deleted save's game isn't saved again when its HUD sends it once more.
    pub fn forget_game(&self, id: &str) {
        if let Some(r) = self.matches.get(id) {
            self.gamelog.skip(&py::or_str(g(&r, "game_key")));
        }
    }

    pub fn games_restored(&self) {
        let keys: Vec<String> = self.matches.all().iter().map(|r| py::or_str(g(r, "game_key"))).filter(|k| !k.is_empty()).collect();
        self.gamelog.unskip(&keys);
    }

    // --- End of stream --------------------------------------------------------------

    /// What looks wrong with a saved game, in words.
    fn problems(&self, r: &Value) -> Vec<String> {
        let mut out = vec![];
        let game = py::or_str(g(r, "game"));
        if SIDES.iter().any(|s| low(&r[*s]["name"]).is_empty()) {
            out.push("A team has no name".to_string());
        }
        if !SIDES.contains(&g(r, "winner").as_str().unwrap_or("")) && py::truthy(g(r, "auto")) {
            out.push("No winner".into());
        }
        if matches!(game.as_str(), "smash" | "eafc") {
            return out; // (results are all they have)
        }
        let st = g(r, "stats");
        if !has_players(st) {
            out.push("No player stats".into());
            return out;
        }
        let (mut unread, mut strangers) = (0, vec![]);
        for s in SIDES {
            let team = self.teams.find(&py::or_str(&r[s]["name"]), &py::or_str(g(r, "game_name")));
            let roster = team.as_ref().is_some_and(|t| list(g(t, "players")).iter().any(|p| py::truthy(g(p, "ign")) || py::truthy(g(p, "name"))));
            for p in list(g(g(st, s), "players")).iter().filter(|p| py::truthy(g(p, "name"))) {
                unread += list(g(p, "missing")).len();
                let n = py::str_or_blank(g(p, "name"));
                if roster && teams::player_named(team.as_ref().unwrap(), &n).is_none() {
                    strangers.push(n);
                }
            }
        }
        if unread > 0 {
            out.push(format!("{} number{} not read", unread, if unread == 1 { "" } else { "s" }));
        }
        if !strangers.is_empty() {
            out.push(format!("Not on the team's roster: {}", strangers.join(", ")));
        }
        out
    }

    fn show_records(&self) -> Vec<Value> {
        let last = py::f64_of(&self.gamelog.get("last_end"));
        let from = if last > 0.0 { last } else { scc_core::util::now() - FIRST_SHOW };
        self.matches.all().iter().filter(|r| py::f64_of(g(r, "saved_at")) > from).cloned().collect()
    }

    /// The games since the last End of stream, and what's wrong with any.
    pub fn show_games(&self) -> Value {
        let games: Vec<Value> = self
            .show_records()
            .iter()
            .map(|r| {
                let mut s = matchstats::summary(r);
                s["problems"] = json!(self.problems(r));
                s
            })
            .collect();
        json!({"games": games, "last_end": self.gamelog.get("last_end"), "last": self.gamelog.get("last_show")})
    }

    /// End of stream: the show's games into a folder of their own. `again`:
    /// the last show's once more (put right since). Nothing's deleted.
    pub fn end_stream(&self, again: bool) -> R<Value> {
        let _one = self.gamelog_lock.lock();
        let recs: Vec<Value> = if again {
            let ids = self.gamelog.get("last_show");
            let ids = list(g(&ids, "ids")).to_vec();
            self.matches.all().iter().filter(|r| ids.contains(&r["id"])).cloned().collect()
        } else {
            self.show_records()
        };
        if recs.is_empty() {
            return Err(val("There are no saved games since the last End of stream"));
        }
        let now = scc_core::util::now();
        let last = recs.last().unwrap();
        let event = [g(last, "event"), g(last, "tournament")].into_iter().map(py::or_str).find(|x| !x.is_empty()).unwrap_or_default();
        let folder = self.export_folder().join(folder_name(&py::or_str(g(&recs[0], "date")), &event));
        let folder = free_folder(folder);
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("matches.csv"), format!("\u{feff}{}", matchstats::matches_csv(&recs)))?;
        std::fs::write(folder.join("players.csv"), format!("\u{feff}{}", matchstats::players_csv(&recs)))?;
        std::fs::write(folder.join("matches.json"), scc_core::pyjson::dumps_indent_utf8(&Value::Array(recs.clone()), 1))?;
        let ids: Vec<&Value> = recs.iter().map(|r| &r["id"]).collect();
        let show = json!({"ids": ids, "at": now, "folder": folder.to_string_lossy(), "count": recs.len()});
        if again {
            self.gamelog.set(&[("last_show", show.clone())]);
        } else {
            self.gamelog.set(&[("last_show", show.clone()), ("last_end", json!(now))]);
        }
        crate::log().info(format!("End of stream: {} game(s) exported to {}", recs.len(), folder.display()));
        self.changed();
        Ok(show)
    }

    /// Documents\SCC match stats in the installed app, else beside the saves.
    fn export_folder(&self) -> PathBuf {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
        if let Some(docs) = home.map(|h| h.join("Documents")) {
            if std::env::var_os("SCCBE_DATA").is_some_and(|v| !v.is_empty()) && docs.is_dir() {
                return docs.join("SCC match stats");
            }
        }
        self.data_dir.join("match-stats-exports")
    }

    pub fn last_show_folder(&self) -> Option<PathBuf> {
        let p = PathBuf::from(py::or_str(g(&self.gamelog.get("last_show"), "folder")));
        p.is_dir().then_some(p)
    }
}

/// The game's numbers into its save.
fn fill(rec: &mut Value, e: Ended) {
    if has_players(&e.stats) || !has_players(g(rec, "stats")) {
        rec["stats"] = e.stats;
    }
    for (k, v) in e.rest {
        if v != "" || rec.get(&k).is_none() {
            rec[k] = v;
        }
    }
    rec["flipped"] = json!(e.flipped);
}

fn folder_name(date: &str, event: &str) -> String {
    let clean: String = event.chars().map(|c| if c.is_alphanumeric() || " -_().&".contains(c) { c } else { ' ' }).collect();
    // (Windows folders can't end in a dot or a space)
    py::cut(&py::squash_ws(&format!("{} {}", date, clean)), 80).trim_matches([' ', '.']).to_string()
}

fn free_folder(p: PathBuf) -> PathBuf {
    if !p.exists() {
        return p;
    }
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let dir = p.parent().unwrap_or(Path::new("")).to_path_buf();
    (2..).map(|n| dir.join(format!("{} ({})", name, n))).find(|x| !x.exists()).unwrap()
}
