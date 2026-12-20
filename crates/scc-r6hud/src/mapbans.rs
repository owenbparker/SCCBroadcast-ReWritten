//! Port of apps/r6hud/r6hud/mapbans.py: map bans and picks for Rainbow Six
//! Siege: the BLAST R6 veto for a best of 1, 3 or 5, and what the map bans
//! graphic (/map-bans) and the top bar's map strip show.
//!
//! ```text
//! Bo1   A ban, B ban, A ban, B ban, A ban, B ban, A ban, B pick
//! Bo3   A ban, B ban, A ban, B ban, A pick, B pick, A ban, B ban, decider
//! Bo5   A ban, B ban, A ban, B ban, A pick, B pick, A pick, B pick, decider
//! ```
//!
//! Side selection: the team that didn't pick a map picks the side on it; the
//! team that picked it picks the side for overtime. The decider's side goes
//! to the team set on the page (Team A unless set).
//!
//! The control panel keeps it in config["map_bans"]: pool, custom, team_a,
//! bo1 / bo3 / bo5 ({"steps": [{"map", "side"}], "decider_side_team"}),
//! results ({"<map n>": {"left", "right", "winner"}}), picks ({"<map n>":
//! {"map", "by"}}: set by hand on Maps played), tournament_logo.
//!
//! Map art: Ubisoft's own pictures (web/mapbans/maps), or one added on the
//! Map bans page (data/r6hud/maps).

use crate::config::Dirs;
use crate::py::PyErr;
use regex::Regex;
use crate::py_str;
use scc_core::pyjson::truthy;
use scc_core::util::get;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Every 5v5 map a pool can have (Ubisoft's maps page).
pub const ALL_MAPS: [&str; 15] = [
    "Bank", "Border", "Calypso Casino", "Chalet", "Clubhouse", "Coastline", "Consulate", "Fortress", "Kafe Dostoyevsky", "Kanal", "Lair",
    "Nighthaven Labs", "Oregon", "Outback", "Villa",
];
/// The Pro maps since October 15th, 2026 (the BLAST R6 competitive pool).
pub const CURRENT_POOL: [&str; 9] = ["Bank", "Border", "Chalet", "Clubhouse", "Fortress", "Kafe Dostoyevsky", "Lair", "Nighthaven Labs", "Villa"];

/// `SHORT`.
pub fn short(name: &str) -> &str {
    match name {
        "Kafe Dostoyevsky" => "Kafe",
        "Nighthaven Labs" => "Nighthaven",
        "Calypso Casino" => "Casino",
        n => n,
    }
}

pub const FORMATS: [u8; 3] = [1, 3, 5];

/// (action, whose turn, the map number it decides)
pub type Step = (&'static str, Option<&'static str>, Option<u8>);

/// `ORDER[n]`.
pub fn order(n: u8) -> &'static [Step] {
    const B1: [Step; 8] = [
        ("ban", Some("A"), None),
        ("ban", Some("B"), None),
        ("ban", Some("A"), None),
        ("ban", Some("B"), None),
        ("ban", Some("A"), None),
        ("ban", Some("B"), None),
        ("ban", Some("A"), None),
        ("pick", Some("B"), Some(1)),
    ];
    const B3: [Step; 9] = [
        ("ban", Some("A"), None),
        ("ban", Some("B"), None),
        ("ban", Some("A"), None),
        ("ban", Some("B"), None),
        ("pick", Some("A"), Some(1)),
        ("pick", Some("B"), Some(2)),
        ("ban", Some("A"), None),
        ("ban", Some("B"), None),
        ("decider", None, Some(3)),
    ];
    const B5: [Step; 9] = [
        ("ban", Some("A"), None),
        ("ban", Some("B"), None),
        ("ban", Some("A"), None),
        ("ban", Some("B"), None),
        ("pick", Some("A"), Some(1)),
        ("pick", Some("B"), Some(2)),
        ("pick", Some("A"), Some(3)),
        ("pick", Some("B"), Some(4)),
        ("decider", None, Some(5)),
    ];
    match n {
        1 => &B1,
        3 => &B3,
        _ => &B5,
    }
}

pub const ART_EXTS: [&str; 4] = [".png", ".jpg", ".jpeg", ".webp"];

pub use scc_codhud::mapbans::{py_int_str, slug};

