//! Port of apps/rlhud/rlhud/replaystinger.py: NEW GERRIT's replay stinger:
//! which video plays as the game's replay starts.
//!
//! In order:
//!  1. the one uploaded in this HUD's control panel (config
//!     replay_stinger.src), an optional override; a .mov (or any video a
//!     browser can't play) is converted to WebM (see-through) or MP4 first,
//!     as the GFX Engine does (its FFmpeg tools, `scc_gfxengine::media`);
//!  2. the connected GFX Engine's "Replay stinger" transition (its video and
//!     cut point), copied here so the overlay plays it from this HUD, on any PC;
//!  3. the SCC replay stinger the GFX Engine ships with (its starter project).

use crate::config::{Config, Dirs};
use parking_lot::Mutex;
use regex::Regex;
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_gfxengine::media;
use scc_shared::enginelink::{http_get, loads, EngineLink, NetErr};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};

/// s, between looks at the engine's transitions
pub const CHECK_EVERY: f64 = 15.0;
pub const BUILTIN_FILE: &str = "SCC_Replay.webm";
pub const BUILTIN_CUT: i64 = 653;
pub const BUILTIN_NAME: &str = "SCC replay stinger (built in)";
/// stingers/engine/...: the copy of the engine's
pub const ENGINE_SUB: &str = "engine";
pub const UPLOAD_TYPES: [&str; 7] = [".webm", ".mp4", ".m4v", ".mov", ".mkv", ".avi", ".mxf"];
pub const UPLOAD_MAX: u64 = 1024 * 1024 * 1024;

/// `pick_replay(transitions)`: the engine's replay stinger: the stinger
/// transition named "Replay stinger", else the first stinger with "replay"
/// in its name.
pub fn pick_replay(transitions: &Value) -> Option<Value> {
    let list = transitions.as_array()?;
    let stingers: Vec<&Value> = list
        .iter()
        .filter(|t| t.is_object() && t.get("type") == Some(&json!("stinger")) && truthy(t.get("src").unwrap_or(&Value::Null)))
        .collect();
    let name = |t: &Value| match t.get("name") {
        Some(n) if truthy(n) => py_str(n),
        _ => String::new(),
    };
    if let Some(t) = stingers.iter().find(|t| name(t).trim().to_lowercase() == "replay stinger") {
        return Some((*t).clone());
    }
    stingers.iter().find(|t| name(t).to_lowercase().contains("replay")).map(|t| (*t).clone())
}

/// `os.path.basename` (on Windows "\\" splits too).
pub fn basename(name: &str) -> &str {
    if cfg!(windows) {
        name.rsplit(['/', '\\']).next().unwrap_or("")
    } else {
        name.rsplit('/').next().unwrap_or("")
    }
}

/// `_safe_name(name, default)`.
pub fn safe_name(name: &str, default: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let s = RE.get_or_init(|| Regex::new(r"[^A-Za-z0-9 _.-]+").unwrap()).replace_all(basename(name), "").into_owned();
    let s = s.trim_matches(|c| c == ' ' || c == '.').to_string();
    if s.is_empty() {
        default.to_string()
    } else {
        s
    }
}

/// `os.path.splitext(name)`.
pub fn splitext(name: &str) -> (String, String) {
    let base_start = name.len() - basename(name).len();
    let base = &name[base_start..];
    let lead = base.len() - base.trim_start_matches('.').len();
    match base[lead..].rfind('.') {
        Some(i) => {
            let at = base_start + lead + i;
            (name[..at].to_string(), name[at..].to_string())
        }
        None => (name.to_string(), String::new()),
    }
}

pub type EngineFn = Box<dyn Fn() -> Option<Arc<EngineLink>> + Send + Sync>;

struct St {
    /// {"src", "cut", "name", "audio", "volume", "engine"} (copied here)
    from_engine: Option<Value>,
    /// the upload being made playable
    converting: String,
    error: String,
}

pub struct ReplayStinger {
    config: Arc<Config>,
    dirs: Dirs,
    engine: EngineFn,
    on_change: Box<dyn Fn() + Send + Sync>,
    log: Arc<Log>,
    st: Mutex<St>,
    stop: AtomicBool,
    woken: AtomicBool,
    wake: scc_core::signal::Signal,
}

