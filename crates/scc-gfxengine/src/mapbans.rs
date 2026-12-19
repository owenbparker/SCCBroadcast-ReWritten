//! Port of apps/gfxengine/gfxengine/mapbans.py: the VALORANT map bans (sent
//! by the VALORANT HUD) as the "VALORANT map bans" data source.

use crate::py::{self, g, or_str};
use regex::Regex;
use scc_core::pyjson::py_str;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

pub const TABLE: &str = "VALORANT map bans";
pub const FORMS: [&str; 2] = ["bo1", "bo3"];
pub const ACTIONS: [&str; 3] = ["ban", "pick", "decider"];
pub const SIDES: [&str; 2] = ["left", "right"];
pub const STEPS: usize = 7;
pub const SUFFIXES: [&str; 17] = [
    "map", "map caps", "action", "label", "team", "team short", "team logo", "team colour", "side", "side team",
    "side team short", "side team logo", "picture", "shown", "ban", "pick", "decider",
];

static NOT_MAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\w '\-]").unwrap());

fn pick<'a>(v: &'a Value, allowed: &[&str], default: &'a str) -> Value {
    match v.as_str() {
        Some(s) if allowed.contains(&s) => json!(s),
        _ => json!(default),
    }
}

fn map_name(v: &Value) -> String {
    py::cut(&NOT_MAP.replace_all(&or_str(v), ""), 30)
}

/// `_num(v)`: an int (or digits) as text, else "".
fn num(v: &Value) -> String {
    match v {
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        Value::Number(n) if n.is_i64() || n.is_u64() => n.to_string(),
        Value::String(s) if !s.is_empty() && s.chars().all(|c| c.is_numeric() && c.to_digit(10).is_some()) => s.clone(),
        _ => String::new(),
    }
}

/// What a HUD sent -> {"team_a", "bo1": [step...], "bo3": [...], "series", "current"}, or None.
pub fn clean(raw: &Value) -> Option<Value> {
    if !raw.is_object() {
        return None;
    }
    let mut out = Map::new();
    out.insert("team_a".into(), json!(if g(raw, "team_a") == "right" { "right" } else { "left" }));
    for form in FORMS {
        let steps: Vec<Value> = py::list(g(raw, form))
            .iter()
            .take(STEPS)
            .map(|s| {
                json!({
                    "action": pick(g(s, "action"), &ACTIONS, "ban"),
                    "team": pick(g(s, "team"), &SIDES, ""),
                    "map": map_name(g(s, "map")),
                    "side": pick(g(s, "side"), &["attack", "defence"], ""),
                    "side_team": pick(g(s, "side_team"), &SIDES, ""),
                })
            })
            .collect();
        out.insert(form.into(), Value::Array(steps));
    }
    let series: Vec<Value> = py::list(g(raw, "series"))
        .iter()
        .take(5)
        .map(|m| {
            let sc = g(m, "score");
            json!({"name": map_name(g(m, "name")), "winner": pick(g(m, "winner"), &SIDES, ""),
                   "score": [num(g(sc, "left")), num(g(sc, "right"))]})
        })
        .collect();
    out.insert("series".into(), Value::Array(series));
    let cur = py::int_or(g(raw, "current"), 1).map(|c| c.clamp(1, 5)).unwrap_or(1);
    out.insert("current".into(), json!(cur));
    Some(Value::Object(out))
}

pub fn art_url(base: &str, name: &str) -> String {
    if !base.is_empty() && !name.is_empty() {
        format!("{}/map-art/{}", base, scc_core::util::quote(name))
    } else {
        String::new()
    }
}

/// `team.get(k, "")`.
fn tget(team: &Value, k: &str) -> String {
    team.get(k).map(py_str).unwrap_or_default()
}

fn side_of<'a>(gl: &'a Value, side: &str) -> &'a Value {
    if side.is_empty() {
        return &py::NULL;
    }
    let v = g(gl, side);
    if py::truthy(v) {
        v
    } else {
        &py::NULL
    }
}

