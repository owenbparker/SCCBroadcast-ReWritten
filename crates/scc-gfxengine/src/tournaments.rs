//! Port of apps/gfxengine/gfxengine/tournaments.py: the saved tournaments,
//! each event's own brackets, standings, schedule, logo and event name, kept
//! in the workspace (project.json "tournaments").

use crate::error::{val, R};
use crate::py::{self, g, or_str};
use crate::{results, schedule, standings, tournament};
use regex::Regex;
use scc_core::pyjson::py_str;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::LazyLock;

pub const KEYS: [&str; 7] = ["event", "tournament_logo", "tournament_logo_wide", "tournament", "standings", "schedule", "results"];
pub const MAX: usize = 100;

static NON_SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());
static TID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,60}$").unwrap());

fn slug(name: &str, taken: &HashSet<String>) -> String {
    let low = name.to_lowercase();
    let s = NON_SLUG.replace_all(&low, "-");
    let mut base = py::cut(s.trim_matches('-'), 40);
    if base.is_empty() {
        base = "tournament".into();
    }
    let (mut tid, mut n) = (base.clone(), 2);
    while taken.contains(&tid) {
        tid = format!("{}-{}", base, n);
        n += 1;
    }
    tid
}

pub fn blank_data(name: &str) -> Value {
    json!({"event": name, "tournament_logo": "", "tournament_logo_wide": "", "tournament": tournament::default(),
           "standings": standings::default(), "schedule": schedule::default(), "results": results::default()})
}

/// The tournament's part of a (clean) Global.
pub fn data_of(gl: &Value) -> Value {
    let mut m = Map::new();
    for k in KEYS {
        m.insert(k.into(), gl.get(k).cloned().unwrap_or(Value::Null));
    }
    Value::Object(m)
}

fn clean_data(d: &Value, name: &str) -> Value {
    let event = match d.get("event") {
        Some(v) if !v.is_null() => py_str(v),
        _ => name.to_string(),
    };
    json!({"event": py::cut(&event, 200),
           "tournament_logo": py::cut(&or_str(g(d, "tournament_logo")), 300),
           "tournament_logo_wide": py::cut(&or_str(g(d, "tournament_logo_wide")), 300),
           "tournament": tournament::clean(g(d, "tournament")),
           "standings": standings::clean(g(d, "standings")),
           "schedule": schedule::clean(g(d, "schedule")),
           "results": results::clean(g(d, "results"))})
}

/// The saved tournaments, with at least one (made from Global) and a valid active one.
pub fn clean(t: &Value, gl: &Value) -> Value {
    let mut out: Vec<Value> = Vec::new();
    let mut taken = HashSet::new();
    for x in py::list(g(t, "list")).iter().take(MAX) {
        if !x.is_object() {
            continue;
        }
        let mut name = py::clean_str(g(x, "name"), 80);
        if name.is_empty() {
            name = "Tournament".into();
        }
        let mut tid = or_str(g(x, "id"));
        if !TID.is_match(&tid) || taken.contains(&tid) {
            tid = slug(&name, &taken);
        }
        taken.insert(tid.clone());
        let up = g(x, "updated");
        let updated = if py::truthy(up) { py::pyfloat(up).unwrap_or(0.0) } else { 0.0 };
        out.push(json!({"id": tid, "name": name, "updated": updated, "data": clean_data(g(x, "data"), &name)}));
    }
    if out.is_empty() {
        let mut name = py::cut(or_str(g(gl, "event")).trim(), 80);
        if name.is_empty() {
            name = "My tournament".into();
        }
        out.push(json!({"id": slug(&name, &HashSet::new()), "name": name, "updated": scc_core::util::now(), "data": data_of(gl)}));
    }
    let want = g(t, "active");
    let active = if out.iter().any(|x| &x["id"] == want) { want.clone() } else { out[0]["id"].clone() };
    json!({"active": active, "list": out})
}

pub fn find<'a>(t: &'a Value, tid: &str) -> Option<&'a Value> {
    py::list(&t["list"]).iter().find(|x| x["id"] == tid)
}