impl ReplayStinger {
    pub fn start(config: Arc<Config>, dirs: Dirs, engine: EngineFn, on_change: Box<dyn Fn() + Send + Sync>, log: Arc<Log>) -> Arc<ReplayStinger> {
        let me = Arc::new(ReplayStinger {
            config,
            dirs,
            engine,
            on_change,
            log,
            st: Mutex::new(St { from_engine: None, converting: String::new(), error: String::new() }),
            stop: AtomicBool::new(false),
            woken: AtomicBool::new(false),
            wake: scc_core::signal::Signal::new(),
        });
        let w = Arc::downgrade(&me);
        let _ = std::thread::Builder::new().name("replay-stinger".into()).spawn(move || run(w));
        me
    }

    /// `builtin_path()`.
    pub fn builtin_path(&self) -> Option<PathBuf> {
        let p = self.dirs.builtin_stingers.join(BUILTIN_FILE);
        if p.is_file() {
            Some(p)
        } else {
            None
        }
    }

    /// `current()`: for the overlay: {"src", "cut" (ms or None = halfway),
    /// "name", "from", "audio", "volume"}, or {"src": ""}.
    pub fn current(&self) -> Value {
        let own = self.config.with(|c| c.get("replay_stinger").filter(|v| truthy(v)).cloned()).unwrap_or(json!({}));
        if own.get("on") == Some(&json!(false)) {
            return json!({"src": "", "from": "off"});
        }
        if let Some(src) = own.get("src").filter(|s| truthy(s)) {
            let name = match own.get("name") {
                Some(n) if truthy(n) => n.clone(),
                _ => src.clone(),
            };
            return json!({"src": src, "cut": own.get("cut").cloned().unwrap_or(Value::Null), "name": name, "from": "upload",
                          "audio": true, "volume": 1});
        }
        if let Some(f) = self.st.lock().from_engine.clone() {
            let mut m = f.as_object().cloned().unwrap_or_default();
            m.insert("from".into(), json!("engine"));
            return Value::Object(m);
        }
        if self.builtin_path().is_some() {
            return json!({"src": format!("builtin-stinger/{}", BUILTIN_FILE), "cut": BUILTIN_CUT, "name": BUILTIN_NAME,
                          "from": "builtin", "audio": true, "volume": 1});
        }
        json!({"src": "", "from": "none"})
    }

    pub fn info(&self) -> Value {
        let mut m: Map<String, Value> = self.current().as_object().cloned().unwrap_or_default();
        let (converting, error) = {
            let st = self.st.lock();
            (st.converting.clone(), st.error.clone())
        };
        let connected = (self.engine)().map(|e| e.connected() && !e.url().is_empty()).unwrap_or(false);
        m.insert("converting".into(), json!(converting));
        m.insert("error".into(), json!(error));
        m.insert("engine_connected".into(), json!(connected));
        Value::Object(m)
    }

    pub fn check_now(&self) {
        self.woken.store(true, Ordering::SeqCst);
        self.wake.notify();
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.check_now();
    }

    // --- the GFX Engine's "Replay stinger" ---------------------------------------------