/// `fmt(bo)`: 1, 3 or 5 (a best of 2 or 7 has no BLAST veto of its own: the
/// nearest).
pub fn fmt(bo: &Value) -> u8 {
    let t = py_str(bo).to_lowercase();
    let t = t.trim_start_matches(['b', 'o']);
    let n = if t.is_empty() { 3 } else { py_int_str(t).unwrap_or(3) };
    if n <= 1 {
        1
    } else if n <= 3 {
        3
    } else {
        5
    }
}

fn mb(cfg: &Value) -> &Value {
    get(cfg, "map_bans")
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

/// Python iterates a list's items, a str's characters, a dict's keys.
fn py_iter(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
        Value::Object(o) => o.keys().map(|k| Value::String(k.clone())).collect(),
        _ => vec![],
    }
}

/// `all_maps(cfg)`: every map that can go in the pool: Siege's and the ones
/// added by hand.
pub fn all_maps(cfg: &Value) -> Vec<String> {
    let mut out: Vec<String> = ALL_MAPS.iter().map(|s| s.to_string()).collect();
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

/// `pool(cfg)`.
pub fn pool(cfg: &Value) -> Vec<String> {
    let known = all_maps(cfg);
    match get(mb(cfg), "pool") {
        Value::Array(saved) => known.into_iter().filter(|m| saved.iter().any(|s| s.as_str() == Some(m.as_str()))).collect(),
        _ => CURRENT_POOL.iter().map(|s| s.to_string()).collect(),
    }
}

/// `team_a(cfg)`.
pub fn team_a(cfg: &Value) -> &'static str {
    if get(mb(cfg), "team_a").as_str() == Some("right") {
        "right"
    } else {
        "left"
    }
}

/// `other(side)`.
pub fn other(side: &str) -> &'static str {
    if side == "left" {
        "right"
    } else {
        "left"
    }
}

fn known_str<'a>(v: Option<&'a Value>, known: &[String]) -> Option<&'a str> {
    v.and_then(Value::as_str).filter(|m| known.iter().any(|k| k == m))
}

