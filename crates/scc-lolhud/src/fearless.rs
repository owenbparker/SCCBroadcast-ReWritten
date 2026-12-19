//! Port of apps/lolhud/lolhud/fearless.py: fearless draft: the champions
//! each team played in the series' earlier games, which they can't pick
//! again. The SCC 2027 draft shows them by role from the second game on.
//!
//! Each finished champ select (all ten picks in, then the lobby closes) is
//! kept in config "fearless" -> "games", by team (tricode, else name), with
//! the picks in role order (top, jungle, mid, bot, support: the order of the
//! lobby's seats). Going back to 0-0 in the series starts a new list.

use crate::py;
use scc_core::pyjson::{py_str, truthy};
use serde_json::{json, Map, Value};

pub const ROLES: [&str; 5] = ["top", "jungle", "mid", "bot", "support"];

/// Shown by the demo draft when nothing's been played yet, so the panel can
/// be seen: two made-up earlier games (champion ids).
pub fn sample_games() -> [[[i64; 5]; 2]; 2] {
    [[[266, 64, 103, 222, 412], [122, 254, 7, 51, 89]], [[24, 121, 61, 202, 117], [86, 76, 134, 498, 497]]]
}

fn text_upper(v: Option<&Value>) -> String {
    match v {
        Some(x) if truthy(x) => py_str(x).trim().to_uppercase(),
        _ => String::new(),
    }
}

/// `team_key(team_cfg, fallback)`: a team's key in the history: its tricode,
/// else its name, else its side.
pub fn team_key(team_cfg: Option<&Value>, fallback: &str) -> String {
    let t = team_cfg.filter(|v| truthy(v));
    let tri = text_upper(t.and_then(|t| t.get("tricode")));
    if !tri.is_empty() {
        return tri;
    }
    let name = text_upper(t.and_then(|t| t.get("name")));
    if !name.is_empty() {
        return name;
    }
    fallback.to_string()
}

/// `sides(cfg)`: (blue team key, red team key) for the teams as set up now.
pub fn sides(cfg: &Value) -> (String, String) {
    let (blue, red) = if cfg.get("swap_sides").map(truthy).unwrap_or(false) { ("right", "left") } else { ("left", "right") };
    let keys = (team_key(cfg.get(blue), "BLUE"), team_key(cfg.get(red), "RED"));
    if keys.0 == keys.1 {
        // two teams with the same tricode: told apart by side
        return (format!("{} ({})", keys.0, blue.to_uppercase()), format!("{} ({})", keys.1, red.to_uppercase()));
    }
    keys
}

fn picks_of(draft: &Value, side: &str) -> Vec<Value> {
    draft
        .get(side)
        .filter(|v| truthy(v))
        .and_then(|s| s.get("picks"))
        .filter(|v| truthy(v))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// `complete(draft)`: whether a draft (from draft::convert_session) has all
/// ten champions locked in.
pub fn complete(draft: Option<&Value>) -> bool {
    let Some(d) = draft.filter(|d| truthy(d)) else { return false };
    if !d.get("active").map(truthy).unwrap_or(false) {
        return false;
    }
    let picks: Vec<Value> = ["blue", "red"].iter().flat_map(|s| picks_of(d, s)).collect();
    picks.len() == 10 && picks.iter().all(|p| py::int(p.get("champion")) != 0 && !p.get("active").map(truthy).unwrap_or(false))
}

/// `game_of(draft, cfg)`: the record kept for a finished draft:
/// {"teams": {key: [5 champion ids]}}.
pub fn game_of(draft: &Value, cfg: &Value) -> Value {
    let (blue, red) = sides(cfg);
    let ids = |side: &str| -> Vec<Value> {
        draft[side]["picks"].as_array().map(|a| a.iter().take(5).map(|p| json!(py::int(p.get("champion")))).collect()).unwrap_or_default()
    };
    let mut teams = Map::new();
    teams.insert(blue, Value::Array(ids("blue")));
    teams.insert(red, Value::Array(ids("red")));
    json!({ "teams": teams })
}

fn sorted_teams(g: &Value) -> Vec<Vec<f64>> {
    let mut out: Vec<Vec<f64>> = g
        .get("teams")
        .and_then(Value::as_object)
        .map(|o| o.values().map(|v| v.as_array().map(|a| a.iter().map(|x| py::float(Some(x))).collect()).unwrap_or_default()).collect())
        .unwrap_or_default();
    out.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// `add(games, game)`: the list with this game added, unless it's the same
/// as the last one. (list, added)
pub fn add(games: Option<&Value>, game: Value) -> (Vec<Value>, bool) {
    let mut games: Vec<Value> = games.and_then(Value::as_array).cloned().unwrap_or_default();
    if let Some(last) = games.last() {
        if sorted_teams(last) == sorted_teams(&game) {
            return (games, false);
        }
    }
    games.push(game);
    (games, true)
}

/// `view(games, cfg, champion, sample)`: what the draft shows: each side's
/// earlier champions by role (oldest first), with images.
/// `champion(id)` -> {"name", "square", ...} or None.
pub fn view(games: Option<&Value>, cfg: &Value, champion: &dyn Fn(&Value) -> Option<Value>, sample: bool) -> Value {
    let (blue, red) = sides(cfg);
    let real: Vec<Value> = games.and_then(Value::as_array).cloned().unwrap_or_default();
    let games: Vec<Value> = if !real.is_empty() {
        real.clone()
    } else if sample {
        sample_games()
            .iter()
            .map(|g| {
                let mut teams = Map::new();
                teams.insert(blue.clone(), json!(g[0]));
                teams.insert(red.clone(), json!(g[1]));
                json!({ "teams": teams })
            })
            .collect()
    } else {
        vec![]
    };
    let mut out = Map::new();
    out.insert("games".into(), json!(games.len()));
    out.insert("sample".into(), json!(!games.is_empty() && real.is_empty()));
    for (side, key) in [("blue", &blue), ("red", &red)] {
        let mut roles: Vec<Vec<Value>> = vec![vec![]; ROLES.len()];
        for g in &games {
            let picks = g.get("teams").and_then(|t| t.get(key.as_str()));
            let Some(picks) = picks.filter(|p| truthy(p)).and_then(Value::as_array) else { continue };
            for (i, cid) in picks.iter().take(5).enumerate() {
                let c = if truthy(cid) { champion(cid) } else { None };
                roles[i].push(match c {
                    Some(c) => json!({"name": c["name"], "square": c["square"]}),
                    None => json!({"name": "", "square": ""}),
                });
            }
        }
        out.insert(side.into(), json!(roles));
    }
    Value::Object(out)
}
