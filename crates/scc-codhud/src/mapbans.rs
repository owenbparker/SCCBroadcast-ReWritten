//! Port of apps/codhud/codhud/mapbans.py: map bans and picks for Call of
//! Duty: the CDL veto for a best of 3, 5 or 7, and what the map picks / map
//! bans graphics (/map-bans) show.
//!
//! The control panel keeps it in config["map_bans"]: game ("mw4" / "bo7"),
//! pools ({mode: [maps]}), custom (maps added by hand), team_a, bo3 / bo5 /
//! bo7 ({"steps": [{"map"} ...]}), results ({"<game n>": {"left", "right",
//! "winner"}}) and tournament_logo.
//!
//! Map art: pictures added on the Map bans page (data/codhud/maps), else the
//! ones that come with the HUD (web/mapbans/maps), else the map's name.

use crate::config::Dirs;
use crate::py::PyErr;
use regex::Regex;
use scc_core::pyjson::{py_str, truthy};
use scc_core::util::get;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const MODES: [(&str, &str); 3] = [("hp", "Hardpoint"), ("snd", "Search & Destroy"), ("hij", "Hijack")];

pub struct Game {
    pub id: &'static str,
    pub name: &'static str,
    pub third: &'static str,
    pub maps: &'static [&'static str],
    /// hp, snd, hij
    pub pools: [&'static [&'static str]; 3],
}

pub const GAMES: [Game; 2] = [
    // CDL 2027 (Modern Warfare 4): the pool from the CDL's Competitive
    // Settings, updated November 10th, 2026.
    Game {
        id: "mw4",
        name: "Modern Warfare 4 (CDL 2027)",
        third: "Hijack",
        maps: &["Cachette", "Coal", "Lithium", "Lotus", "Mumbai", "Munition", "Nautical", "Reactor U92", "Rooftops", "Sentry", "Silkworm", "Transit 213"],
        pools: [
            &["Lotus", "Lithium", "Munition", "Reactor U92", "Rooftops", "Sentry"],
            &["Coal", "Lotus", "Munition", "Reactor U92", "Rooftops", "Silkworm"],
            &["Lotus", "Lithium", "Munition"],
        ],
    },
    // CDL 2026 (Black Ops 7): the pool at Champs (July 2026).
    Game {
        id: "bo7",
        name: "Black Ops 7 (CDL 2026)",
        third: "Overload",
        maps: &["Blackheart", "Cliff Town", "Colossus", "Den", "Exposure", "Fringe", "Gridlock", "Hacienda", "Plaza", "Raid", "Sake", "Scar"],
        pools: [
            &["Colossus", "Den", "Gridlock", "Hacienda", "Sake", "Scar"],
            &["Den", "Fringe", "Gridlock", "Hacienda", "Raid", "Sake"],
            &["Den", "Exposure", "Gridlock", "Scar"],
        ],
    },
];

/// Which mode each game of the series is.
pub fn mode_order(n: u8) -> &'static [&'static str] {
    match n {
        3 => &["hp", "snd", "hij"],
        5 => &["hp", "snd", "hij", "hp", "snd"],
        _ => &["hp", "snd", "hij", "hp", "snd", "hij", "snd"],
    }
}

/// (action, whose turn, mode, the game it decides, who picks the side on it)
type Step = (&'static str, Option<&'static str>, &'static str, Option<u8>, Option<&'static str>);