/// `steps(cfg, bo)`: the veto's steps, filled in: who, what, the map, the
/// map number it decides, who picks the side on it (and the side they
/// picked), who picks the overtime side. The decider is the one map left in
/// the pool once the others are banned and picked (or the one set by hand).
pub fn steps(cfg: &Value, bo: u8) -> Vec<Value> {
    let n = fmt(&json!(bo));
    let a = team_a(cfg);
    let who = |t: &str| if t == "A" { a } else { other(a) };
    let saved_fmt = get(mb(cfg), &format!("bo{n}"));
    let saved: &[Value] = match get(saved_fmt, "steps") {
        Value::Array(x) => x,
        _ => &[],
    };
    let decider_side = who(if get(saved_fmt, "decider_side_team").as_str() == Some("B") { "B" } else { "A" });
    let known = all_maps(cfg);
    let mut out: Vec<Value> = Vec::new();
    for (i, (action, turn, map_n)) in order(n).iter().enumerate() {
        let s = saved.get(i).and_then(Value::as_object);
        let team = turn.map(who);
        let side_team = match *action {
            "pick" => team.map(other),
            "decider" => Some(decider_side),
            _ => None,
        };
        let sv = s.and_then(|s| s.get("side")).and_then(Value::as_str).filter(|x| *x == "attack" || *x == "defence");
        let side = match (sv, side_team) {
            (Some(x), Some(_)) => x,
            _ => "",
        };
        let map = known_str(s.and_then(|s| s.get("map")), &known).unwrap_or("");
        out.push(json!({"n": i + 1, "action": action, "team": team, "map": map, "map_n": map_n,
            "side_team": side_team, "side": side, "ot_team": side_team.map(other)}));
    }
    let last_i = out.len() - 1;
    let action = out[last_i]["action"].as_str().unwrap_or("").to_string();
    if (action == "decider" || action == "pick") && out[last_i]["map"] == "" {
        let used: Vec<String> = out[..last_i].iter().filter_map(|s| s["map"].as_str()).filter(|m| !m.is_empty()).map(String::from).collect();
        let left: Vec<String> = pool(cfg).into_iter().filter(|m| !used.contains(m)).collect();
        if left.len() == 1 && (action == "decider" || n == 1) {
            out[last_i]["map"] = json!(left[0]);
            out[last_i]["auto"] = json!(true);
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

/// `maps(cfg, bo)`: the series, map by map: the map, who picked it, its
/// result, and who starts on which side ({"left": "attack"...} once the side
/// is picked).
pub fn maps(cfg: &Value, bo: u8) -> Vec<Value> {
    let n = fmt(&json!(bo));
    let results = get(mb(cfg), "results");
    let picks = get(mb(cfg), "picks");
    let known = all_maps(cfg);
    let st = steps(cfg, n);
    let mut out = Vec::new();
    for i in 1..=n as u64 {
        // ({s["map_n"]: s}: the last step for a map wins)
        let empty = json!({});
        let step = st.iter().rev().find(|s| s["map_n"].as_u64() == Some(i)).unwrap_or(&empty);
        let r = get(results, &i.to_string());
        let (left, right) = (score(get(r, "left")), score(get(r, "right")));
        let w = get(r, "winner").as_str().filter(|w| *w == "left" || *w == "right");
        let mut winner: Value = w.map_or(Value::Null, |w| json!(w));
        if winner.is_null() {
            if let (Some(l), Some(rt)) = (left.as_i64(), right.as_i64()) {
                if l != rt {
                    winner = json!(if l > rt { "left" } else { "right" });
                }
            }
        }
        let st_side = step.get("side").filter(|v| truthy(v));
        let st_team = step.get("side_team").filter(|v| truthy(v));
        let start = match (st_side, st_team) {
            (Some(side), Some(team)) => {
                let (side, team) = (py_str(side), py_str(team));
                let mut o = Map::new();
                o.insert(team.clone(), json!(side));
                o.insert(other(&team).to_string(), json!(if side == "attack" { "defence" } else { "attack" }));
                Value::Object(o)
            }
            _ => Value::Null,
        };
        // Set by hand (Maps played): the map, and who picked it (or the decider).
        let p = get(picks, &i.to_string());
        let p = if p.is_object() { p.clone() } else { json!({}) };
        let set_map = known_str(p.get("map"), &known);
        let veto_map = step.get("map").filter(|m| truthy(m)).cloned().unwrap_or(json!(""));
        let name = match set_map {
            Some(m) => json!(m),
            None => veto_map.clone(),
        };
        let action = step.get("action").and_then(Value::as_str);
        let mut picked_by = if action == Some("pick") { step.get("team").cloned().unwrap_or(Value::Null) } else { Value::Null };
        let mut decider = action == Some("decider");
        match p.get("by").and_then(Value::as_str) {
            Some(by @ ("left" | "right")) => {
                picked_by = json!(by);
                decider = false;
            }
            Some("decider") => {
                picked_by = Value::Null;
                decider = true;
            }
            _ => {}
        }
        let name_s = name.as_str().map(String::from).unwrap_or_else(|| py_str(&name));
        let set_by = p.get("by").filter(|v| truthy(v)).cloned().unwrap_or(json!(""));
        let veto_by = match action {
            Some("pick") => step.get("team").cloned().unwrap_or(Value::Null),
            Some("decider") => json!("decider"),
            _ => json!(""),
        };
        let done = !winner.is_null();
        out.push(json!({"n": i, "map": name, "short": short(&name_s),
            "picked_by": picked_by, "decider": decider, "score": {"left": left, "right": right}, "winner": winner, "done": done,
            "start": start, "side_team": step.get("side_team").cloned().unwrap_or(Value::Null),
            "ot_team": step.get("ot_team").cloned().unwrap_or(Value::Null),
            "set_map": if set_map.is_some() { name.clone() } else { json!("") }, "set_by": set_by,
            "veto_map": veto_map, "veto_by": veto_by}));
    }
    out
}

/// `current(cfg, bo)`: the map being played: the first one without a winner
/// (None once all are).
pub fn current(cfg: &Value, bo: u8) -> Option<Value> {
    maps(cfg, bo).into_iter().find(|m| m["done"] != true)
}

/// Map art: the folders and lookups.
pub struct Art<'a> {
    pub dirs: &'a Dirs,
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
    /// `art_path(name)`: the map's picture: one added here, else Ubisoft's
    /// that comes with the HUD.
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

    /// `art_url` of a JSON map name (`str(name)`).
    pub fn url_v(&self, name: &Value) -> String {
        self.url(&name.as_str().map(String::from).unwrap_or_else(|| py_str(name)))
    }

    /// `art_by_slug(s)`.
    pub fn by_slug(&self, s: &str) -> Option<PathBuf> {
        let s = slug(s);
        find(&self.dirs.art(), &s).or_else(|| find(&self.dirs.builtin_art(), &s))
    }

    /// `save_art(name, data_url)`: a picture for a map, from the control
    /// panel (a data: URL); "" takes the added one away (the HUD's own is
    /// used again).
    pub fn save(&self, name: &Value, data_url: &Value) -> Result<String, PyErr> {
        let s = slug(&clean_name(name));
        if s.is_empty() {
            return Err(PyErr::value("which map?"));
        }
        let dir = self.dirs.art();
        std::fs::create_dir_all(&dir).map_err(|e| crate::py::oserror(&e, &dir))?;
        if !truthy(data_url) {
            for ext in ART_EXTS {
                let p = dir.join(format!("{s}{ext}"));
                if p.is_file() {
                    std::fs::remove_file(&p).map_err(|e| crate::py::oserror(&e, &p))?;
                }
            }
            return Ok(String::new());
        }
        let text = match data_url {
            Value::String(t) => t,
            other => return Err(PyErr::type_(format!("expected string or bytes-like object, got '{}'", crate::py::type_name(other)))),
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
        // (the old picture, in another format)
        for e in ART_EXTS {
            let old = dir.join(format!("{s}{e}"));
            if e != ext && old.is_file() {
                std::fs::remove_file(&old).map_err(|er| crate::py::oserror(&er, &old))?;
            }
        }
        let dest = dir.join(format!("{s}{ext}"));
        std::fs::rename(&tmp, &dest).map_err(|e| crate::py::oserror(&e, &dest))?;
        Ok(self.url_v(name))
    }

    /// `view(cfg, bo, primary, secondary)`: what the graphics show.
    pub fn view(&self, cfg: &Value, bo: &Value, primary: &str, secondary: &str) -> Value {
        let n = fmt(bo);
        let m = get(cfg, "match");
        let mut teams = Map::new();
        for side in ["left", "right"] {
            let t = get(m, side);
            let o: Map<String, Value> = ["name", "tricode", "logo", "color"]
                .iter()
                .map(|k| {
                    let v = get(t, k);
                    (k.to_string(), if truthy(v) { v.clone() } else { json!("") })
                })
                .collect();
            teams.insert(side.into(), Value::Object(o));
        }
        let mut st = steps(cfg, n);
        let mut ms = maps(cfg, n);
        for x in st.iter_mut().chain(ms.iter_mut()) {
            let art = if truthy(&x["map"]) { self.url_v(&x["map"]) } else { String::new() };
            x["art"] = json!(art);
        }
        let cur = ms.iter().find(|m| m["done"] != true).map_or(Value::Null, |m| m["n"].clone());
        json!({"format": n, "teams": teams, "team_a": team_a(cfg), "steps": st, "maps": ms, "current": cur,
            "primary": primary, "secondary": secondary,
            "tournament_logo": scc_shared::enginelink::tournament_logo_of(mb(cfg), "square")})
    }

    /// `panel(cfg)`: what the control panel's Map bans page needs.
    pub fn panel(&self, cfg: &Value) -> Value {
        let all = all_maps(cfg);
        let mut art = Map::new();
        for m in &all {
            if self.path(m).is_some() {
                art.insert(m.clone(), json!(self.url(m)));
            }
        }
        let own: Vec<&String> = all.iter().filter(|m| find(&self.dirs.art(), m).is_some()).collect();
        let mut dst = Map::new();
        for n in FORMATS {
            let v = get(get(mb(cfg), &format!("bo{n}")), "decider_side_team");
            dst.insert(format!("bo{n}"), if truthy(v) { v.clone() } else { json!("A") });
        }
        json!({"maps": all, "current_pool": CURRENT_POOL, "pool": pool(cfg), "team_a": team_a(cfg),
            "art": art, "own_art": own,
            "bo1": steps(cfg, 1), "bo3": steps(cfg, 3), "bo5": steps(cfg, 5),
            "maps1": maps(cfg, 1), "maps3": maps(cfg, 3), "maps5": maps(cfg, 5),
            "decider_side_team": dst})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_rounds_to_a_blast_format() {
        assert_eq!(fmt(&json!("bo1")), 1);
        assert_eq!(fmt(&json!(2)), 3);
        assert_eq!(fmt(&json!("7")), 5);
        assert_eq!(fmt(&json!("x")), 3);
        assert_eq!(fmt(&json!(5.0)), 3); // (int("5.0") fails)
        assert_eq!(fmt(&Value::Null), 3);
    }
}