fn cells(step: &Value, gl: &Value, base: &str) -> Map<String, Value> {
    let s = |k: &str| py_str(g(step, k));
    let (action, mapn, side) = (s("action"), s("map"), s("side"));
    let team = side_of(gl, &s("team"));
    let side_team = if side.is_empty() { &py::NULL } else { side_of(gl, &s("side_team")) };
    let au = action.to_uppercase();
    let label = if action == "decider" {
        "DECIDER".to_string()
    } else if action == "ban" {
        format!("{} {}", au, tget(team, "short")).trim().to_string()
    } else {
        format!("{} {}", tget(team, "short"), au).trim().to_string()
    };
    let flag = |b: bool| json!(if b { "1" } else { "" });
    let mut m = Map::new();
    m.insert("map".into(), json!(mapn));
    m.insert("map caps".into(), json!(mapn.to_uppercase()));
    m.insert("action".into(), json!(au));
    m.insert("label".into(), json!(label));
    m.insert("team".into(), json!(tget(team, "name")));
    m.insert("team short".into(), json!(tget(team, "short")));
    m.insert("team logo".into(), json!(tget(team, "logo")));
    m.insert("team colour".into(), json!(tget(team, "color")));
    m.insert("side".into(), json!(side.to_uppercase()));
    m.insert("side team".into(), json!(tget(side_team, "name")));
    m.insert("side team short".into(), json!(tget(side_team, "short")));
    m.insert("side team logo".into(), json!(tget(side_team, "logo")));
    m.insert("picture".into(), json!(art_url(base, &mapn)));
    m.insert("shown".into(), flag(!mapn.is_empty()));
    m.insert("ban".into(), flag(action == "ban"));
    m.insert("pick".into(), flag(action == "pick"));
    m.insert("decider".into(), flag(action == "decider"));
    m
}

