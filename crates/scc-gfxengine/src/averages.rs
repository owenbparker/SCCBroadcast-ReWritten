//! Where a graphic's stats come from (Control: This game, or the average of
//! the last 1-10 saved maps or series, against anyone or only this
//! opponent), and the "Stats" table made of those averages.
//!
//! The table has the same fields either way, so a graphic never changes:
//! only the numbers in it do.

use crate::matchstats::{self, Unit, Window};
use crate::matchup::clean_opp;
use crate::py::{self, g, list};
use crate::stats::{self, Lookup, SIDES};
use serde_json::{json, Map, Value};

pub const MAX_COUNT: i64 = 10;

/// Global's "stats_from": Team Stats, Player Stats ("player") and Recent Results.
pub fn default() -> Value {
    clean(&Value::Null)
}

fn count(v: &Value) -> i64 {
    py::pyint(v).unwrap_or(5).clamp(1, MAX_COUNT)
}

pub fn clean(v: &Value) -> Value {
    let page = |k: &str| {
        let p = g(v, k);
        json!({"src": if g(p, "src") == "recent" { "recent" } else { "game" }, "unit": Unit::of(g(p, "unit"), Unit::Maps).key(),
               "count": count(g(p, "count")), "opp": clean_opp(g(p, "opp"))})
    };
    let r = g(v, "results");
    json!({"team": page("team"), "player": page("player"),
           "results": {"unit": Unit::of(g(r, "unit"), Unit::Series).key(), "count": count(g(r, "count")), "opp": clean_opp(g(r, "opp"))}})
}

/// The window of a cleaned page; `other`: this match's opponent.
pub fn window<'a>(page: &Value, other: &'a str) -> Window<'a> {
    Window {
        unit: Unit::of(g(page, "unit"), Unit::Maps),
        n: count(g(page, "count")),
        vs: (g(page, "opp") == "this").then_some(other),
    }
}

struct Side<'a> {
    games: Vec<(&'a Value, &'static str)>,
    /// The team's last lineup, as saved, and each one's averages.
    players: Vec<(&'a Value, Map<String, Value>, usize)>,
    team: Map<String, Value>,
    score: String,
}

fn side_of<'a>(records: &'a [Value], game: &str, team: &str, w: Window) -> Side<'a> {
    let games = matchstats::team_games(records, game, team, w);
    let lines: Vec<(&Value, &'static str, Value)> = games.iter().map(|(r, s)| (*r, *s, matchstats::team_line(r, s))).collect();
    let refs: Vec<matchstats::Game> = lines.iter().map(|(r, s, l)| (*r, *s, l)).collect();
    let (team_avg, _) = matchstats::aggregate(game, &refs);
    let mut players = vec![];
    if let Some((last, side)) = games.first() {
        for (_, p) in matchstats::players(last, Some(side)).into_iter().take(5) {
            let me = matchstats::ign_key(&p["name"]);
            let mine: Vec<matchstats::Game> = games
                .iter()
                .filter_map(|(r, s)| matchstats::players(r, Some(s)).into_iter().find(|(_, q)| matchstats::ign_key(&q["name"]) == me).map(|(_, q)| (*r, *s, q)))
                .collect();
            let (avg, n) = matchstats::aggregate(game, &mine);
            players.push((p, avg, n));
        }
    }
    let scores: Vec<f64> = games
        .iter()
        .filter_map(|(r, s)| matchstats::map_score(r).and_then(|(a, b)| py::pyfloat(if *s == "left" { &a } else { &b })))
        .collect();
    let score = if scores.is_empty() { String::new() } else { matchstats::fmt(scores.iter().sum::<f64>() / scores.len() as f64) };
    Side { games, players, team: team_avg, score }
}

