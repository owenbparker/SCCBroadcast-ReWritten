//! Port of apps/lolhud/lolhud/profiles.py: HUD profiles: each is a folder
//! with a profile.json listing what to draw.
//!
//! Built-in profiles ship in web/profiles/<id>/; imported ones (from a PSD)
//! live in profiles/<id>/ next to the app and can be deleted. Both are
//! served at /profiles/<id>/... for the overlay.

use crate::config::Dirs;
use parking_lot::Mutex;
use regex::Regex;
use scc_core::pyjson::truthy;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

pub const DEFAULT_PROFILE: &str = "scc-2026";

/// bumped when profiles change, so open overlays reload
static VERSION: AtomicU64 = AtomicU64::new(0);

pub fn version() -> u64 {
    VERSION.load(Ordering::SeqCst)
}

pub fn changed() {
    VERSION.fetch_add(1, Ordering::SeqCst);
}

/// `BUILTIN_DIR`: web/profiles.
pub fn builtin_dir(dirs: &Dirs) -> PathBuf {
    dirs.web.join("profiles")
}

fn sorted_names(root: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(root)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn folders(dirs: &Dirs) -> Vec<(String, bool, PathBuf)> {
    let mut out = Vec::new();
    for (builtin, root) in [(true, builtin_dir(dirs)), (false, dirs.profiles())] {
        if root.is_dir() {
            for pid in sorted_names(&root) {
                let p = root.join(&pid);
                if p.join("profile.json").is_file() {
                    out.push((pid, builtin, p));
                }
            }
        }
    }
    out
}

fn id_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9-]*$").unwrap())
}

/// `folder(pid)`: the profile's folder (imported ones take precedence), or None.
pub fn folder(dirs: &Dirs, pid: &str) -> Option<PathBuf> {
    if !id_re().is_match(pid) {
        return None;
    }
    [dirs.profiles().join(pid), builtin_dir(dirs).join(pid)].into_iter().find(|c| c.join("profile.json").is_file())
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    scc_core::pyjson::loads(&text).map_err(|e| e.to_string())
}

/// `load(pid)`: the profile.json, or None (an error when it's unreadable).
pub fn load(dirs: &Dirs, pid: &str) -> Result<Option<Value>, String> {
    match folder(dirs, pid) {
        None => Ok(None),
        Some(p) => read_json(&p.join("profile.json")).map(Some),
    }
}

/// `save(pid, data)`.
pub fn save(dirs: &Dirs, pid: &str, data: &Value) -> std::io::Result<()> {
    let path = dirs.profiles().join(pid);
    std::fs::create_dir_all(&path)?;
    std::fs::write(path.join("profile.json"), scc_core::pyjson::dumps_indent(data, 2))?;
    changed();
    Ok(())
}

/// `listing()`.
pub fn listing(dirs: &Dirs) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (pid, builtin, path) in folders(dirs) {
        if seen.contains(&pid) {
            continue;
        }
        seen.insert(pid.clone());
        let Ok(data) = read_json(&path.join("profile.json")) else { continue };
        let video = data
            .get("elements")
            .and_then(Value::as_array)
            .map(|a| a.iter().any(|e| e.get("type").and_then(Value::as_str) == Some("video")))
            .unwrap_or(false);
        out.push(json!({"id": pid, "name": data.get("name").cloned().unwrap_or(json!(pid)), "builtin": builtin,
                        "background_video": video,
                        "missing_fonts": data.get("missing_fonts").cloned().unwrap_or(json!([])),
                        "report": data.get("import_report").cloned().unwrap_or(Value::Null)}));
    }
    out
}

/// `new_id(name)`.
pub fn new_id(dirs: &Dirs, name: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"[^a-z0-9]+").unwrap());
    let low = if name.is_empty() { "hud".to_string() } else { name.to_lowercase() };
    let slug = re.replace_all(&low, "-").trim_matches('-').to_string();
    let slug = if slug.is_empty() { "hud".to_string() } else { slug };
    let (mut pid, mut n) = (slug.clone(), 2);
    while folder(dirs, &pid).is_some() {
        pid = format!("{}-{}", slug, n);
        n += 1;
    }
    pid
}

/// `delete(pid)`.
pub fn delete(dirs: &Dirs, pid: &str) -> Result<(), String> {
    let path = dirs.profiles().join(pid);
    if folder(dirs, pid).is_none() || !path.is_dir() {
        return Err("Built-in profiles can't be deleted".into());
    }
    std::fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
    changed();
    Ok(())
}

static FONTS: Mutex<Option<((String, u64), Value)>> = Mutex::new(None);

