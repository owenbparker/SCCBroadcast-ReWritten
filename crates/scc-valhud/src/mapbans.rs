//! Port of apps/valhud/valhud/mapbans.py: map bans: the veto for a best of
//! one and a best of three, in the official VCT order, and what the map bans
//! graphics (/map-bans?bo=1 or ?bo=3) show.
//!
//! The control panel keeps it in config["map_bans"]: pool (the maps that
//! can be banned or picked), team_a ("left" / "right": who bans first), bo1
//! and bo3 ({"steps": [{"map", "side"} x 7]}).
//!
//! Map art: a portrait made for the graphic (web/mapbans/maps), the map's
//! splash art (downloaded once from valorant-api.com, kept in maps/ in the
//! data folder), or the HUD's own map picture.

use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::util::{get, now};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const ALL_MAPS: [&str; 13] =
    ["Abyss", "Ascent", "Bind", "Breeze", "Corrode", "Fracture", "Haven", "Icebox", "Lotus", "Pearl", "Split", "Summit", "Sunset"];
/// The VCT / Competitive pool since patch 13.08 (October 2026).
pub const VCT_POOL: [&str; 7] = ["Abyss", "Bind", "Corrode", "Haven", "Lotus", "Summit", "Sunset"];

pub const API: &str = "https://valorant-api.com/v1/maps";

/// The official VCT veto: (action, whose turn).
fn order(form: &str) -> [(&'static str, Option<&'static str>); 7] {
    if form == "bo1" {
        [("ban", Some("A")), ("ban", Some("B")), ("ban", Some("A")), ("ban", Some("B")), ("ban", Some("A")), ("ban", Some("B")), ("decider", None)]
    } else {
        [("ban", Some("A")), ("ban", Some("B")), ("pick", Some("A")), ("pick", Some("B")), ("ban", Some("A")), ("ban", Some("B")), ("decider", None)]
    }
}

/// `fmt(bo)`: "bo1" or "bo3".
pub fn fmt(bo: &Value) -> &'static str {
    let t = scc_core::pyjson::py_str(bo).to_lowercase();
    let t = t.trim_start_matches(['b', 'o']);
    if t == "1" {
        "bo1"
    } else {
        "bo3"
    }
}

fn mb(cfg: &Value) -> &Value {
    get(cfg, "map_bans")
}

/// `settings(cfg)`: (pool, team_a).
pub fn settings(cfg: &Value) -> (Vec<&'static str>, &'static str) {
    let p = get(mb(cfg), "pool");
    let chosen: Vec<String> = match p.as_array().filter(|a| !a.is_empty()) {
        Some(a) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        None if scc_core::pyjson::truthy(p) => match p {
            Value::String(s) => s.chars().map(|c| c.to_string()).collect(),
            Value::Object(o) => o.keys().cloned().collect(),
            _ => vec![],
        },
        None => VCT_POOL.iter().map(|s| s.to_string()).collect(),
    };
    let pool = ALL_MAPS.iter().copied().filter(|m| chosen.iter().any(|c| c == m)).collect();
    let team_a = if get(mb(cfg), "team_a") == "right" { "right" } else { "left" };
    (pool, team_a)
}

/// `steps(cfg, bo)`: the veto's 7 steps, filled in.
pub fn steps(cfg: &Value, bo: &str) -> Vec<Value> {
    let form = fmt(&json!(bo));
    let (pool, team_a) = settings(cfg);
    let team_b = if team_a == "left" { "right" } else { "left" };
    let who = |t: &str| if t == "A" { team_a } else { team_b };
    let empty = vec![];
    let saved = get(get(mb(cfg), form), "steps").as_array().unwrap_or(&empty);
    let mut out: Vec<Value> = Vec::new();
    for (i, (action, turn)) in order(form).iter().enumerate() {
        let blank = json!({});
        let s = saved.get(i).filter(|x| x.is_object()).unwrap_or(&blank);
        let team = turn.map(who);
        let chooser = if *action == "decider" {
            Some(team_a)
        } else if *action == "pick" {
            Some(who(if *turn == Some("A") { "B" } else { "A" }))
        } else {
            None
        };
        let side = get(s, "side").as_str().filter(|x| matches!(*x, "attack" | "defence")).unwrap_or("");
        let map = get(s, "map").as_str().filter(|m| ALL_MAPS.contains(m)).unwrap_or("");
        out.push(json!({"n": i + 1, "action": action, "team": team, "map": map,
                        "side_team": chooser, "side": if chooser.is_some() { side } else { "" }}));
    }
    if get(&out[6], "map") == "" {
        let used: Vec<String> = out[..6].iter().map(|s| scc_core::util::s(get(s, "map"))).collect();
        let left: Vec<&str> = pool.iter().copied().filter(|m| !used.iter().any(|u| u == m)).collect();
        if left.len() == 1 {
            out[6]["map"] = json!(left[0]);
            out[6]["auto"] = json!(true);
        }
    }
    out
}

/// `view(cfg, bo)`: what the graphic shows.
pub fn view(cfg: &Value, bo: &Value) -> Value {
    let form = fmt(bo);
    let mut teams = serde_json::Map::new();
    for side in ["left", "right"] {
        let t = get(cfg, side);
        teams.insert(side.into(), json!({"name": get(t, "name"), "tricode": get(t, "tricode"), "logo": get(t, "logo"), "color": get(t, "color")}));
    }
    let mut slots = steps(cfg, form);
    for s in slots.iter_mut() {
        let m = scc_core::util::s(get(s, "map"));
        s["art"] = json!(if m.is_empty() { String::new() } else { format!("/map-art/{}", m) });
    }
    json!({"format": form, "teams": teams, "steps": slots, "team_a": settings(cfg).1})
}