/// The "Stats" table from the averages (the fields `stats::rows` gives a game).
/// `teams`: the left and right teams' names.
pub fn rows(
    records: &[Value],
    game: &str,
    page: &Value,
    teams: [&str; 2],
    names: &Map<String, Value>,
    pick: &str,
    lookup: Option<Lookup>,
    pictures: &Value,
) -> Vec<Vec<String>> {
    let (cols, lrows) = stats::layout(game);
    let sides = [
        side_of(records, game, teams[0], window(page, teams[1])),
        side_of(records, game, teams[1], window(page, teams[0])),
    ];
    let w = window(page, "");
    let found = sides
        .iter()
        .map(|s| matchstats::units_in(&s.games.iter().map(|x| x.0).collect::<Vec<_>>(), w.unit))
        .max()
        .unwrap_or(0);
    let label = matchstats::found_label(w.n, found, w.unit, game);
    // The player in the spotlight: the one picked, else the best on average.
    let rank_keys: Vec<String> = lrows.iter().rev().map(|k| k.to_string()).collect();
    let picked = SIDES.iter().enumerate().find_map(|(i, s)| (1..=sides[i].players.len()).find(|n| pick == format!("{} {}", s, n)).map(|n| (i, n - 1)));
    let mut best = picked;
    if best.is_none() {
        let mut top: Option<(f64, f64)> = None;
        for (i, s) in sides.iter().enumerate() {
            for (n, (_, avg, _)) in s.players.iter().enumerate() {
                let rk = matchstats::rank_key(avg, &rank_keys);
                if top.map_or(true, |t| rk > t) {
                    top = Some(rk);
                    best = Some((i, n));
                }
            }
        }
    }
    // The same rows as for a game, its numbers replaced by the averages.
    let mut st = json!({"game": game, "source": "", "at": 0});
    for (i, s) in SIDES.iter().enumerate() {
        let mut players: Vec<Value> = sides[i]
            .players
            .iter()
            .map(|(p, _, _)| {
                let mut p = (*p).clone();
                p["stats"] = json!([0, 0, 0]);
                p
            })
            .collect();
        while players.len() < 5 {
            players.push(json!({"name": "", "character": "", "icon": "", "stats": [0, 0, 0], "values": {}}));
        }
        st[*s] = json!({"score": sides[i].score, "players": players});
    }
    let chosen = best.map(|(i, n)| format!("{} {}", SIDES[i], n + 1)).unwrap_or_default();
    let mut out = stats::rows(Some(&st), false, names, &chosen, lookup, pictures);
    let mut new: Map<String, Value> = Map::new();
    let mut set = |k: String, v: String| {
        new.insert(k, json!(v));
    };
    let val = |avg: &Map<String, Value>, k: &str| avg.get(k).map(py::pystr).unwrap_or_else(|| "–".into());
    let three = |set: &mut dyn FnMut(String, String), k: &str, avg: &Map<String, Value>| {
        for c in ["kills", "deaths", "assists"] {
            set(format!("{} {}", k, c), val(avg, c));
        }
        set(format!("{} K/D/A", k), val(avg, "kda"));
        set(format!("{} K/D", k), val(avg, "kd"));
    };
    set("Status".into(), label.clone());
    set("From".into(), label);
    set("Updated".into(), String::new());
    for (i, s) in SIDES.iter().enumerate() {
        let t = py::title(s);
        let none = sides[i].games.is_empty();
        let team = |k: &str| if none { String::new() } else { val(&sides[i].team, k) };
        let main = team(stats::base(game).map_or("kills", |b| b[0]));
        set(format!("{} kills", t), if game == "valorant" { sides[i].score.clone() } else { main.clone() });
        set(format!("{} total kills", t), main);
        set(format!("{} K/D/A", t), team("kda"));
        for (n, k) in cols.iter().enumerate() {
            set(format!("{} stat {}", t, n + 1), team(k));
        }
        for (n, (_, avg, _)) in sides[i].players.iter().enumerate() {
            let k = format!("{} player {}", t, n + 1);
            for (c, key) in cols.iter().enumerate() {
                set(format!("{} stat {}", k, c + 1), val(avg, key));
            }
            three(&mut set, &k, avg);
        }
    }
    if let Some((i, n)) = best {
        let avg = &sides[i].players[n].1;
        for (c, key) in cols.iter().enumerate() {
            set(format!("MVP stat {}", c + 1), val(avg, key));
        }
        for (c, key) in lrows.iter().enumerate() {
            set(format!("MVP row {}", c + 1), val(avg, key));
        }
        three(&mut set, "MVP", avg);
        set("MVP picked".into(), if picked.is_some() { "manual" } else { "auto" }.into());
    }
    for r in &mut out {
        if let Some(v) = new.get(&r[0]) {
            r[1] = py::pystr(v);
        }
    }
    for (i, s) in SIDES.iter().enumerate() {
        out.push(vec![format!("{} games", py::title(s)), sides[i].games.len().to_string()]);
    }
    out.push(vec!["MVP games".into(), best.map(|(i, n)| sides[i].players[n].2.to_string()).unwrap_or_default()]);
    out
}

/// Fields of the "Stats" table the Player Stats graphic reads; the rest are Team Stats'.
pub fn is_player_field(k: &str) -> bool {
    k.starts_with("MVP") || (k.starts_with("Row ") && k.ends_with(" title"))
}

/// One table of the two pages' (each can come from somewhere else).
pub fn merge(team: Vec<Vec<String>>, player: Vec<Vec<String>>) -> Vec<Vec<String>> {
    let status = |rows: &[Vec<String>]| rows.iter().find(|r| r[0] == "Status").map(|r| r[1].clone()).unwrap_or_default();
    let from = [("Team stats from", status(&team)), ("Player stats from", status(&player))];
    let picks: Vec<Vec<String>> = SIDES
        .iter()
        .flat_map(|s| (1..=5).map(move |n| (py::title(s), n)))
        .map(|(t, n)| {
            let k = format!("{} player {}", t, n);
            let v = player.iter().find(|r| r[0] == k).map(|r| r[1].clone()).unwrap_or_default();
            vec![format!("MVP choice {} {}", t.to_lowercase(), n), v]
        })
        .collect();
    // (in the table's usual order: each player field where the team's page has it)
    let mut mine: Vec<Vec<String>> = player.into_iter().filter(|r| is_player_field(&r[0])).collect();
    let mut out: Vec<Vec<String>> = vec![];
    for r in team {
        if !is_player_field(&r[0]) {
            out.push(r);
        } else if let Some(i) = mine.iter().position(|m| m[0] == r[0]) {
            out.push(mine.remove(i));
        }
    }
    out.extend(mine);
    out.extend(picks);
    out.extend(from.into_iter().map(|(k, v)| vec![k.to_string(), v]));
    out
}

/// The game being played: the connected HUD's, else the teams' on Global.
pub fn game_now(gl: &Value, live_game: &str, last: &str) -> String {
    if !live_game.is_empty() {
        return live_game.into();
    }
    for side in SIDES {
        let name = py::or_str(g(&gl[side], "game"));
        if name.is_empty() {
            continue;
        }
        if let Some(k) = crate::matchup::game_key(&name) {
            return k.into();
        }
        let code = crate::globalcfg::game_code(&name);
        if !code.is_empty() {
            return code;
        }
    }
    last.into()
}

/// The names in the lineup, for telling who played (`list` of a save's side).
pub fn lineup(st: &Value, side: &str) -> Vec<String> {
    list(g(g(st, side), "players")).iter().map(|p| matchstats::ign_key(g(p, "name"))).filter(|x| !x.is_empty()).collect()
}
