//! Port of apps/gfxengine/gfxengine/pack.py: the SCC graphics that come with
//! the engine (starter/), and keeping a workspace's copies of them up to
//! date (an untouched copy of an older version gets the new one; a changed
//! one is left alone).

use crate::project::{copy_animations, new_id, Workspace};
use crate::py::{self, g, list};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};
use std::path::Path;

/// A copy of v with every object's keys sorted (json.dumps(sort_keys=True)).
pub fn sorted_keys(v: &Value) -> Value {
    match v {
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            let mut m = Map::new();
            for k in keys {
                m.insert(k.clone(), sorted_keys(&o[k]));
            }
            Value::Object(m)
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted_keys).collect()),
        other => other.clone(),
    }
}

/// What a graphic looks like (everything but its id).
pub fn signature(comp: &Value) -> String {
    use sha1::Digest;
    let mut body = Map::new();
    if let Some(o) = comp.as_object() {
        for (k, v) in o {
            if k != "id" {
                body.insert(k.clone(), v.clone());
            }
        }
    }
    let text = scc_core::pyjson::dumps(&sorted_keys(&Value::Object(body)));
    hex::encode(sha1::Sha1::digest(text.as_bytes()))[..16].to_string()
}

pub fn read(starter: &Path) -> Value {
    std::fs::read_to_string(starter.join("project.json"))
        .ok()
        .and_then(|t| scc_core::pyjson::loads(&t).ok())
        .unwrap_or_else(|| json!({}))
}

/// The files a graphic from the pack uses, into the workspace (if not there).
pub fn copy_files(comp: &Value, starter: &Path, ws: &Workspace) {
    let mut used = BTreeSet::new();
    crate::export::walk_assets(comp, &mut used);
    for rel in used {
        let src = starter.join(&rel);
        if let Some(dest) = ws.asset_path(&rel) {
            if src.is_file() && !dest.exists() {
                if let Some(p) = dest.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                let _ = crate::util::copy2(&src, &dest);
            }
        }
    }
}

pub const LOOP_TINT: &str = "{{Global!BG loop colour}}";

fn text_colour(c: &str) -> Option<&'static str> {
    match c {
        "#ffffff" => Some("{{Global!Text primary}}"),
        "#ffc52a" | "#eda81f" => Some("{{Global!Text secondary}}"),
        _ => None,
    }
}

fn num(l: &Value, k: &str) -> f64 {
    l.get(k).map(py::f64_of).unwrap_or(0.0)
}

/// A graphic's text in the design's white or gold follows Global's text
/// colours, and the full-screen picture under a tinted loop takes its colour.
pub fn link_colours(comp: &mut Value) -> bool {
    let mut changed = false;
    let Some(layers) = comp.get_mut("layers").and_then(Value::as_array_mut) else { return false };
    for i in 0..layers.len() {
        let l = &layers[i];
        if g(l, "type") == "text" {
            let c = py::or_str(g(l, "color")).trim().to_lowercase();
            if let Some(to) = text_colour(&c) {
                layers[i]["color"] = json!(to);
                changed = true;
            }
        } else if g(l, "type") == "video" && g(l, "tint") == LOOP_TINT && i > 0 {
            let under = &layers[i - 1];
            if g(under, "type") == "image"
                && !py::truthy(g(under, "tint"))
                && !py::truthy(g(under, "recolor"))
                && num(under, "x") <= 0.0
                && num(under, "y") <= 0.0
                && num(under, "x") + num(under, "w") >= 1920.0
                && num(under, "y") + num(under, "h") >= 1080.0
            {
                layers[i - 1]["tint"] = json!(LOOP_TINT);
                changed = true;
            }
        }
    }
    changed
}

fn team_bar(src: &str) -> Option<&'static str> {
    Some(match src {
        "assets/Team stats/Rectangle 4.png" | "assets/Team stats/Rectangle 5 copy.png" | "assets/Team stats/Rectangle 3 copy 10.png" => {
            "{{Global!Left color}}"
        }
        "assets/Team stats/Rectangle 4 copy.png" | "assets/Team stats/Rectangle 5 copy 2.png" | "assets/Team stats/Rectangle 3 copy 11.png" => {
            "{{Global!Right color}}"
        }
        "assets/Team stats/Line 1.png" => "#ffffff",
        _ => return None,
    })
}

