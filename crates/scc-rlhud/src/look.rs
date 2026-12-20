//! Port of apps/rlhud/rlhud/look.py: the overlay's look from the SCC GFX
//! Engine ("Add to a HUD").
//!
//! A graphic made in the GFX Engine's Composer can be added to this HUD: the
//! engine keeps it (as its HTML export: the graphic, its pictures and fonts,
//! and the GFX player) for Rocket League, and this HUD, connected to that
//! engine, takes each new version in and plays it as its overlay with its
//! own live data (look-live.js), at the game's own speed.
//!
//! ```text
//! look/            the export, as it came
//! look.json        {"name", "rev", "at", "engine", "from"}
//! ```

use crate::config::normpath;
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_shared::enginelink::{http_get, loads, EngineLink};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

/// seconds between asking the engine for a new version
pub const CHECK_EVERY: f64 = 5.0;
pub const MAX_SIZE: usize = 200 << 20;

/// `install(folder, blob, meta)`: unpacks an export zip as the look (the
/// old one stays until the new one is in).
pub fn install(folder: &Path, blob: &[u8], meta: &Value) -> Result<Value, String> {
    if blob.len() > MAX_SIZE {
        return Err("That graphic is too big (200 MB at most)".into());
    }
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(blob))
        .map_err(|_| "That isn't a GFX Engine graphic (a .zip from Add to a HUD or Export)".to_string())?;
    let names: Vec<String> = z.file_names().map(String::from).collect();
    if !["index.html", "gfx-data.js", "runtime.js"].iter().all(|n| names.iter().any(|x| x == n)) {
        return Err("That zip isn't a GFX Engine graphic export (no index.html / gfx-data.js / runtime.js)".into());
    }
    let io = |e: std::io::Error| scc_shared::enginelink::py_oserror(&e);
    let new = folder.join("look.new");
    let _ = std::fs::remove_dir_all(&new);
    std::fs::create_dir_all(&new).map_err(io)?;
    let root = std::fs::canonicalize(&new).map_err(io)?;
    for k in 0..z.len() {
        let mut f = z.by_index(k).map_err(|e| e.to_string())?;
        if f.is_dir() {
            continue;
        }
        let target = normpath(&root.join(f.name()));
        if !target.starts_with(&root) || target == root {
            continue; // (a path that climbs out)
        }
        if let Some(d) = target.parent() {
            std::fs::create_dir_all(d).map_err(io)?;
        }
        let mut data = Vec::new();
        f.read_to_end(&mut data).map_err(io)?;
        std::fs::write(&target, data).map_err(io)?;
    }
    let old = folder.join("look");
    let gone = folder.join("look.old");
    let _ = std::fs::remove_dir_all(&gone);
    if old.is_dir() {
        std::fs::rename(&old, &gone).map_err(io)?;
    }
    std::fs::rename(&new, &old).map_err(io)?;
    let _ = std::fs::remove_dir_all(&gone);
    let now = scc_core::util::now();
    let mut meta = meta.as_object().cloned().unwrap_or_default();
    let at = match meta.get("at") {
        Some(a) if truthy(a) => a.clone(),
        _ => json!(now),
    };
    meta.insert("at".into(), at);
    meta.insert("installed".into(), json!(now));
    let meta = Value::Object(meta);
    std::fs::write(folder.join("look.json"), scc_core::pyjson::dumps(&meta)).map_err(io)?;
    Ok(meta)
}

/// `current(folder)`: the look this HUD has: its meta, or None.
pub fn current(folder: &Path) -> Option<Value> {
    if !folder.join("look").join("index.html").is_file() {
        return None;
    }
    let got = std::fs::read_to_string(folder.join("look.json")).ok().and_then(|t| scc_core::pyjson::loads(&t).ok());
    Some(got.unwrap_or_else(|| json!({"name": "Graphic", "rev": 0})))
}

