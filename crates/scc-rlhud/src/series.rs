//! Port of apps/rlhud/rlhud/series.py: the series, as the game tells it
//! (owen, 2026-12-03):
//!
//! - Sides: Rocket League's team 0 is always Blue and team 1 Orange, and the
//!   HUD draws Blue on the left. Which of the two teams on Players & Teams is
//!   on Blue is read from the game: the in-game team names (a private match's
//!   custom names), and the players in each team (the GFX Engine's Global
//!   rosters, and the players seen with each team in its earlier games). When
//!   the game has them the other way round, the HUD swaps its sides (once a
//!   game; Swap sides by hand still works and stands).
//! - Wins: when a game ends, the colour that won (MatchEnded's WinnerTeamNum)
//!   is that side's team: it gets a game in the series, once a game (the
//!   game's MatchGuid is remembered, so a restart on the end screen doesn't
//!   count it again). The + / - buttons still correct it by hand.

use crate::config::Config;
use crate::game::GameState;
use crate::py;
use parking_lot::Mutex;
use regex::Regex;
use scc_core::pyjson::{py_str, truthy};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

/// In-game team names that say nothing about who's playing.
pub const GENERIC: [&str; 9] = ["", "blue", "orange", "team1", "team2", "teamblue", "teamorange", "blueteam", "orangeteam"];
/// a team name match counts as this many players
pub const NAME_WEIGHT: usize = 3;
/// teams remembered (their players), most recent first
pub const KEEP_LINEUPS: usize = 64;

/// `norm(text)`.
pub fn norm(text: &Value) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let t = if truthy(text) { py_str(text) } else { String::new() };
    RE.get_or_init(|| Regex::new(r"[^a-z0-9]+").unwrap()).replace_all(&t.to_lowercase(), "").into_owned()
}

/// `team_key(team)`: a team on Players & Teams, to remember its players by.
pub fn team_key(team: &Value) -> String {
    let n = norm(team.get("name").unwrap_or(&Value::Null));
    if !n.is_empty() {
        n
    } else {
        norm(team.get("tricode").unwrap_or(&Value::Null))
    }
}

/// `wins_needed(cfg)`.
pub fn wins_needed(cfg: &Value) -> i64 {
    let b = cfg.get("best_of").filter(|b| truthy(b)).and_then(py::int).unwrap_or(7);
    b.div_euclid(2) + 1
}

pub type SwapFn = Box<dyn Fn() + Send + Sync>;
pub type GlobalFn = Box<dyn Fn() -> Option<Value> + Send + Sync>;
pub type ChangedFn = Box<dyn Fn() + Send + Sync>;

struct Memo {
    /// the game whose sides are settled
    sides_for: Option<String>,
    /// this match was given a win (for a game with no MatchGuid)
    won_here: bool,
}

pub struct SeriesWatch {
    config: Arc<Config>,
    /// swap_sides() of the app
    swap: SwapFn,
    log: Box<dyn Fn(&str) + Send + Sync>,
    /// the engine's Global {"left": {"players": [...]}, ...} or None
    global_teams: GlobalFn,
    changed: ChangedFn,
    memo: Mutex<Memo>,
}

fn sub<'a>(cfg: &'a Value, side: &str, key: &str) -> &'a Value {
    cfg.get(side).and_then(|t| t.get(key)).unwrap_or(&Value::Null)
}

impl SeriesWatch {
    pub fn new(config: Arc<Config>, swap: SwapFn, log: Box<dyn Fn(&str) + Send + Sync>, global_teams: GlobalFn, changed: ChangedFn) -> SeriesWatch {
        SeriesWatch { config, swap, log, global_teams, changed, memo: Mutex::new(Memo { sides_for: None, won_here: false }) }
    }

    fn on(&self, key: &str) -> bool {
        self.config.with(|c| match c.get("auto_series") {
            Some(a) if truthy(a) => a.get(key).map(truthy).unwrap_or(true),
            _ => true,
        })
    }