/// The veto, mode by mode. "decider": the one map of that mode left.
pub fn order(n: u8) -> &'static [Step] {
    const B3: [Step; 8] = [
        ("ban", Some("A"), "hp", None, None), ("ban", Some("B"), "hp", None, None), ("pick", Some("A"), "hp", Some(1), Some("B")),
        ("ban", Some("B"), "snd", None, None), ("ban", Some("A"), "snd", None, None), ("pick", Some("B"), "snd", Some(2), Some("A")),
        ("ban", Some("A"), "hij", None, None), ("pick", Some("B"), "hij", Some(3), Some("A")),
    ];
    const B5: [Step; 11] = [
        ("ban", Some("A"), "hp", None, None), ("ban", Some("B"), "hp", None, None), ("pick", Some("A"), "hp", Some(1), Some("B")),
        ("pick", Some("B"), "hp", Some(4), Some("A")),
        ("ban", Some("B"), "snd", None, None), ("ban", Some("A"), "snd", None, None), ("pick", Some("B"), "snd", Some(2), Some("A")),
        ("pick", Some("A"), "snd", Some(5), Some("B")),
        ("ban", Some("A"), "hij", None, None), ("ban", Some("B"), "hij", None, None), ("decider", None, "hij", Some(3), Some("B")),
    ];
    const B7: [Step; 10] = [
        ("ban", Some("A"), "hp", None, None), ("pick", Some("A"), "hp", Some(1), Some("B")), ("pick", Some("B"), "hp", Some(4), Some("A")),
        ("ban", Some("A"), "snd", None, None), ("pick", Some("B"), "snd", Some(2), Some("A")), ("pick", Some("A"), "snd", Some(5), Some("B")),
        ("pick", Some("A"), "snd", Some(7), Some("A")),
        ("ban", Some("A"), "hij", None, None), ("pick", Some("A"), "hij", Some(3), Some("B")), ("decider", None, "hij", Some(6), Some("A")),
    ];
    match n {
        3 => &B3,
        5 => &B5,
        _ => &B7,
    }
}

pub const ART_EXTS: [&str; 4] = [".png", ".jpg", ".jpeg", ".webp"];

/// Python's `int(text)` for a str: whitespace, a sign, digits (and
/// underscores between them).
pub fn py_int_str(text: &str) -> Option<i64> {
    let t = text.trim();
    let (neg, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let mut n: i64 = 0;
    for c in digits.chars() {
        if c == '_' {
            continue;
        }
        let d = c.to_digit(10)? as i64;
        n = n.checked_mul(10)?.checked_add(d)?;
    }
    Some(if neg { -n } else { n })
}

/// `fmt(bo)`: 3, 5 or 7 (a best of 1 or 9 has no CDL veto: the nearest one).
pub fn fmt(bo: &Value) -> u8 {
    let t = py_str(bo).to_lowercase();
    let t = t.trim_start_matches(['b', 'o']);
    let n = if t.is_empty() { 5 } else { py_int_str(t).unwrap_or(5) };
    if n <= 3 {
        3
    } else if n >= 7 {
        7
    } else {
        5
    }
}

fn mb(cfg: &Value) -> &Value {
    get(cfg, "map_bans")
}

/// `game(cfg)`.
pub fn game(cfg: &Value) -> &'static Game {
    let g = get(mb(cfg), "game");
    let id = if truthy(g) { g.as_str().unwrap_or("") } else { "mw4" };
    GAMES.iter().find(|x| x.id == id).unwrap_or(&GAMES[0])
}

fn mode_index(mode: &str) -> usize {
    MODES.iter().position(|(m, _)| *m == mode).unwrap_or(0)
}

pub fn mode_name(cfg: &Value, mode: &str) -> &'static str {
    if mode == "hij" {
        game(cfg).third
    } else {
        MODES[mode_index(mode)].1
    }
}

fn name_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[^\w .'&-]+").unwrap())
}

/// `clean_name(name)`.
pub fn clean_name(name: &Value) -> String {
    let s = if truthy(name) { py_str(name) } else { String::new() };
    name_re().replace_all(&s, "").trim().chars().take(40).collect()
}

/// Python iterates a list's items or a str's characters.
fn py_iter(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
        Value::Object(o) => o.keys().map(|k| Value::String(k.clone())).collect(),
        _ => vec![],
    }
}

/// `all_maps(cfg)`: every map that can go in a pool: the game's and the ones
/// added by hand.
pub fn all_maps(cfg: &Value) -> Vec<String> {
    let mut out: Vec<String> = game(cfg).maps.iter().map(|s| s.to_string()).collect();
    let custom = get(mb(cfg), "custom");
    if truthy(custom) {
        for m in py_iter(custom) {
            let m = clean_name(&m);
            if !m.is_empty() && !out.iter().any(|x| x.to_lowercase() == m.to_lowercase()) {
                out.push(m);
            }
        }
    }
    out
}