/// `hud_fonts(pid)`: the HUD's fonts, for other overlays (the draft) to
/// match it: the profile's font faces (src as URLs), and the font of the
/// kills ("kill") and of the team short names ("short") as {family, weight,
/// italic}.
pub fn hud_fonts(dirs: &Dirs, pid: &Value) -> Value {
    let pid_s = match pid {
        Value::String(s) => s.clone(),
        _ => String::new(),
    };
    let key = (pid_s.clone(), version());
    if let Some((k, v)) = &*FONTS.lock() {
        if *k == key {
            return v.clone();
        }
    }
    let data = match load(dirs, &pid_s) {
        Ok(Some(d)) if truthy(&d) => Ok(d),
        Ok(_) => load(dirs, DEFAULT_PROFILE).map(|d| d.filter(truthy).unwrap_or(json!({}))),
        Err(e) => Err(e),
    }
    .unwrap_or(json!({}));
    let pid_used = if folder(dirs, &pid_s).is_some() { pid_s.clone() } else { DEFAULT_PROFILE.to_string() };
    let fonts = data.get("fonts").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let faces: Vec<Value> = match &fonts {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o
            .iter()
            .map(|(k, v)| {
                let mut m = Map::new();
                m.insert("family".into(), json!(k));
                if let Some(vo) = v.as_object() {
                    for (a, b) in vo {
                        m.insert(a.clone(), b.clone());
                    }
                }
                Value::Object(m)
            })
            .collect(),
        _ => vec![],
    };
    let faces: Vec<Value> = faces
        .into_iter()
        .filter(|f| f.get("src").map(truthy).unwrap_or(false))
        .map(|mut f| {
            let src = scc_core::pyjson::py_str(&f["src"]);
            let new = if src.starts_with('/') { src } else { format!("/profiles/{}/{}", pid_used, src) };
            f["src"] = json!(new);
            f
        })
        .collect();
    let font_of = |fields: [&str; 2], fallback: Value| -> Value {
        for e in data.get("elements").and_then(Value::as_array).into_iter().flatten() {
            let field = e.get("field").and_then(Value::as_str).unwrap_or("");
            if e.get("type").and_then(Value::as_str) == Some("text")
                && fields.contains(&field)
                && e.get("font").map(truthy).unwrap_or(false)
            {
                let weight = e.get("weight").filter(|w| truthy(w)).cloned().unwrap_or(json!(400));
                return json!({"family": e["font"], "weight": weight, "italic": e.get("italic").map(truthy).unwrap_or(false)});
            }
        }
        fallback
    };
    let out = json!({
        "faces": faces,
        "kill": font_of(["KILLS LEFT", "KILLS RIGHT"], json!({"family": "Inter", "weight": 700, "italic": false})),
        "short": font_of(["TRI-CODE LEFT", "TRI-CODE RIGHT"], json!({"family": "Heathergreen", "weight": 400, "italic": false})),
    });
    *FONTS.lock() = Some((key, out.clone()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs() -> (tempfile::TempDir, Dirs) {
        let d = tempfile::tempdir().unwrap();
        let dirs = Dirs::new(d.path().to_path_buf(), crate::config::web_dir());
        (d, dirs)
    }

    fn listed(dirs: &Dirs) -> Map<String, Value> {
        listing(dirs).into_iter().map(|p| (p["id"].as_str().unwrap().to_string(), p)).collect()
    }

    // (test_hud.py ProfileTests)
    #[test]
    fn builtin_scc_profile() {
        let (_d, dirs) = dirs();
        let l = listed(&dirs);
        assert_eq!(l["scc-2026"]["name"], "SCC 2026");
        let p = load(&dirs, "scc-2026").unwrap().unwrap();
        let fields: Vec<&str> =
            p["elements"].as_array().unwrap().iter().filter(|e| e["type"] == "text").filter_map(|e| e["field"].as_str()).collect();
        for f in ["KILLS LEFT", "GOLD RIGHT", "TIMER", "DRAGONS LEFT", "HERALDS RIGHT"] {
            assert!(fields.contains(&f), "{}", f);
        }
        // Every image the profile uses exists.
        for e in p["elements"].as_array().unwrap() {
            if let Some(src) = e.get("src").and_then(Value::as_str) {
                assert!(dirs.web_file(src.trim_start_matches('/')).is_some(), "{}", src);
            }
        }
    }

    #[test]
    fn dynamic_and_static_scc() {
        let (_d, dirs) = dirs();
        let l = listed(&dirs);
        assert_eq!(l["scc-2026"]["name"], "SCC 2026");
        assert!(truthy(&l["scc-2026"]["background_video"]));
        assert_eq!(l["scc-2026-static"]["name"], "SCC 2026 - Static");
        assert!(!truthy(&l["scc-2026-static"]["background_video"]));
        let p = load(&dirs, "scc-2026").unwrap().unwrap();
        let dynamic = p["elements"].as_array().unwrap();
        let kinds: Vec<&str> = dynamic.iter().map(|e| e["type"].as_str().unwrap_or("")).collect();
        // The video sits above the bar background and below the panels and icons.
        let at = |k: &str| kinds.iter().position(|x| *x == k).unwrap();
        assert!(at("video") < at("team-panel"));
        assert!(dynamic.iter().any(|e| e.get("hideWithVideo").map(truthy).unwrap_or(false)));
    }

    #[test]
    fn profile_ids_are_safe() {
        let (_d, dirs) = dirs();
        assert!(folder(&dirs, "../../etc").is_none());
        assert!(folder(&dirs, "SCC 2026").is_none());
    }
}