    /// `feed(event, data, state)`: one Stats API message, after GameState took it.
    pub fn feed(&self, event: &str, data: &Value, state: &GameState) -> Result<(), String> {
        let empty = json!({});
        let data = if data.is_object() { data } else { &empty };
        let guid = match data.get("MatchGuid") {
            Some(g) if truthy(g) => py_str(g),
            _ => state.match_guid(),
        };
        if event == "MatchCreated" || event == "MatchInitialized" {
            let mut m = self.memo.lock();
            m.sides_for = None;
            m.won_here = false;
        }
        if event == "UpdateState" && self.on("sides") {
            self.check_sides(&guid, state);
        }
        if event == "MatchEnded" && self.on("wins") {
            self.game_won(data.get("WinnerTeamNum").unwrap_or(&Value::Null), &guid, state);
        }
        Ok(())
    }

    fn check_sides(&self, guid: &str, state: &GameState) {
        let key = if guid.is_empty() { "?".to_string() } else { guid.to_string() };
        // (what _check_sides reads of state.snapshot(): no copy of the whole match)
        let (phase, players, names) = state.with(|g| {
            let players: [HashSet<String>; 2] = [0i64, 1].map(|t| {
                g.players
                    .iter()
                    .filter(|p| py::eq_int(&p["team"], t) && !truthy(p.get("left").unwrap_or(&Value::Null)))
                    .map(|p| norm(&p["name"]))
                    .collect()
            });
            let names: Vec<String> = g.teams.iter().map(|t| norm(t.get("name").unwrap_or(&Value::Null))).collect();
            (g.phase.clone(), players, names)
        });
        if self.memo.lock().sides_for.as_deref() == Some(key.as_str()) || phase == "ended" || phase == "podium" {
            return;
        }
        if players[0].is_empty() || players[1].is_empty() {
            return; // (wait until both teams are in)
        }
        let cfg = self.config.get();
        let known = self.known_players(&cfg);
        let mut keep = players[0].intersection(&known[0]).count() + players[1].intersection(&known[1]).count();
        let mut swap = players[0].intersection(&known[1]).count() + players[1].intersection(&known[0]).count();
        for (i, n) in names.iter().enumerate() {
            if GENERIC.contains(&n.as_str()) {
                continue;
            }
            let ours: Vec<HashSet<String>> = ["left", "right"]
                .iter()
                .map(|s| {
                    let mut set: HashSet<String> = [norm(sub(&cfg, s, "name")), norm(sub(&cfg, s, "tricode"))].into_iter().collect();
                    set.remove("");
                    set
                })
                .collect();
            if ours[i].contains(n) {
                keep += NAME_WEIGHT;
            } else if ours[1 - i].contains(n) {
                swap += NAME_WEIGHT;
            }
        }
        if keep == 0 && swap == 0 {
            return; // (nothing known about these players yet: look again as more comes in)
        }
        self.memo.lock().sides_for = Some(key);
        if swap > keep {
            let r = sub(&cfg, "right", "name");
            let l = sub(&cfg, "left", "name");
            (self.log)(&format!(
                "The game has {} on Blue and {} on Orange: sides swapped to match",
                if truthy(r) { py_str(r) } else { "the orange team".into() },
                if truthy(l) { py_str(l) } else { "the blue team".into() }
            ));
            (self.swap)();
        }
    }