/// `pools(cfg)`: {mode: [maps]}: the saved pools, or the game's current ones.
pub fn pools(cfg: &Value) -> Vec<(&'static str, Vec<String>)> {
    let saved = get(mb(cfg), "pools");
    let known = all_maps(cfg);
    let g = game(cfg);
    MODES
        .iter()
        .enumerate()
        .map(|(i, (mode, _))| {
            let list = match get(saved, mode) {
                Value::Array(chosen) => known.iter().filter(|m| chosen.iter().any(|c| c.as_str() == Some(m.as_str()))).cloned().collect(),
                _ => g.pools[i].iter().map(|s| s.to_string()).collect(),
            };
            (*mode, list)
        })
        .collect()
}

fn pools_json(p: &[(&str, Vec<String>)]) -> Value {
    Value::Object(p.iter().map(|(m, l)| (m.to_string(), json!(l))).collect())
}

/// `team_a(cfg)`.
pub fn team_a(cfg: &Value) -> &'static str {
    if get(mb(cfg), "team_a").as_str() == Some("right") {
        "right"
    } else {
        "left"
    }
}

fn other(side: &str) -> &'static str {
    if side == "left" {
        "right"
    } else {
        "left"
    }
}

/// `steps(cfg, bo)`: the veto's steps, filled in. A decider is the one map of
/// its mode left once the others are banned and picked (or the one set by
/// hand).
pub fn steps(cfg: &Value, n: u8) -> Vec<Value> {
    let a = team_a(cfg);
    let b = other(a);
    let who = |t: &str| if t == "A" { a } else { b };
    let pool = pools(cfg);
    let known = all_maps(cfg);
    let saved = get(get(mb(cfg), &format!("bo{n}")), "steps");
    let saved: &[Value] = match saved {
        Value::Array(x) => x,
        _ => &[],
    };
    let mut out: Vec<Value> = Vec::new();
    for (i, (action, turn, mode, game_n, side)) in order(n).iter().enumerate() {
        let m = saved
            .get(i)
            .and_then(|s| s.as_object())
            .and_then(|s| s.get("map"))
            .and_then(|m| m.as_str())
            .filter(|m| known.iter().any(|k| k == m))
            .unwrap_or("");
        out.push(json!({"n": i + 1, "action": action, "team": turn.map(who), "mode": mode,
            "mode_name": mode_name(cfg, mode), "game": game_n, "map": m, "side_team": side.map(who)}));
    }
    for i in 0..out.len() {
        if out[i]["action"] == "decider" && out[i]["map"] == "" {
            let mode = out[i]["mode"].as_str().unwrap_or("").to_string();
            let used: Vec<&str> = out
                .iter()
                .enumerate()
                .filter(|(j, x)| *j != i && x["mode"] == mode.as_str() && x["map"] != "")
                .filter_map(|(_, x)| x["map"].as_str())
                .collect();
            let p = &pool[mode_index(&mode)].1;
            let left: Vec<&String> = p.iter().filter(|m| !used.contains(&m.as_str())).collect();
            if left.len() == 1 {
                let m = left[0].clone();
                out[i]["map"] = json!(m);
                out[i]["auto"] = json!(true);
            }
        }
    }
    out
}

/// `_score(v)`.
fn score(v: &Value) -> Value {
    let n = match v {
        Value::Null => return Value::Null,
        Value::String(s) if s.is_empty() => return Value::Null,
        Value::String(s) => py_int_str(s),
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        _ => None,
    };
    n.map_or(Value::Null, |n| json!(n.max(0)))
}

/// `games(cfg, bo)`: the series, game by game.
pub fn games(cfg: &Value, n: u8) -> Vec<Value> {
    let results = get(mb(cfg), "results");
    let st = steps(cfg, n);
    let mut out = Vec::new();
    for (idx, mode) in mode_order(n).iter().enumerate() {
        let i = idx + 1;
        // (dict comprehension: the last step for a game wins)
        let step = st.iter().rev().find(|s| s["game"].as_u64() == Some(i as u64));
        let empty = Value::Null;
        let step = step.unwrap_or(&empty);
        let r = get(results, &i.to_string());
        let left = score(get(r, "left"));
        let right = score(get(r, "right"));
        let w = get(r, "winner").as_str().filter(|w| *w == "left" || *w == "right");
        let mut winner: Value = w.map_or(Value::Null, |w| json!(w));
        if winner.is_null() {
            if let (Some(l), Some(rt)) = (left.as_i64(), right.as_i64()) {
                if l != rt {
                    winner = json!(if l > rt { "left" } else { "right" });
                }
            }
        }
        let map = step.get("map").filter(|m| truthy(m)).cloned().unwrap_or(json!(""));
        let action = step.get("action").and_then(|a| a.as_str());
        let picked_by = if action == Some("pick") { step.get("team").cloned().unwrap_or(Value::Null) } else { Value::Null };
        let done = !winner.is_null();
        out.push(json!({"n": i, "mode": mode, "mode_name": mode_name(cfg, mode), "map": map,
            "picked_by": picked_by, "decider": action == Some("decider"),
            "score": {"left": left, "right": right}, "winner": winner, "done": done}));
    }
    out
}