/// The Team stats bars follow the teams' colours.
pub fn link_team_bars(comp: &mut Value) -> bool {
    let mut changed = false;
    if let Some(layers) = comp.get_mut("layers").and_then(Value::as_array_mut) {
        for l in layers.iter_mut() {
            let src = py::or_str(g(l, "src"));
            if let Some(to) = team_bar(&src) {
                if g(l, "type") == "image" && !py::truthy(g(l, "recolor")) && !py::truthy(g(l, "tint")) {
                    l["recolor"] = json!(to);
                    changed = true;
                }
            }
        }
    }
    changed
}

fn name_of(c: &Value) -> String {
    py::str_or_blank(g(c, "name"))
}

/// Brings the workspace's untouched SCC graphics up to date. Returns their names.
pub fn upgrade(ws: &Workspace, starter: Option<&Path>) -> Vec<String> {
    let project = starter.map(read).unwrap_or_else(|| json!({}));
    let history = g(&project, "pack_history").clone();
    let mut done: Vec<String> = vec![];
    let mut changed_any = false;
    let _l = ws.hold();
    if py::truthy(&history) {
        let starter = starter.unwrap();
        let latest: Vec<&Value> = list(g(&project, "compositions")).iter().collect();
        let latest_of = |n: &str| latest.iter().rev().find(|c| name_of(c) == n).copied();
        let in_history = |c: &Value| list(g(&history, &name_of(c))).iter().any(|s| s == signature(c).as_str());
        let mut d = ws.with(|d| d.clone());
        if !d["compositions"].is_array() {
            d["compositions"] = json!([]);
        }
        let mut comps: Vec<Value> = list(&d["compositions"]).to_vec();
        let seen0: Vec<Value> = list(g(&d, "pack_seen")).to_vec();
        let mut seen = seen0.clone();
        let from_pack = comps.iter().any(|c| latest_of(&name_of(c)).is_some() && c.get("name").is_some());
        for name in list(g(&project, "pack_new")) {
            let n = py::pystr(name);
            if seen.contains(name) || latest_of(&n).is_none() {
                continue;
            }
            seen.push(name.clone());
            if from_pack && !comps.iter().any(|c| g(c, "name") == name) {
                let mut fresh = latest_of(&n).unwrap().clone();
                fresh["id"] = json!(new_id("c"));
                copy_files(&fresh, starter, ws);
                let like = py::or_str(g(&fresh, "animFrom")).trim().to_lowercase();
                let old = comps.iter().find(|c| !like.is_empty() && py::or_str(g(c, "name")).trim().to_lowercase() == like).cloned();
                if let Some(old) = old {
                    if copy_animations(&mut fresh, &old) > 0 {
                        crate::log().info(format!("{}: animations copied from {}", n, name_of(&old)));
                    }
                }
                comps.push(fresh);
                done.push(n);
            }
        }
        if seen != seen0 {
            d["pack_seen"] = Value::Array(seen);
            changed_any = true;
        }
        for c in comps.iter_mut() {
            let n = name_of(c);
            let Some(new) = latest_of(&n) else { continue };
            if !c.get("name").is_some() || !in_history(c) {
                continue;
            }
            if signature(c) == signature(new) {
                continue;
            }
            let mut fresh = new.clone();
            fresh["id"] = c["id"].clone();
            copy_files(&fresh, starter, ws);
            *c = fresh;
            done.push(n);
        }
        // The caster names and handles have their own colour now.
        for c in comps.iter_mut() {
            let n = name_of(c);
            let mut hit = false;
            if let Some(layers) = c.get_mut("layers").and_then(Value::as_array_mut) {
                for l in layers.iter_mut() {
                    if g(l, "type") == "text" && g(l, "color") == "{{Global!Caster secondary}}" {
                        l["color"] = json!("{{Global!Caster text}}");
                        hit = true;
                    }
                }
            }
            if hit && !done.contains(&n) {
                done.push(n);
            }
        }
        // Graphics taken out of the pack: the untouched copies go.
        let removed: HashSet<String> = list(g(&project, "pack_removed")).iter().map(py::pystr).collect();
        let before = comps.len();
        let mut keep = vec![];
        for c in comps {
            if removed.contains(&name_of(&c)) && c.get("name").is_some() && in_history(&c) {
                done.push(name_of(&c));
            } else {
                keep.push(c);
            }
        }
        let comps = keep;
        let _ = before;
        // What the graphics now share, for a workspace that never set it.
        let mut gl = if py::truthy(g(&d, "global")) { d["global"].clone() } else { json!({}) };
        let pg = g(&project, "global");
        let mut changed_global = false;
        if !py::truthy(g(&gl, "sponsors")) && !py::truthy(g(&gl, "sponsor_epoch")) && py::truthy(g(pg, "sponsors")) {
            for sp in list(g(pg, "sponsors")) {
                copy_files(&json!({"src": sp["logo"]}), starter, ws);
            }
            gl["sponsors"] = pg["sponsors"].clone();
            changed_global = true;
        }
        let old_set = ["assets/sponsors/Subway.png", "assets/sponsors/NAC Esports.png"];
        let set_n = pg.get("sponsor_set").map(py::f64_of).unwrap_or(1.0);
        if set_n > 1.0
            && py::truthy(g(&gl, "sponsors"))
            && list(g(&gl, "sponsors")).iter().all(|sp| g(sp, "logo").as_str().is_some_and(|l| old_set.contains(&l)))
        {
            for sp in list(g(pg, "sponsors")) {
                copy_files(&json!({"src": sp["logo"]}), starter, ws);
            }
            gl["sponsors"] = pg["sponsors"].clone();
            gl["sponsor_epoch"] = json!(py::round_n(scc_core::util::now(), 3));
            changed_global = true;
        }
        if gl.get("ticker").is_none() && py::truthy(g(pg, "ticker")) {
            gl["ticker"] = pg["ticker"].clone();
            changed_global = true;
        }
        if gl.get("schedule").is_none() && py::truthy(g(pg, "schedule")) {
            gl["schedule"] = pg["schedule"].clone();
            changed_global = true;
        }
        if changed_global {
            d["global"] = gl;
        }
        d["compositions"] = Value::Array(comps);
        if !done.is_empty() || changed_global || changed_any {
            ws.with_mut(|x| *x = d);
            ws.changed();
        }
    }
    // Text colours from Control, and the backdrop following the loop's colour: once for each workspace.
    let linked = ws.with(|d| py::truthy(g(d, "colours_linked")));
    if !linked {
        let names = ws.with_mut(|d| {
            d["colours_linked"] = json!(1);
            let mut out = vec![];
            if let Some(cs) = d.get_mut("compositions").and_then(Value::as_array_mut) {
                for c in cs.iter_mut() {
                    if link_colours(c) {
                        out.push(name_of(c));
                    }
                }
            }
            out
        });
        for n in names {
            if !done.contains(&n) {
                done.push(n);
            }
        }
        ws.changed();
    }
    // The Team stats bars in the teams' colours: once for each workspace.
    let linked = ws.with(|d| py::truthy(g(d, "team_bars_linked")));
    if !linked {
        let names = ws.with_mut(|d| {
            d["team_bars_linked"] = json!(1);
            let mut out = vec![];
            if let Some(cs) = d.get_mut("compositions").and_then(Value::as_array_mut) {
                for c in cs.iter_mut() {
                    if link_team_bars(c) {
                        out.push(name_of(c));
                    }
                }
            }
            out
        });
        for n in names {
            if !done.contains(&n) {
                done.push(n);
            }
        }
        ws.changed();
    }
    if !done.is_empty() {
        crate::log().info(format!("Brought {} SCC graphic(s) up to date (or took out the ones the pack no longer has)", done.len()));
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signatures_match_python() {
        // (python: hashlib.sha1(json.dumps({"name": "A", "layers": [{"x": 1.5, "b": "é"}]}, sort_keys=True).encode()).hexdigest()[:16])
        let c = json!({"id": "c1", "name": "A", "layers": [{"x": 1.5, "b": "é"}]});
        let text = scc_core::pyjson::dumps(&sorted_keys(&json!({"name": "A", "layers": [{"x": 1.5, "b": "é"}]})));
        assert_eq!(text, r#"{"layers": [{"b": "\u00e9", "x": 1.5}], "name": "A"}"#);
        assert_eq!(signature(&c).len(), 16);
    }
}