    /// `_known_players(cfg)`: the players known for each side's team:
    /// Global's roster (when connected) and the players seen with that team
    /// in its earlier games.
    fn known_players(&self, cfg: &Value) -> [HashSet<String>; 2] {
        let mut out: [HashSet<String>; 2] = [HashSet::new(), HashSet::new()];
        let g = (self.global_teams)().filter(truthy).unwrap_or(json!({}));
        let lineups = cfg.get("lineups").filter(|l| truthy(l)).cloned().unwrap_or(json!({}));
        for (i, side) in ["left", "right"].iter().enumerate() {
            let mut team = g.get(*side).filter(|t| t.is_object()).cloned().unwrap_or(json!({}));
            let tn = norm(team.get("name").unwrap_or(&Value::Null));
            if truthy(&team) && !tn.is_empty() && tn != norm(sub(cfg, side, "name")) {
                team = json!({}); // (Global has another team there just now)
            }
            if let Some(ps) = team.get("players").filter(|p| truthy(p)).and_then(Value::as_array) {
                for p in ps.iter().filter(|p| p.is_object()) {
                    let who = match p.get("ign") {
                        Some(x) if truthy(x) => x.clone(),
                        _ => p.get("name").cloned().unwrap_or(Value::Null),
                    };
                    out[i].insert(norm(&who));
                }
            }
            let tk = team_key(cfg.get(*side).unwrap_or(&Value::Null));
            if let Some(names) = lineups.get(&tk).filter(|l| truthy(l)).and_then(|l| l.get("players")).and_then(Value::as_array) {
                for n in names {
                    out[i].insert(norm(n));
                }
            }
            out[i].remove("");
        }
        // (a player known on both sides tells nothing)
        let both: HashSet<String> = out[0].intersection(&out[1]).cloned().collect();
        for s in out.iter_mut() {
            s.retain(|n| !both.contains(n));
        }
        out
    }

    /// `game_won(winner, guid, state)`: the game's over and the team on
    /// colour `winner` (0 Blue, 1 Orange) won.
    pub fn game_won(&self, winner: &Value, guid: &str, state: &GameState) -> bool {
        let Some(winner) = py::int(winner) else { return false };
        if winner != 0 && winner != 1 {
            return false;
        }
        let cfg = self.config.get();
        let last = cfg.get("last_game_won").filter(|l| truthy(l)).cloned().unwrap_or(json!({}));
        if !guid.is_empty() && last.get("match") == Some(&json!(guid)) {
            return false; // (counted already)
        }
        if guid.is_empty() && self.memo.lock().won_here {
            return false; // (no MatchGuid: once until the next match starts)
        }
        let w = winner as usize;
        let side = ["left", "right"][w];
        let other_side = ["right", "left"][w];
        let (players, score) = state.with(|g| (g.players.clone(), [g.teams[0]["score"].clone(), g.teams[1]["score"].clone()]));
        self.remember_lineups(&cfg, &players);
        self.memo.lock().won_here = true;
        let need = wins_needed(&cfg);
        let int0 = |v: &Value| if truthy(v) { py::int(v).unwrap_or(0) } else { 0 };
        let wins = int0(sub(&cfg, side, "wins"));
        let other = int0(sub(&cfg, other_side, "wins"));
        let now = scc_core::util::now();
        let mark = json!({"match": guid, "side": side, "at": py::round0(now)});
        let colour = if winner == 0 { "Blue" } else { "Orange" };
        if wins >= need || other >= need {
            let _ = self.config.update(&json!({"last_game_won": mark}));
            (self.log)(&format!("{} won the game, but the series is already over: not counted", colour));
            return false;
        }
        let mut change = Map::new();
        change.insert("last_game_won".into(), mark);
        change.insert(side.into(), json!({"wins": wins + 1}));
        let _ = self.config.update(&Value::Object(change));
        let (lw, rw) = if side == "left" { (wins + 1, other) } else { (other, wins + 1) };
        let tri = sub(&cfg, side, "tricode");
        let who = if truthy(tri) { py_str(tri) } else { py_str(sub(&cfg, side, "name")) };
        (self.log)(&format!(
            "{} ({}) won the game {}-{}: series {} {}-{} {}",
            colour,
            who,
            py_str(&score[0]),
            py_str(&score[1]),
            py_str(sub(&cfg, "left", "tricode")),
            lw,
            rw,
            py_str(sub(&cfg, "right", "tricode"))
        ));
        (self.changed)();
        true
    }