/// Map art: the folders and lookups.
pub struct Art<'a> {
    pub dirs: &'a Dirs,
}

/// `slug(name)`.
pub fn slug(name: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"[^a-z0-9]+").unwrap());
    r.replace_all(&py_lower(name), "-").trim_matches('-').to_string()
}

/// Python's str.lower() (close enough: Rust's full Unicode lowercase).
fn py_lower(s: &str) -> String {
    s.to_lowercase()
}

fn find(folder: &Path, name: &str) -> Option<PathBuf> {
    let s = slug(name);
    if s.is_empty() || !folder.is_dir() {
        return None;
    }
    ART_EXTS.iter().map(|ext| folder.join(format!("{s}{ext}"))).find(|p| p.is_file())
}

fn mtime(p: &Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

impl Art<'_> {
    /// `art_path(name)`: the map's picture: one added here, else the HUD's own.
    pub fn path(&self, name: &str) -> Option<PathBuf> {
        find(&self.dirs.art(), name).or_else(|| find(&self.dirs.builtin_art(), name))
    }

    /// `art_url(name)`.
    pub fn url(&self, name: &str) -> String {
        match self.path(name) {
            Some(p) => format!("/map-art/{}?v={}", slug(name), mtime(&p)),
            None => String::new(),
        }
    }

    /// `art_by_slug(s)`.
    pub fn by_slug(&self, s: &str) -> Option<PathBuf> {
        let s = slug(s);
        find(&self.dirs.art(), &s).or_else(|| find(&self.dirs.builtin_art(), &s))
    }

    /// `save_art(name, data_url)`: a picture for a map, from the control panel
    /// (a data: URL); "" takes the added one away.
    pub fn save(&self, name: &Value, data_url: &Value) -> Result<String, PyErr> {
        let s = slug(&clean_name(name));
        if s.is_empty() {
            return Err(PyErr::value("which map?"));
        }
        let dir = self.dirs.art();
        std::fs::create_dir_all(&dir).map_err(|e| crate::py::oserror(&e, &dir))?;
        let wanted = truthy(data_url);
        for ext in ART_EXTS {
            let p = dir.join(format!("{s}{ext}"));
            if p.is_file() && wanted {
                continue;
            }
            if p.is_file() {
                let _ = std::fs::remove_file(&p);
            }
        }
        if !wanted {
            return Ok(String::new());
        }
        let text = match data_url {
            Value::String(t) => t,
            other => {
                return Err(PyErr::type_(format!("expected string or bytes-like object, got '{}'", crate::py::type_name(other))))
            }
        };
        static R: OnceLock<Regex> = OnceLock::new();
        let r = R.get_or_init(|| Regex::new(r"(?s)\Adata:image/(png|jpeg|webp);base64,(.+)\z").unwrap());
        let caps = r.captures(text).ok_or_else(|| PyErr::value("send the picture as a PNG, JPG or WebP image"))?;
        let ext = match &caps[1] {
            "png" => ".png",
            "jpeg" => ".jpg",
            _ => ".webp",
        };
        let blob = crate::py::b64decode(&json!(&caps[2])).map_err(PyErr::value)?;
        let tmp = dir.join(format!("{s}{ext}.tmp"));
        std::fs::write(&tmp, &blob).map_err(|e| crate::py::oserror(&e, &tmp))?;
        for e in ART_EXTS {
            let old = dir.join(format!("{s}{e}"));
            if e != ext && old.is_file() {
                let _ = std::fs::remove_file(&old);
            }
        }
        let dest = dir.join(format!("{s}{ext}"));
        std::fs::rename(&tmp, &dest).map_err(|e| crate::py::oserror(&e, &dest))?;
        Ok(self.url(&py_str(name)))
    }

    /// `view(cfg, bo, primary)`: what the graphics show.
    pub fn view(&self, cfg: &Value, bo: &Value, primary: &str) -> Value {
        let n = fmt(bo);
        let m = get(cfg, "match");
        let mut teams = Map::new();
        for side in ["left", "right"] {
            let t = get(m, side);
            let mut o = Map::new();
            for k in ["name", "tricode", "logo", "color"] {
                let v = get(t, k);
                o.insert(k.into(), if truthy(v) { v.clone() } else { json!("") });
            }
            teams.insert(side.into(), Value::Object(o));
        }
        let mut st = steps(cfg, n);
        let mut gs = games(cfg, n);
        for x in st.iter_mut().chain(gs.iter_mut()) {
            let map = x["map"].as_str().unwrap_or("").to_string();
            x["art"] = json!(if map.is_empty() { String::new() } else { self.url(&map) });
        }
        let a = team_a(cfg);
        let b = other(a);
        let bans: Vec<Value> = [a, b]
            .iter()
            .map(|side| {
                let cells: Vec<Value> = MODES
                    .iter()
                    .map(|(mode, _)| {
                        let found = st.iter().find(|s| s["action"] == "ban" && s["team"] == *side && s["mode"] == *mode);
                        let mut o = found.and_then(|f| f.as_object().cloned()).unwrap_or_default();
                        o.insert("mode".into(), json!(mode));
                        o.insert("mode_name".into(), json!(mode_name(cfg, mode)));
                        o.insert("none".into(), json!(found.is_none()));
                        Value::Object(o)
                    })
                    .collect();
                json!({"team": side, "cells": cells})
            })
            .collect();
        let modes: Vec<Value> = MODES.iter().map(|(m, _)| json!({"id": m, "name": mode_name(cfg, m)})).collect();
        let kind = get(get(cfg, "tournament_logo_kinds"), "mapbans").as_str().unwrap_or("");
        json!({"format": n, "teams": teams, "team_a": a, "team_b": b, "steps": st, "games": gs,
            "bans": bans, "modes": modes, "primary": primary,
            "tournament_logo": scc_shared::enginelink::tournament_logo_of(mb(cfg), kind)})
    }

    /// `panel(cfg)`: what the control panel's Map bans page needs.
    pub fn panel(&self, cfg: &Value) -> Value {
        let g = game(cfg);
        let maps = all_maps(cfg);
        let games_o: Map<String, Value> = GAMES.iter().map(|x| (x.id.to_string(), json!(x.name))).collect();
        let current: Map<String, Value> = MODES.iter().enumerate().map(|(i, (m, _))| (m.to_string(), json!(g.pools[i]))).collect();
        let modes: Map<String, Value> = MODES.iter().map(|(m, _)| (m.to_string(), json!(mode_name(cfg, m)))).collect();
        let mut art = Map::new();
        for m in &maps {
            if self.path(m).is_some() {
                art.insert(m.clone(), json!(self.url(m)));
            }
        }
        let own: Vec<&String> = maps.iter().filter(|m| find(&self.dirs.art(), m).is_some()).collect();
        json!({"games": games_o, "game": g.id, "maps": maps, "game_maps": g.maps, "current_pools": current,
            "pools": pools_json(&pools(cfg)), "modes": modes, "team_a": team_a(cfg), "art": art, "own_art": own,
            "bo3": steps(cfg, 3), "bo5": steps(cfg, 5), "bo7": steps(cfg, 7),
            "games3": games(cfg, 3), "games5": games(cfg, 5), "games7": games(cfg, 7)})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_rounds_to_a_cdl_format() {
        assert_eq!(fmt(&json!("bo3")), 3);
        assert_eq!(fmt(&json!(1)), 3);
        assert_eq!(fmt(&json!("9")), 7);
        assert_eq!(fmt(&json!("x")), 5);
        assert_eq!(fmt(&json!("")), 5);
        assert_eq!(fmt(&json!(" 7 ")), 7);
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Reactor U92"), "reactor-u92");
        assert_eq!(slug("  Transit 213!"), "transit-213");
    }
}