// --- map art ------------------------------------------------------------------

/// Finds each map's picture; fetches splash art it doesn't have, in the
/// background, once.
pub struct MapArt {
    portrait_dir: PathBuf,
    splash_dir: PathBuf,
    hud_map_dir: PathBuf,
    state: Mutex<(bool, f64)>,
    log: Arc<Log>,
    /// The download (tests replace it): url -> bytes.
    pub fetch: Box<dyn Fn(&str, f64) -> Result<Vec<u8>, String> + Send + Sync>,
}

impl MapArt {
    pub fn new(web: &Path, data: &Path, log: Arc<Log>) -> Arc<MapArt> {
        Arc::new(MapArt {
            portrait_dir: web.join("mapbans").join("maps"),
            splash_dir: data.join("maps"),
            hud_map_dir: web.join("hud").join("Resources").join("Maps"),
            state: Mutex::new((false, 0.0)),
            log,
            fetch: Box::new(|url, timeout| crate::net::get_bytes(url, timeout, false)),
        })
    }

    pub fn path(self: &Arc<Self>, name: &str) -> Option<PathBuf> {
        let low = name.to_lowercase();
        let name = ALL_MAPS.iter().find(|m| m.to_lowercase() == low)?;
        self.fetch_missing();
        let dirs: [(&PathBuf, &[&str]); 3] =
            [(&self.portrait_dir, &[".png", ".jpg"]), (&self.splash_dir, &[".png", ".jpg"]), (&self.hud_map_dir, &[".png"])];
        for (folder, exts) in dirs {
            for ext in exts {
                let p = folder.join(format!("{}{}", name, ext));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        None
    }

    pub fn missing(&self) -> Vec<&'static str> {
        let have = |folder: &Path, m: &str| [".png", ".jpg"].iter().any(|e| folder.join(format!("{}{}", m, e)).is_file());
        ALL_MAPS.iter().copied().filter(|m| !have(&self.portrait_dir, m) && !have(&self.splash_dir, m)).collect()
    }

    /// No downloads for the next 10 minutes (the tests' `fetch_missing = lambda: None`).
    pub fn hold_downloads(&self) {
        self.state.lock().1 = now();
    }

    /// Downloads the splash art of the maps without a portrait (not more
    /// than once every 10 minutes; offline is fine).
    pub fn fetch_missing(self: &Arc<Self>) {
        {
            let mut st = self.state.lock();
            if st.0 || now() - st.1 < 600.0 || self.missing().is_empty() {
                return;
            }
            *st = (true, now());
        }
        let me = self.clone();
        let _ = std::thread::Builder::new().name("val-map-art".into()).spawn(move || me.fetch_now());
    }

    fn fetch_now(&self) {
        let r = (|| -> Result<Vec<String>, String> {
            let body = (self.fetch)(API, 10.0)?;
            let v = scc_core::pyjson::loads(&String::from_utf8_lossy(&body)).map_err(|e| e.to_string())?;
            let data = get(&v, "data").as_array().cloned().unwrap_or_default();
            std::fs::create_dir_all(&self.splash_dir).map_err(|e| e.to_string())?;
            let mut got = Vec::new();
            for m in self.missing() {
                let hit = data.iter().find(|d| {
                    scc_core::util::s(get(d, "displayName")).to_lowercase() == m.to_lowercase() && scc_core::pyjson::truthy(get(d, "splash"))
                });
                let Some(hit) = hit else { continue };
                let blob = (self.fetch)(&scc_core::util::s(get(hit, "splash")), 20.0)?;
                let ext = if blob.starts_with(&[0xff, 0xd8, 0xff]) { ".jpg" } else { ".png" };
                let tmp = self.splash_dir.join(format!("{}{}.tmp", m, ext));
                std::fs::write(&tmp, &blob).map_err(|e| e.to_string())?;
                std::fs::rename(&tmp, self.splash_dir.join(format!("{}{}", m, ext))).map_err(|e| e.to_string())?;
                got.push(m.to_string());
            }
            Ok(got)
        })();
        match r {
            Ok(got) if !got.is_empty() => self.log.info(format!("Map bans: downloaded the art for {}", got.join(", "))),
            Ok(_) => {}
            Err(e) => self.log.warn(format!("Map bans: couldn't download map art ({}); using the HUD's own pictures", e)),
        }
        self.state.lock().0 = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decider_is_the_last_map_left() {
        let cfg = json!({"map_bans": {"pool": ["Abyss", "Bind", "Corrode", "Haven", "Lotus", "Summit", "Sunset"], "team_a": "right",
            "bo1": {"steps": [{"map": "Abyss"}, {"map": "Bind"}, {"map": "Corrode"}, {"map": "Haven"}, {"map": "Lotus"}, {"map": "Summit"}]}}});
        let s = steps(&cfg, "bo1");
        assert_eq!(s[6]["map"], "Sunset");
        assert_eq!(s[6]["auto"], true);
        assert_eq!(s[0]["team"], "right");
        assert_eq!(s[6]["side_team"], "right");
    }
}