    /// `_remember_lineups(cfg, snap)`: the players each team had this game,
    /// for telling the sides next game.
    fn remember_lineups(&self, cfg: &Value, players: &[Value]) {
        let mut lineups: Map<String, Value> = cfg.get("lineups").filter(|l| truthy(l)).and_then(Value::as_object).cloned().unwrap_or_default();
        let now = scc_core::util::now();
        for (t, side) in ["left", "right"].iter().enumerate() {
            let key = team_key(cfg.get(*side).unwrap_or(&Value::Null));
            let mut names: Vec<String> = players
                .iter()
                .filter(|p| py::eq_int(&p["team"], t as i64) && truthy(&p["name"]))
                .map(|p| py_str(&p["name"]))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            names.sort();
            if !key.is_empty() && !names.is_empty() {
                lineups.shift_remove(&key);
                lineups.insert(key, json!({"players": names, "at": py::round0(now)}));
            }
        }
        if lineups.len() > KEEP_LINEUPS {
            let cut = lineups.len() - KEEP_LINEUPS;
            lineups = lineups.into_iter().skip(cut).collect();
        }
        // ("lineups" is replaced whole: config.update merges dicts key by key)
        let _ = self.config.replace("lineups", Value::Object(lineups));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // (tests/test_rl.py SeriesFromTheGameTests)
    struct H {
        _d: tempfile::TempDir,
        cfg: Arc<Config>,
        watch: SeriesWatch,
        swaps: Arc<AtomicUsize>,
        global: Arc<Mutex<Option<Value>>>,
        state: GameState,
    }

    fn harness() -> H {
        let d = tempfile::tempdir().unwrap();
        let cfg = Arc::new(Config::open(&d.path().join("config.json")));
        cfg.update(&json!({"left": {"name": "SAINTS", "tricode": "SNT", "wins": 0},
                           "right": {"name": "FUEL", "tricode": "FUEL", "wins": 0}, "best_of": 5}))
            .unwrap();
        let swaps = Arc::new(AtomicUsize::new(0));
        let global: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
        let (s, c, g) = (swaps.clone(), cfg.clone(), global.clone());
        let watch = SeriesWatch::new(
            cfg.clone(),
            Box::new(move || {
                s.fetch_add(1, Ordering::SeqCst);
                let x = c.get();
                c.update(&json!({"left": x["right"], "right": x["left"]})).unwrap();
            }),
            Box::new(|_| {}),
            Box::new(move || g.lock().clone()),
            Box::new(|| {}),
        );
        H { _d: d, cfg, watch, swaps, global, state: GameState::new() }
    }

    impl H {
        fn send(&self, event: &str, data: Value) {
            self.state.apply(event, &data, None).unwrap();
            self.watch.feed(event, &data, &self.state).unwrap();
        }
        fn update(&self, guid: &str, blue: &[&str], orange: &[&str], names: (&str, &str)) {
            let players: Vec<Value> = blue
                .iter()
                .map(|n| json!({"Name": n, "TeamNum": 0}))
                .chain(orange.iter().map(|n| json!({"Name": n, "TeamNum": 1})))
                .collect();
            self.send("UpdateState", json!({"MatchGuid": guid, "Players": players, "Game": {
                "Teams": [{"Name": names.0, "TeamNum": 0, "Score": 0}, {"Name": names.1, "TeamNum": 1, "Score": 0}],
                "bHasWinner": false}}));
        }
        fn wins(&self) -> (i64, i64) {
            let c = self.cfg.get();
            (c["left"]["wins"].as_i64().unwrap(), c["right"]["wins"].as_i64().unwrap())
        }
    }

    #[test]
    fn win_goes_to_the_winning_colour_once() {
        let h = harness();
        h.send("MatchCreated", json!({"MatchGuid": "G1"}));
        h.update("G1", &["a"], &["b"], ("Blue", "Orange"));
        h.send("MatchEnded", json!({"MatchGuid": "G1", "WinnerTeamNum": 1}));
        h.send("MatchEnded", json!({"MatchGuid": "G1", "WinnerTeamNum": 1}));
        assert_eq!(h.wins(), (0, 1));
        // A restart of the app on the end screen: still once (the game is remembered).
        let again_cfg = Arc::new(Config::open(&h.cfg.path));
        let again = SeriesWatch::new(again_cfg, Box::new(|| {}), Box::new(|_| {}), Box::new(|| None), Box::new(|| {}));
        again.feed("MatchEnded", &json!({"MatchGuid": "G1", "WinnerTeamNum": 1}), &h.state).unwrap();
        assert_eq!(Config::open(&h.cfg.path).get()["right"]["wins"], 1);
        // A fix by hand stands; the next game counts.
        h.cfg.update(&json!({"right": {"wins": 0}, "left": {"wins": 1}})).unwrap();
        h.send("MatchCreated", json!({"MatchGuid": "G2"}));
        h.send("MatchEnded", json!({"MatchGuid": "G2", "WinnerTeamNum": 0}));
        assert_eq!(h.wins(), (2, 0));
    }

    #[test]
    fn no_win_past_the_series_or_when_off() {
        let h = harness();
        h.cfg.update(&json!({"left": {"wins": 3}})).unwrap();
        h.send("MatchEnded", json!({"MatchGuid": "G1", "WinnerTeamNum": 1}));
        assert_eq!(h.cfg.get()["right"]["wins"], 0);
        h.cfg.update(&json!({"left": {"wins": 0}, "auto_series": {"wins": false}})).unwrap();
        h.send("MatchEnded", json!({"MatchGuid": "G2", "WinnerTeamNum": 0}));
        assert_eq!(h.cfg.get()["left"]["wins"], 0);
    }

    #[test]
    fn sides_from_the_players_seen_last_game() {
        let h = harness();
        h.send("MatchCreated", json!({"MatchGuid": "G1"}));
        h.update("G1", &["saint1", "saint2"], &["fuel1", "fuel2"], ("Blue", "Orange"));
        assert_eq!(h.swaps.load(Ordering::SeqCst), 0); // (nothing known yet)
        h.send("MatchEnded", json!({"MatchGuid": "G1", "WinnerTeamNum": 0}));
        assert_eq!(h.cfg.get()["left"]["wins"], 1);
        // Game 2: the teams changed colours in the game.
        h.send("MatchCreated", json!({"MatchGuid": "G2"}));
        h.update("G2", &["Fuel1", "fuel2"], &["saint1", "saint2"], ("Blue", "Orange"));
        h.update("G2", &["Fuel1", "fuel2"], &["saint1", "saint2"], ("Blue", "Orange"));
        assert_eq!(h.swaps.load(Ordering::SeqCst), 1);
        let c = h.cfg.get();
        assert_eq!((c["left"]["name"].as_str(), c["right"]["name"].as_str()), (Some("FUEL"), Some("SAINTS")));
        h.send("MatchEnded", json!({"MatchGuid": "G2", "WinnerTeamNum": 1}));
        assert_eq!(h.wins(), (0, 2));
    }

    #[test]
    fn sides_from_team_names_and_global_rosters() {
        let h = harness();
        h.send("MatchCreated", json!({"MatchGuid": "G1"}));
        h.update("G1", &["x"], &["y"], ("FUEL", "Saints"));
        assert_eq!(h.swaps.load(Ordering::SeqCst), 1);
        *h.global.lock() = Some(json!({"left": {"name": "FUEL", "players": [{"ign": "x"}]},
                                       "right": {"name": "SAINTS", "players": [{"ign": "y"}]}}));
        h.send("MatchCreated", json!({"MatchGuid": "G2"}));
        h.update("G2", &["x"], &["y"], ("Blue", "Orange"));
        assert_eq!(h.swaps.load(Ordering::SeqCst), 1);
        h.send("MatchCreated", json!({"MatchGuid": "G3"}));
        h.update("G3", &["y"], &["x"], ("Blue", "Orange"));
        assert_eq!(h.swaps.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn default_and_old_colours() {
        let h = harness();
        let c = h.cfg.get();
        assert_eq!((c["left"]["color"].as_str(), c["right"]["color"].as_str()), (Some("#1BA9F5"), Some("#F26522")));
        assert_eq!(norm(&json!("Team Blue!")), "teamblue");
        assert_eq!(wins_needed(&json!({"best_of": 5})), 3);
    }
}
