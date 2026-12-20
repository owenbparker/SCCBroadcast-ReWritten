//! Port of apps/owhud/owhud/heroes.py: Overwatch's heroes (for the Stats
//! page's hero dropdown) and their pictures.
//!
//! The pictures (the heroes' portraits) are downloaded once from the
//! OverFast API (overfast-api.tekrop.fr, Blizzard's own art) into heroes/ in
//! the data folder, in the background; a picture can also be put there by
//! hand, named like "soldier-76.png".

use parking_lot::Mutex;
use scc_core::log::Log;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

/// `ROLES`: the roster, October 2026 (Season 5).
pub const ROLES: [(&str, &[&str]); 3] = [
    (
        "tank",
        &[
            "D.Mon", "D.Va", "Domina", "Doomfist", "Hazard", "Junker Queen", "Mauga", "Orisa", "Ramattra", "Reinhardt", "Roadhog", "Sigma",
            "Winston", "Wrecking Ball", "Zarya",
        ],
    ),
    (
        "damage",
        &[
            "Anran", "Ashe", "Bastion", "Cassidy", "Echo", "Emre", "Freja", "Genji", "Hanzo", "Junkrat", "Mei", "Pharah", "Reaper", "Shion",
            "Sierra", "Sojourn", "Soldier: 76", "Symmetra", "Torbjörn", "Tracer", "Vendetta", "Venture", "Widowmaker",
        ],
    ),
    (
        "support",
        &[
            "Ana", "Baptiste", "Brigitte", "Doctrine", "Illari", "Jetpack Cat", "Juno", "Kiriko", "Lifeweaver", "Lúcio", "Mercy", "Mizuki",
            "Moira", "Sombra", "Wuyang", "Zenyatta",
        ],
    ),
];

pub const API: &str = "https://overfast-api.tekrop.fr/heroes";

/// Every hero, in `ROLE_OF`'s order.
pub fn all() -> impl Iterator<Item = &'static str> {
    ROLES.iter().flat_map(|(_, hs)| hs.iter().copied())
}

/// `ROLE_OF[name]`.
pub fn role_of(name: &str) -> Option<&'static str> {
    ROLES.iter().find(|(_, hs)| hs.contains(&name)).map(|x| x.0)
}

pub fn roles_json() -> Value {
    let mut m = Map::new();
    for (r, hs) in ROLES {
        m.insert(r.into(), json!(hs));
    }
    Value::Object(m)
}

/// `slug(name)`: "Soldier: 76" -> "soldier-76".
pub fn slug(name: &str) -> String {
    let plain: String = name.nfkd().filter(|c| c.is_ascii()).collect();
    let low = plain.to_lowercase();
    let mut out = String::new();
    let mut dash = false;
    for c in low.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c);
        } else {
            dash = true;
        }
    }
    out
}

fn key(name: &str) -> String {
    slug(name).chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

/// `find(name)`: a hero's proper name from any spelling ("soldier 76",
/// "lucio", "dva"), or "".
pub fn find(name: &str) -> &'static str {
    let k = key(name);
    if k.is_empty() {
        return "";
    }
    all().find(|h| key(h) == k).unwrap_or("")
}

/// `find(value)` of a JSON value (`str(value)`; None is "None").
pub fn find_v(v: &Value) -> &'static str {
    find(&scc_core::pyjson::py_str(v))
}

/// `picture(name)`: the hero's picture on disk, or None.
pub fn picture(dir: &Path, name: &str) -> Option<PathBuf> {
    let s = slug(name);
    [".png", ".jpg", ".webp"].iter().map(|e| dir.join(format!("{}{}", s, e))).find(|p| p.is_file())
}

struct PicState {
    busy: bool,
    tried_at: f64,
}

/// `Pictures`: downloads the portraits the HUD doesn't have yet (in the
/// background, not more than once every 10 minutes; offline, the stats show
/// no picture).
pub struct Pictures {
    dir: PathBuf,
    log: Arc<Log>,
    st: Mutex<PicState>,
    /// heroes the API doesn't have a picture of (yet)
    pub missing_online: Mutex<Vec<String>>,
    /// The tests' `fetch_missing = lambda: None`.
    pub disabled: std::sync::atomic::AtomicBool,
}