    fn take_from(&self, eng: &EngineLink) -> Result<(), String> {
        let url = eng.url();
        let reply = match http_get(&format!("{}/api/transitions", url), 5.0) {
            Ok(b) => loads(&b).map_err(|e| e.reason())?,
            Err(NetErr::Http { code: 404, .. }) => return Ok(()), // (an engine from before this: the built-in one plays)
            Err(e) => return Err(e.reason()),
        };
        let Some(t) = pick_replay(reply.get("transitions").unwrap_or(&Value::Null)) else {
            let had = self.st.lock().from_engine.take().is_some();
            if had {
                self.log.info("The GFX Engine has no \"Replay stinger\" any more: the built-in one plays");
                (self.on_change)();
            }
            return Ok(());
        };
        let src = match &t["src"] {
            Value::String(s) => s.clone(),
            other => return Err(format!("'{}' object has no attribute 'split'", crate::py::type_name(other))),
        };
        let name = safe_name(src.rsplit('/').next().unwrap_or(""), "stinger");
        let rel = format!("stingers/{}/{}", ENGINE_SUB, name);
        let cut = match t.get("cut") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::String(s)) if s.is_empty() => Value::Null,
            Some(c) => c.clone(),
        };
        let volume = match t.get("volume") {
            None | Some(Value::Null) => json!(1),
            Some(v) => crate::py::fnum(crate::py::float(v).ok_or_else(|| format!("could not convert string to float: {}", scc_core::pyjson::dumps(v)))?),
        };
        let tname = match t.get("name") {
            Some(n) if truthy(n) => n.clone(),
            _ => json!("Replay stinger"),
        };
        let want = json!({"src": rel, "cut": cut, "name": tname, "audio": t.get("audio") != Some(&json!(false)),
                          "volume": volume, "engine": src});
        let path = self.dirs.stingers().join(ENGINE_SUB).join(&name);
        let have = self.st.lock().from_engine.clone().unwrap_or(json!({}));
        if have.get("engine") != Some(&json!(src)) || !path.is_file() {
            let blob = http_get(&format!("{}/{}", url, scc_core::util::quote(&src)), 120.0).map_err(|e| e.reason())?;
            let io = |e: std::io::Error| scc_shared::enginelink::py_oserror(&e);
            std::fs::create_dir_all(path.parent().unwrap()).map_err(io)?;
            let mut part = path.as_os_str().to_owned();
            part.push(".part");
            std::fs::write(&part, blob).map_err(io)?;
            std::fs::rename(&part, &path).map_err(io)?;
            let en = eng.name();
            self.log.info(format!(
                "Took the replay stinger \"{}\" from the GFX Engine {}",
                py_str(&want["name"]),
                if en.is_empty() { url.clone() } else { en }
            ));
        }
        if want != have {
            self.st.lock().from_engine = Some(want);
            (self.on_change)();
        }
        Ok(())
    }

    // --- your own (an optional override) ------------------------------------------------

    /// `save_upload(filename, stream, length)`: a stinger sent from the
    /// control panel (the file's bytes). A browser-ready WebM/MP4 is used at
    /// once; a .mov and the like are converted first.
    pub fn save_upload(self: &Arc<Self>, filename: &str, body: &[u8], length: i64) -> Result<Value, String> {
        let name = safe_name(filename, "stinger");
        let (stem, ext) = splitext(&name);
        let ext = ext.to_lowercase();
        if !UPLOAD_TYPES.contains(&ext.as_str()) {
            return Err("Send the stinger as a MOV, WebM or MP4 video".into());
        }
        if length <= 0 || length as u64 > UPLOAD_MAX {
            return Err("That stinger is empty or over 1 GB".into());
        }
        let io = |e: std::io::Error| scc_shared::enginelink::py_oserror(&e);
        let dir = self.dirs.stingers();
        std::fs::create_dir_all(&dir).map_err(io)?;
        let path = dir.join(format!("{}{}", stem, ext));
        let mut part = path.as_os_str().to_owned();
        part.push(".part");
        let part = PathBuf::from(part);
        let n = length as usize;
        if body.len() < n {
            let _ = std::fs::write(&part, body);
            return Err("The upload stopped part way".into());
        }
        std::fs::write(&part, &body[..n]).map_err(io)?;
        std::fs::rename(&part, &path).map_err(io)?;
        if [".webm", ".mp4", ".m4v"].contains(&ext.as_str()) {
            // (browser-ready as it is)
            return self.use_file(&path, filename);
        }
        if media::ffmpeg_path().is_none() {
            return Err("This video needs converting and FFmpeg isn't available here: export it as WebM or MP4".into());
        }
        let shown = basename(if filename.is_empty() { &name } else { filename }).to_string();
        self.st.lock().converting = shown.clone();
        self.log.info(format!("Converting the replay stinger {} so the overlay can play it…", shown));
        let me = self.clone();
        let fname = filename.to_string();
        let _ = std::thread::Builder::new().name("rl-stinger-convert".into()).spawn(move || me.convert(&path, &fname));
        Ok(json!({"converting": shown}))
    }

    fn convert(&self, path: &Path, filename: &str) {
        let info = media::probe(path);
        let alpha = truthy(&info["alpha"]);
        let (stem, _) = splitext(&path.to_string_lossy());
        let r = media::convert(path, Path::new(&format!("{}.converted", stem)), Some(alpha), None, &|_| {}, false);
        match r {
            Ok(out) => {
                let _ = std::fs::remove_file(path);
                let _ = self.use_file(&out, filename);
            }
            Err(e) => {
                let who = if filename.is_empty() { path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { basename(filename).to_string() };
                let msg = format!("Couldn't convert {}: {}", who, e.message());
                self.st.lock().error = msg.clone();
                self.log.error(msg);
            }
        }
        self.st.lock().converting = String::new();
        (self.on_change)();
    }

    /// `_use(path, filename)`.
    fn use_file(&self, path: &Path, filename: &str) -> Result<Value, String> {
        let relp = path.strip_prefix(self.dirs.stingers()).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| path.to_string_lossy().into_owned());
        let rel = format!("stingers/{}", relp);
        let cut = media::stinger_cut(path);
        let shown = if filename.is_empty() { path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { basename(filename).to_string() };
        self.config
            .update(&json!({"replay_stinger": {"src": rel, "name": shown, "cut": cut, "on": true}}))
            .map_err(|e| scc_shared::enginelink::py_oserror(&e))?;
        self.log.info(format!(
            "Replay stinger is now your own: {}{}",
            shown,
            cut.map(|c| format!(" (the replay graphics swap in under it at {} ms)", c)).unwrap_or_default()
        ));
        self.st.lock().error = String::new();
        (self.on_change)();
        Ok(json!({"src": rel, "cut": cut}))
    }

    /// `use_engine()`: back to the GFX Engine's (or the built-in) replay stinger.
    pub fn use_engine(&self) -> Result<(), String> {
        self.config
            .update(&json!({"replay_stinger": {"src": "", "name": "", "cut": null, "on": true}}))
            .map_err(|e| scc_shared::enginelink::py_oserror(&e))?;
        self.log.info("Replay stinger: the GFX Engine's \"Replay stinger\" plays (the built-in one when no engine is connected)");
        self.check_now();
        (self.on_change)();
        Ok(())
    }
}