/// `remove(folder)`.
pub fn remove(folder: &Path) {
    let _ = std::fs::remove_dir_all(folder.join("look"));
    let _ = std::fs::remove_file(folder.join("look.json"));
}

/// `page(folder)`: the look's page, fed by this HUD (look-live.js goes in before the player).
pub fn page(folder: &Path) -> std::io::Result<String> {
    let raw = std::fs::read(folder.join("look").join("index.html"))?;
    let html = String::from_utf8(raw).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    let tag = "<script src=\"/look-live.js\"></script>\n<script src=\"gfx-data.js\"></script>";
    let html = if html.contains("gfx-data.js") { html.replacen("<script src=\"gfx-data.js\"></script>", tag, 1) } else { html };
    // (its files are beside it, under /look/)
    Ok(html.replacen("<head>", "<head>\n<base href=\"/look/\">", 1))
}

/// `look_file(rel)` (app.py): a file of the GFX Engine overlay (DATA_DIR/look/...), or None.
pub fn look_file(data: &Path, rel: &str) -> Option<PathBuf> {
    let base = std::fs::canonicalize(data.join("look")).unwrap_or_else(|_| normpath(&data.join("look")));
    let r = rel.replace('\\', "/");
    let r = r.trim_start_matches('/');
    let r = if r.is_empty() { "index.html" } else { r };
    let joined = base.join(r);
    let path = std::fs::canonicalize(&joined).unwrap_or_else(|_| normpath(&joined));
    if path.starts_with(&base) && path != base && path.is_file() {
        Some(path)
    } else {
        None
    }
}

struct SyncState {
    error: String,
    /// what the engine has, when it differs from ours
    waiting: Value,
}

/// `LookSync`: takes each new graphic the connected GFX Engine has for Rocket League.
pub struct LookSync {
    folder: PathBuf,
    st: parking_lot::Mutex<SyncState>,
    stop: AtomicBool,
    wake: scc_core::signal::Signal,
    woken: AtomicBool,
}

impl LookSync {
    /// Starts its thread. `engine`: the HUD's link (asked each time round);
    /// `on_change`: the HUD redraws.
    pub fn start(folder: PathBuf, engine: Box<dyn Fn() -> Option<Arc<EngineLink>> + Send>, on_change: Box<dyn Fn() + Send>, log: Arc<Log>) -> Arc<LookSync> {
        let me = Arc::new(LookSync {
            folder,
            st: parking_lot::Mutex::new(SyncState { error: String::new(), waiting: Value::Null }),
            stop: AtomicBool::new(false),
            wake: scc_core::signal::Signal::new(),
            woken: AtomicBool::new(false),
        });
        let w = Arc::downgrade(&me);
        let _ = std::thread::Builder::new().name("rl-look".into()).spawn(move || run(w, engine, on_change, log));
        me
    }

    pub fn info(&self) -> Value {
        let have = current(&self.folder);
        let st = self.st.lock();
        json!({"look": have, "error": st.error, "engine_has": st.waiting})
    }

    pub fn check_now(&self) {
        self.woken.store(true, Ordering::SeqCst);
        self.wake.notify();
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.check_now();
    }

    /// `self._wake.wait(CHECK_EVERY); self._wake.clear()`: true when stopped.
    fn wait(&self) -> bool {
        let deadline = scc_core::util::monotonic() + CHECK_EVERY;
        while !self.woken.swap(false, Ordering::SeqCst) {
            let left = deadline - scc_core::util::monotonic();
            if left <= 0.0 {
                break;
            }
            self.wake.wait(std::time::Duration::from_secs_f64(left));
        }
        self.stop.load(Ordering::SeqCst)
    }
}