impl Pictures {
    pub fn new(dir: PathBuf, log: Arc<Log>) -> Arc<Pictures> {
        Arc::new(Pictures {
            dir,
            log,
            st: Mutex::new(PicState { busy: false, tried_at: 0.0 }),
            missing_online: Mutex::new(Vec::new()),
            disabled: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub fn missing(&self) -> Vec<&'static str> {
        all().filter(|h| picture(&self.dir, h).is_none()).collect()
    }

    pub fn fetch_missing(self: &Arc<Self>) {
        if self.disabled.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        {
            let mut st = self.st.lock();
            if st.busy || scc_core::util::now() - st.tried_at < 600.0 || self.missing().is_empty() {
                return;
            }
            st.busy = true;
            st.tried_at = scc_core::util::now();
        }
        let me = self.clone();
        let _ = std::thread::Builder::new().name("ow-hero-pictures".into()).spawn(move || {
            if let Err(e) = me.fetch() {
                me.log.warn(format!("Couldn't download the hero pictures ({}); the stats show the heroes' names", e));
            }
            me.st.lock().busy = false;
        });
    }

    fn get(url: &str, timeout: f64) -> Result<Vec<u8>, String> {
        let headers = vec![("User-Agent".to_string(), "SCC-Overwatch-HUD".to_string())];
        crate::net::request(crate::net::web(), "GET", url, &headers, None, timeout).map_err(|e| e.to_string())
    }

    fn fetch(&self) -> Result<(), String> {
        let body = Self::get(API, 15.0)?;
        let data: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        let list: Vec<Value> = data.as_array().cloned().unwrap_or_default().into_iter().filter(Value::is_object).collect();
        let text = |d: &Value, k: &str| d.get(k).filter(|v| scc_core::pyjson::truthy(v)).map(scc_core::pyjson::py_str).unwrap_or_default();
        let mut by_key: Vec<(String, Value)> = Vec::new();
        let mut put = |k: String, d: &Value| match by_key.iter_mut().find(|(x, _)| *x == k) {
            Some(e) => e.1 = d.clone(),
            None => by_key.push((k, d.clone())),
        };
        for d in &list {
            let n = text(d, "name");
            let n = if n.is_empty() { text(d, "key") } else { n };
            put(key(&n), d);
        }
        for d in &list {
            put(key(&text(d, "key")), d);
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| scc_shared::enginelink::py_oserror(&e))?;
        let (mut got, mut none) = (Vec::new(), Vec::new());
        for h in self.missing() {
            let d = by_key.iter().find(|(k, _)| *k == key(h)).map(|x| x.1.clone());
            let portrait = d.as_ref().map(|d| text(d, "portrait")).unwrap_or_default();
            if portrait.is_empty() {
                none.push(h.to_string());
                continue;
            }
            let blob = Self::get(&portrait, 20.0)?;
            let ext = if blob.starts_with(b"\xff\xd8\xff") {
                ".jpg"
            } else if blob.len() >= 12 && &blob[8..12] == b"WEBP" {
                ".webp"
            } else {
                ".png"
            };
            let tmp = self.dir.join(format!("{}{}.tmp", slug(h), ext));
            std::fs::write(&tmp, &blob).map_err(|e| scc_shared::enginelink::py_oserror(&e))?;
            std::fs::rename(&tmp, self.dir.join(format!("{}{}", slug(h), ext))).map_err(|e| scc_shared::enginelink::py_oserror(&e))?;
            got.push(h);
        }
        *self.missing_online.lock() = none.clone();
        if !got.is_empty() {
            self.log.info(format!("Downloaded {} hero pictures", got.len()));
        }
        if !none.is_empty() {
            self.log.warn(format!("No picture online yet for {} (put one in {})", none.join(", "), self.dir.display()));
        }
        Ok(())
    }
}