fn run(w: Weak<ReplayStinger>) {
    let mut failed = String::new();
    loop {
        let Some(me) = w.upgrade() else { return };
        if me.stop.load(Ordering::SeqCst) {
            return;
        }
        if let Some(eng) = (me.engine)() {
            if eng.connected() && !eng.url().is_empty() {
                match me.take_from(&eng) {
                    Ok(()) => {
                        failed = String::new();
                        me.st.lock().error = String::new();
                    }
                    Err(msg) => {
                        if msg != failed {
                            me.log.warn(format!("Couldn't take the replay stinger from the GFX Engine: {}", msg));
                        }
                        failed = msg.clone();
                        me.st.lock().error = msg;
                    }
                }
            }
        }
        // (self._wake.wait(CHECK_EVERY); self._wake.clear())
        let deadline = scc_core::util::monotonic() + CHECK_EVERY;
        while !me.woken.swap(false, Ordering::SeqCst) && !me.stop.load(Ordering::SeqCst) {
            let left = deadline - scc_core::util::monotonic();
            if left <= 0.0 {
                break;
            }
            me.wake.wait(std::time::Duration::from_secs_f64(left));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_engines_replay_stinger() {
        let t = json!([{"type": "stinger", "name": "SCC stinger", "src": "a.webm"}, {"type": "stinger", "name": "Replay stinger", "src": "b.webm"}]);
        assert_eq!(pick_replay(&t).unwrap()["src"], "b.webm");
        assert_eq!(pick_replay(&json!([{"type": "stinger", "name": "My replay", "src": "c.webm"}])).unwrap()["src"], "c.webm");
        assert!(pick_replay(&json!([{"type": "fade", "name": "Replay stinger"}])).is_none());
        assert_eq!(safe_name("SCC Replay!.webm", "stinger"), "SCC Replay.webm");
        assert_eq!(safe_name("..", "stinger"), "stinger");
        assert_eq!(splitext("a/b.c.webm"), ("a/b.c".into(), ".webm".into()));
        assert_eq!(splitext(".hidden"), (".hidden".into(), "".into()));
    }
}