fn run(w: Weak<LookSync>, engine: Box<dyn Fn() -> Option<Arc<EngineLink>> + Send>, on_change: Box<dyn Fn() + Send>, log: Arc<Log>) {
    let mut failed = String::new();
    loop {
        let Some(me) = w.upgrade() else { return };
        if me.stop.load(Ordering::SeqCst) || me.wait() {
            return;
        }
        let Some(eng) = engine() else { continue };
        let url = eng.url();
        if !eng.connected() || url.is_empty() {
            continue;
        }
        let r = (|| -> Result<bool, String> {
            let reply = http_get(&format!("{}/api/hud-look?game=rl", url), 5.0).map_err(|e| e.reason())?;
            let reply = loads(&reply).map_err(|e| e.reason())?;
            let theirs = reply.get("look").cloned().unwrap_or(Value::Null);
            if !truthy(&theirs) {
                me.st.lock().waiting = Value::Null;
                return Ok(false);
            }
            let have = current(&me.folder).unwrap_or(json!({}));
            let g = |v: &Value, k: &str| v.get(k).cloned().unwrap_or(Value::Null);
            let same = g(&have, "rev") == g(&theirs, "rev") && g(&have, "engine") == g(&reply, "id") && g(&have, "at") == g(&theirs, "at");
            if same {
                let mut st = me.st.lock();
                st.waiting = Value::Null;
                st.error = String::new();
                return Ok(false);
            }
            me.st.lock().waiting = theirs.clone();
            let blob = http_get(&format!("{}/api/hud-look?game=rl&file=1", url), 60.0).map_err(|e| e.reason())?;
            let name = eng.name();
            let from = if name.is_empty() { url.clone() } else { name };
            let meta = install(&me.folder, &blob, &json!({"name": g(&theirs, "name"), "rev": g(&theirs, "rev"), "at": g(&theirs, "at"),
                                                           "engine": g(&reply, "id"), "from": from}))?;
            {
                let mut st = me.st.lock();
                st.waiting = Value::Null;
                st.error = String::new();
            }
            log.info(format!(
                "Took the overlay \"{}\" from the GFX Engine {} (version {})",
                py_str(&meta["name"]),
                from,
                py_str(&meta["rev"])
            ));
            on_change();
            Ok(true)
        })();
        match r {
            Ok(true) => failed = String::new(),
            Ok(false) => {} // (a `continue` in the try: its else isn't run)
            Err(msg) => {
                if msg != failed {
                    log.warn(format!("Couldn't take the overlay from the GFX Engine: {}", msg));
                }
                failed = msg.clone();
                me.st.lock().error = msg;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // (tests/test_rl.py LookAndCamTests.test_install_and_page)
    #[test]
    fn install_and_page() {
        let mut buf = Vec::new();
        {
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let o = zip::write::SimpleFileOptions::default();
            for (n, d) in [
                ("index.html", &b"<html><head></head><body><script src=\"gfx-data.js\"></script><script src=\"runtime.js\"></script></body></html>"[..]),
                ("gfx-data.js", b"window.GFX_EXPORT = {};"),
                ("runtime.js", b""),
                ("assets/a.png", b"png"),
                ("../evil.txt", b"no"),
            ] {
                z.start_file(n, o).unwrap();
                z.write_all(d).unwrap();
            }
            z.finish().unwrap();
        }
        let d = tempfile::tempdir().unwrap();
        let tmp = d.path();
        assert!(current(tmp).is_none());
        let meta = install(tmp, &buf, &json!({"name": "RL HUD", "rev": 3})).unwrap();
        assert_eq!((meta["name"].as_str(), current(tmp).unwrap()["rev"].as_i64()), (Some("RL HUD"), Some(3)));
        assert!(tmp.join("look/assets/a.png").is_file());
        assert!(!tmp.join("evil.txt").exists());
        let page = page(tmp).unwrap();
        assert!(page.contains("<base href=\"/look/\">"));
        assert!(page.find("/look-live.js").unwrap() < page.find("gfx-data.js").unwrap());
        assert!(install(tmp, b"not a zip", &json!({})).is_err());
        assert!(look_file(tmp, "assets/a.png").is_some());
        assert!(look_file(tmp, "../look.json").is_none());
        assert!(look_file(tmp, "").is_some());
        remove(tmp);
        assert!(current(tmp).is_none());
    }
}
