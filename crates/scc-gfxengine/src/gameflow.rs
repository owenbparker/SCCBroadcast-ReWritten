//! Port of apps/gfxengine/gfxengine/gameflow.py: Call of Duty Hardpoint and
//! Hijack's score over time, from the CoD HUD: the "Game flow" data source.
//! The last game is kept (gameflow.json in the workspace) until the next game
//! starts or it's cleared.

use crate::py::{self, g};
use parking_lot::Mutex;
use scc_core::pyjson;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub fn mode_name(m: &str) -> Option<&'static str> {
    match m {
        "hardpoint" => Some("HARDPOINT"),
        "hijack" => Some("HIJACK"),
        _ => None,
    }
}

/// What a HUD sent, checked: {} unless it's a Hardpoint or Hijack game.
fn clean(data: &Value) -> Value {
    match data {
        Value::Object(_) if g(data, "mode").as_str().and_then(mode_name).is_some() => data.clone(),
        _ => json!({}),
    }
}

/// `"" if v is None else str(v)`.
fn s(v: &Value) -> String {
    py::str_or_blank_any(v)
}

pub fn rows(data: &Value) -> Vec<Vec<String>> {
    let empty = json!({});
    let data = if py::truthy(data) { data } else { &empty };
    let mode = py::or_str(g(data, "mode"));
    let mut out = vec![vec!["Field".to_string(), "Value".to_string()]];
    let mut add = |k: &str, v: String| out.push(vec![k.to_string(), v]);
    let mut title = mode_name(&mode).unwrap_or("GAME FLOW").to_string();
    if py::truthy(g(data, "map")) {
        title.push_str(" // ");
        title.push_str(&py::str_any(g(data, "map")).to_uppercase());
    }
    add("Mode", py::title(&mode));
    add("Map", if py::truthy(g(data, "map")) { s(g(data, "map")) } else { String::new() });
    add("Map number", if py::truthy(g(data, "map_no")) { s(g(data, "map_no")) } else { String::new() });
    let has = !mode.is_empty();
    add("Title", if has { title } else { String::new() });
    add(
        "Subtitle",
        if has {
            format!("GAME FLOW / MAP {}", if py::truthy(g(data, "map_no")) { py::str_any(g(data, "map_no")) } else { "1".into() })
        } else {
            String::new()
        },
    );
    add(
        "Panel title",
        match mode.as_str() {
            "hardpoint" => "POINTS PER HILL",
            "hijack" => "POINTS PER HALF",
            _ => "",
        }
        .into(),
    );
    add(
        "Status",
        match g(data, "state").as_str() {
            Some("final") => "FINAL",
            Some("halftime") => "HALFTIME",
            Some("live") => "LIVE",
            _ => "",
        }
        .into(),
    );
    let blank2 = json!(["", ""]);
    let score = if py::truthy(g(data, "score")) { g(data, "score") } else { &blank2 };
    add("Left score", s(&score[0]));
    add("Right score", s(&score[1]));
    let per: &[Value] = if py::truthy(g(data, "per_hill")) { py::list(g(data, "per_hill")) } else { &[] };
    add(
        "Hills",
        if py::truthy(g(data, "hills")) {
            s(g(data, "hills"))
        } else if !per.is_empty() {
            per.len().to_string()
        } else {
            String::new()
        },
    );
    for i in 0..6 {
        let p = per.get(i).unwrap_or(&blank2);
        add(&format!("P{} left", i + 1), s(&p[0]));
        add(&format!("P{} right", i + 1), s(&p[1]));
    }
    let halves: &[Value] = if py::truthy(g(data, "halves")) { py::list(g(data, "halves")) } else { &[] };
    for (i, name) in ["1st half", "2nd half"].iter().enumerate() {
        let h = halves.get(i).filter(|h| py::truthy(h)).unwrap_or(&blank2);
        add(&format!("{} left", name), s(&h[0]));
        add(&format!("{} right", name), s(&h[1]));
    }
    let stats: &[Value] = if py::truthy(g(data, "stats")) { py::list(g(data, "stats")) } else { &[] };
    for (i, side) in ["Left", "Right"].iter().enumerate() {
        let st = stats.get(i).cloned().unwrap_or_else(|| json!({}));
        for k in ["throws", "dunks", "runoff", "avg"] {
            add(&format!("{} {}", side, k), s(g(&st, k)));
        }
    }
    add("Data", if has { pyjson::dumps_compact(data) } else { String::new() });
    out
}

/// The latest Hardpoint / Hijack game flow, kept on disk.
pub struct GameFlow {
    pub path: PathBuf,
    data: Mutex<Value>,
}

impl GameFlow {
    pub fn open(folder: &Path) -> GameFlow {
        let path = folder.join("gameflow.json");
        let log = crate::log();
        let saved = scc_core::safefile::read_json_with(
            &path,
            Some(json!({})),
            &scc_core::safefile::ReadOpts { what: Some("The game flow (gameflow.json)"), log: Some(&log), ..Default::default() },
        )
        .unwrap_or_else(|| json!({}));
        GameFlow { path, data: Mutex::new(clean(&saved)) }
    }

    /// A HUD's game flow; an empty one keeps the last game's. True when it changed.
    pub fn update(&self, data: &Value) -> bool {
        let new = clean(data);
        if !py::truthy(&new) {
            return false;
        }
        let mut d = self.data.lock();
        if py::py_eq(&new, &d) {
            return false;
        }
        *d = new;
        self.save(&d);
        true
    }

    pub fn clear(&self) {
        let mut d = self.data.lock();
        *d = json!({});
        self.save(&d);
    }

    fn save(&self, d: &Value) {
        if !py::truthy(d) {
            if self.path.exists() {
                let _ = std::fs::remove_file(&self.path);
            }
            return;
        }
        let mut v = d.clone();
        v["at"] = json!(scc_core::util::now());
        let _ = scc_core::safefile::write_json(&self.path, &v, false, None);
    }

    pub fn rows(&self) -> Vec<Vec<String>> {
        let d = self.data.lock();
        let mut m = Map::new();
        if let Some(o) = d.as_object() {
            for (k, v) in o {
                if k != "at" {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
        rows(&Value::Object(m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rows_of_a_game() {
        let r = rows(&json!({"mode": "hardpoint", "map": "Reactor", "score": [120, 98], "per_hill": [[60, 40]], "state": "live"}));
        let d: std::collections::HashMap<_, _> = r.iter().map(|x| (x[0].clone(), x[1].clone())).collect();
        assert_eq!(d["Title"], "HARDPOINT // REACTOR");
        assert_eq!(d["Subtitle"], "GAME FLOW / MAP 1");
        assert_eq!(d["Hills"], "1");
        assert_eq!(d["P1 left"], "60");
        assert_eq!(d["P2 left"], "");
        assert_eq!(d["Status"], "LIVE");
        assert_eq!(d["Left throws"], "");
        assert_eq!(rows(&json!({}))[4][1], "");
    }
}