/// The table: Field | Value. feed = {"map_bans": clean(), "base": the HUD's address}.
pub fn rows(feed: Option<&Value>, gl: &Value) -> Vec<Vec<String>> {
    let feed = feed.unwrap_or(&py::NULL);
    let data = g(feed, "map_bans");
    let base = or_str(g(feed, "base"));
    let form = if py::int_or(g(gl, "best_of"), 3) == Some(1) { "bo1" } else { "bo3" };
    let steps: Vec<Value> = py::list(g(data, form)).to_vec();
    let blank = json!({"action": "", "team": "", "map": "", "side": "", "side_team": ""});
    let team_a = if py::truthy(g(data, "team_a")) { py_str(&data["team_a"]) } else { "left".into() };
    let team_b = if team_a == "left" { "right" } else { "left" };
    let r = |a: &str, b: String| vec![a.to_string(), b];
    let ta = side_of(gl, &team_a);
    let tb = side_of(gl, team_b);
    let mut out = vec![
        r("Field", "Value".into()),
        r("Format", py::title(form)),
        r("Team A", tget(ta, "name")),
        r("Team A short", tget(ta, "short")),
        r("Team B", tget(tb, "name")),
        r("Team B short", tget(tb, "short")),
    ];
    let add = |out: &mut Vec<Vec<String>>, label: &str, step: &Value| {
        let c = if py::truthy(g(step, "action")) { cells(step, gl, &base) } else { Map::new() };
        for k in SUFFIXES {
            out.push(vec![format!("{} {}", label, k), c.get(k).map(py_str).unwrap_or_default()]);
        }
    };
    for i in 0..STEPS {
        add(&mut out, &format!("Step {}", i + 1), steps.get(i).unwrap_or(&blank));
    }
    let bans: Vec<&Value> = steps.iter().filter(|s| s["action"] == "ban").collect();
    let picks: Vec<&Value> = steps.iter().filter(|s| s["action"] == "pick").collect();
    let decider = steps.iter().find(|s| s["action"] == "decider").unwrap_or(&blank);
    for i in 0..6 {
        add(&mut out, &format!("Ban {}", i + 1), bans.get(i).copied().unwrap_or(&blank));
    }
    for i in 0..2 {
        add(&mut out, &format!("Pick {}", i + 1), picks.get(i).copied().unwrap_or(&blank));
    }
    add(&mut out, "Decider", decider);
    let mut played = picks.clone();
    played.push(decider);
    for i in 0..3 {
        add(&mut out, &format!("Map {}", i + 1), played.get(i).copied().unwrap_or(&blank));
    }
    let series = py::list(g(data, "series"));
    let current = data.get("current").cloned().unwrap_or(json!(1));
    for i in 0..5 {
        let m = series.get(i).unwrap_or(&py::NULL);
        let name = if py::truthy(g(m, "name")) {
            py_str(&m["name"])
        } else {
            played.get(i).map(|p| py_str(&p["map"])).unwrap_or_default()
        };
        let won = or_str(g(m, "winner"));
        let team = side_of(gl, &won);
        let score: Vec<String> = if py::truthy(g(m, "score")) {
            py::list(&m["score"]).iter().map(py_str).collect()
        } else {
            vec![String::new(), String::new()]
        };
        let s0 = score.first().cloned().unwrap_or_default();
        let s1 = score.get(1).cloned().unwrap_or_default();
        let nxt = won.is_empty() && !name.is_empty() && py::py_eq(&json!(i + 1), &current);
        let k = format!("Series map {}", i + 1);
        out.extend([
            vec![k.clone(), name.clone()],
            vec![format!("{} caps", k), name.to_uppercase()],
            vec![format!("{} picture", k), art_url(&base, &name)],
            vec![format!("{} score", k), if !s0.is_empty() && !s1.is_empty() { format!("{} - {}", s0, s1) } else { String::new() }],
            vec![format!("{} score left", k), s0],
            vec![format!("{} score right", k), s1],
            vec![format!("{} winner", k), tget(team, "short")],
            vec![format!("{} winner name", k), tget(team, "name")],
            vec![format!("{} winner logo", k), tget(team, "logo")],
            vec![format!("{} won", k), if won.is_empty() { String::new() } else { "1".into() }],
            vec![format!("{} next", k), if nxt { "1".into() } else { String::new() }],
            vec![
                format!("{} label", k),
                if !won.is_empty() {
                    format!("{} WIN", tget(team, "short")).trim().to_string()
                } else if nxt {
                    "NEXT".into()
                } else {
                    String::new()
                },
            ],
        ]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn veto_rows() {
        let mb = clean(&json!({"bo3": [{"action": "ban", "team": "left", "map": "Ascent!"}, {"action": "pick", "team": "right", "map": "Bind", "side": "attack", "side_team": "left"},
                                        {"action": "decider", "map": "Haven"}], "series": [{"name": "Bind", "winner": "right", "score": {"left": 11, "right": "13"}}]})).unwrap();
        assert_eq!(mb["bo3"][0]["map"], "Ascent");
        let gl = crate::globalcfg::clean(&json!({"left": {"name": "SCC", "short": "SCC"}, "right": {"name": "GMU", "short": "GMU"}}));
        let r = rows(Some(&json!({"map_bans": mb, "base": "http://x"})), &gl);
        let d: std::collections::HashMap<_, _> = r.iter().map(|x| (x[0].clone(), x[1].clone())).collect();
        assert_eq!(d["Step 1 label"], "BAN SCC");
        assert_eq!(d["Pick 1 label"], "GMU PICK");
        assert_eq!(d["Pick 1 side team"], "SCC");
        assert_eq!(d["Decider label"], "DECIDER");
        assert_eq!(d["Series map 1 score"], "11 - 13");
        assert_eq!(d["Series map 1 label"], "GMU WIN");
        assert_eq!(d["Series map 2 next"], "");
        assert_eq!(d["Map 2 picture"], "http://x/map-art/Haven");
    }
}