fn find_mut<'a>(t: &'a mut Value, tid: &str) -> Option<&'a mut Value> {
    t.get_mut("list")?.as_array_mut()?.iter_mut().find(|x| x["id"] == tid)
}

pub fn active(t: &Value) -> Option<&Value> {
    find(t, t["active"].as_str().unwrap_or(""))
}

/// The open tournament's name, straight from project.json.
pub fn active_name(raw: &Value) -> String {
    for x in py::list(g(raw, "list")) {
        if x.is_object() && x.get("id") == Some(g(raw, "active")) && raw.get("active").is_some() {
            return py::cut(&or_str(g(x, "name")), 80);
        }
    }
    // (x.get("id") == raw.get("active"): None == None when both are missing)
    if raw.get("active").is_none() {
        for x in py::list(g(raw, "list")) {
            if x.is_object() && x.get("id").is_none() {
                return py::cut(&or_str(g(x, "name")), 80);
            }
        }
    }
    String::new()
}

/// Global changed: the active tournament keeps its copy. True if it changed.
pub fn sync(t: &mut Value, gl: &Value) -> bool {
    let tid = t["active"].as_str().unwrap_or("").to_string();
    let new = data_of(gl);
    let Some(cur) = find_mut(t, &tid) else { return false };
    if py::py_eq(&cur["data"], &new) {
        return false;
    }
    cur["data"] = new;
    cur["updated"] = json!(scc_core::util::now());
    true
}

pub fn add(t: &mut Value, name: &str, data: &Value) -> R<Value> {
    let n = py::list(&t["list"]).len();
    if n >= MAX {
        return Err(val(format!("{} tournaments at most: delete one first", MAX)));
    }
    let mut name = py::cut(name.trim(), 80);
    if name.is_empty() {
        name = "New tournament".into();
    }
    let taken: HashSet<String> = py::list(&t["list"]).iter().map(|y| py_str(&y["id"])).collect();
    let x = json!({"id": slug(&name, &taken), "name": name, "updated": scc_core::util::now(), "data": clean_data(data, &name)});
    if let Some(a) = t["list"].as_array_mut() {
        a.push(x.clone());
    }
    Ok(x)
}

/// For the dropdowns: each tournament's name, logo and what it has.
pub fn summary(t: &Value) -> Value {
    let mut out = Vec::new();
    for x in py::list(&t["list"]) {
        let d = &x["data"];
        let top = &d["tournament"]["top"];
        let size = top["size"].as_i64().unwrap_or(0).max(0) as usize;
        let sq = or_str(&d["tournament_logo"]);
        let wide = or_str(&d["tournament_logo_wide"]);
        out.push(json!({
            "id": x["id"], "name": x["name"], "logo": if sq.is_empty() { wide.clone() } else { sq.clone() },
            "logo_square": d["tournament_logo"], "logo_wide": d["tournament_logo_wide"], "event": d["event"],
            "updated": x["updated"],
            "teams": py::list(&top["teams"]).iter().take(size).filter(|n| py::truthy(n)).count(),
            "standings": py::list(&d["standings"]["teams"]).iter().filter(|s| py::truthy(&s["name"])).count(),
            "matches": py::list(g(&d["schedule"], "matches")).len(),
        }));
    }
    json!({"active": t["active"], "tournaments": out})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_from_global_and_added() {
        let gl = crate::globalcfg::clean(&json!({"event": "NACE Fall"}));
        let mut t = clean(&json!({}), &gl);
        assert_eq!(t["active"], "nace-fall");
        assert!(!sync(&mut t, &gl));
        let x = add(&mut t, "NACE Fall", &json!({})).unwrap();
        assert_eq!(x["id"], "nace-fall-2");
        assert_eq!(x["data"]["event"], "NACE Fall");
        let s = summary(&t);
        assert_eq!(s["tournaments"].as_array().unwrap().len(), 2);
        assert_eq!(active_name(&t), "NACE Fall");
        let mut gl2 = gl.clone();
        gl2["event"] = json!("Other");
        assert!(sync(&mut t, &gl2));
    }
}
