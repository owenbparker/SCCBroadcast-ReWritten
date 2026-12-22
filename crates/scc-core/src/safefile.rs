//! Saving and reading JSON so a crash, a power cut or a full disk can't stop
//! the app starting, and nothing is ever lost (the GFX Engine's
//! `safefile.py`, used by every Rust part):
//!
//! * [`write_text`] / [`write_json`]: written to `<file>.tmp` (flushed to the
//!   disk when `sync`), then put in place, one save of a file at a time.
//! * [`read_json`]: an empty or broken file is copied aside
//!   (`<file>.broken-<date>`, never deleted) and the newest good copy put
//!   back: `<file>.tmp`, `<file>.bak`, then the same file in the newest
//!   `data/_backups/<dated>/` folder.
//! * [`write_json_plain`]: the plain `json.dump(...)` + `os.replace` most
//!   Python parts use for their settings.

use crate::log::Log;
use crate::pyjson;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

fn lock_for(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = path.canonicalize().unwrap_or_else(|_| {
        std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf())
    });
    let key = PathBuf::from(key.to_string_lossy().to_lowercase());
    LOCKS.get_or_init(|| Mutex::new(HashMap::new())).lock().entry(key).or_default().clone()
}

fn tmp_of(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".tmp");
    PathBuf::from(s)
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Writes `text` to `path` through `<path>.tmp`. `sync`: flushed all the way
/// to the disk first (for the files that hold the user's work).
pub fn write_text(path: &Path, text: &str, sync: bool) -> std::io::Result<()> {
    let lock = lock_for(path);
    let _g = lock.lock();
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = tmp_of(path);
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        if sync {
            f.flush()?;
            let _ = f.sync_all();
        }
    }
    replace(&tmp, path)
}

/// `os.replace`: works over an existing file on Windows too.
pub fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) => {
            // (Windows: a reader holding the file open; try again shortly)
            for _ in 0..10 {
                std::thread::sleep(std::time::Duration::from_millis(20));
                if fs::rename(from, to).is_ok() {
                    return Ok(());
                }
            }
            Err(e)
        }
    }
}

/// `safefile.write_json(path, data, sync, indent=indent)`.
pub fn write_json(path: &Path, data: &Value, sync: bool, indent: Option<usize>) -> std::io::Result<()> {
    let text = match indent {
        Some(n) => pyjson::dumps_indent(data, n),
        None => pyjson::dumps(data),
    };
    write_text(path, &text, sync)
}

/// The plain `json.dump(data, f, indent=2)` to `<path>.tmp` + `os.replace`.
pub fn write_json_plain(path: &Path, data: &Value, indent: Option<usize>) -> std::io::Result<()> {
    write_json(path, data, false, indent)
}

fn text_of(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(text);
    if text.replace('\0', "").trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

/// What a read wants: an object (`want=dict`), an array, or anything.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Want {
    Object,
    Array,
    Any,
}

fn parse(path: &Path, want: Want, check: Option<&dyn Fn(&Value) -> bool>) -> Option<Value> {
    let text = text_of(path)?;
    let v = pyjson::loads(&text).ok()?;
    let ok = match want {
        Want::Object => v.is_object(),
        Want::Array => v.is_array(),
        Want::Any => true,
    };
    if !ok {
        return None;
    }
    if let Some(c) = check {
        if !c(&v) {
            return None;
        }
    }
    Some(v)
}

/// The same file in `data/_backups/<newest first>/...`.
fn backup_copies(path: &Path) -> Vec<PathBuf> {
    let data = crate::paths::data_root();
    let abs = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let (ap, ad) = (abs(path), abs(&data));
    let Ok(rel) = ap.strip_prefix(&ad) else { return vec![] };
    let root = data.join("_backups");
    let Ok(rd) = fs::read_dir(&root) else { return vec![] };
    let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| (e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), e.path()))
        .collect();
    dirs.sort_by(|a, b| b.0.cmp(&a.0));
    dirs.into_iter().map(|(_, d)| d.join(rel)).collect()
}

fn set_aside(path: &Path) -> Option<PathBuf> {
    let m = fs::metadata(path).ok()?.modified().ok()?;
    let t: chrono::DateTime<chrono::Local> = m.into();
    let dest = suffixed(path, &format!(".broken-{}", t.format("%Y-%m-%d_%H%M%S")));
    if !dest.exists() {
        fs::copy(path, &dest).ok()?;
    }
    Some(dest)
}

/// `<file>.bak`: a copy of a file that was just read fine.
pub fn keep_good_copy(path: &Path) {
    let _ = fs::copy(path, suffixed(path, ".bak"));
}

type Alert = Box<dyn Fn(&str) + Send + Sync>;
static ALERT: OnceLock<Alert> = OnceLock::new();

/// `f` is told whenever a broken file was found (put back or not), so the
/// app can tell the person. Once per program.
pub fn on_broken(f: impl Fn(&str) + Send + Sync + 'static) {
    let _ = ALERT.set(Box::new(f));
}

fn tell(log: Option<&Log>, message: String) {
    if let Some(a) = ALERT.get() {
        a(&message);
    }
    if let Some(l) = log {
        l.error(message);
    }
}

/// A HUD's settings file (an object), None when there isn't one. Broken: the
/// newest good copy is put back and the broken file kept beside it.
pub fn read_settings(path: &Path) -> Option<Value> {
    let part = path.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let file = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let what = format!("The settings file {}/{}", part, file);
    read_json_with(path, None, &ReadOpts { keep_copy: true, what: Some(&what), ..Default::default() })
}

/// Saves a HUD's settings, flushed to the disk before the old file goes.
pub fn write_settings(path: &Path, data: &Value) -> std::io::Result<()> {
    write_json(path, data, true, Some(2))
}

/// Options for [`read_json_with`].
pub struct ReadOpts<'a> {
    pub want: Want,
    pub keep_copy: bool,
    pub check: Option<&'a dyn Fn(&Value) -> bool>,
    pub what: Option<&'a str>,
    pub log: Option<&'a Log>,
}

impl Default for ReadOpts<'_> {
    fn default() -> Self {
        ReadOpts { want: Want::Object, keep_copy: false, check: None, what: None, log: None }
    }
}

/// `safefile.read_json(path, default)` with `want=dict`.
pub fn read_json(path: &Path, default: Option<Value>) -> Option<Value> {
    read_json_with(path, default, &ReadOpts::default())
}

/// `safefile.read_json` with every option.
pub fn read_json_with(path: &Path, default: Option<Value>, o: &ReadOpts) -> Option<Value> {
    if !path.exists() {
        return default;
    }
    if let Some(v) = parse(path, o.want, o.check) {
        if o.keep_copy {
            keep_good_copy(path);
        }
        return Some(v);
    }
    let aside = set_aside(path);
    let name = o
        .what
        .map(str::to_string)
        .unwrap_or_else(|| path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    let mut cands = vec![tmp_of(path), suffixed(path, ".bak")];
    cands.extend(backup_copies(path));
    for cand in cands {
        if let Some(v) = parse(&cand, o.want, o.check) {
            let _ = write_json(path, &v, true, Some(1));
            let mut m = format!("{} was empty or broken, so it was put back from {}", name, cand.display());
            if let Some(a) = &aside {
                m.push_str(&format!(" (the broken one is kept as {})", a.display()));
            }
            tell(o.log, m);
            return Some(v);
        }
    }
    let mut m = format!("{} ({}) is empty or broken and there's no good copy to put back", name, path.display());
    if let Some(a) = &aside {
        m.push_str(&format!("; it's kept as {}", a.display()));
    }
    tell(o.log, m);
    default
}

/// A plain read: the JSON in `path`, or None when missing/broken (most
/// Python parts' `try: json.load(f) except (OSError, ValueError)`).
pub fn load_json(path: &Path) -> Option<Value> {
    let text = text_of(path)?;
    pyjson::loads(&text).ok()
}

/// True when the file is there but isn't readable JSON (of the wanted kind).
pub fn is_broken(path: &Path, want: Want) -> bool {
    path.exists() && parse(path, want, None).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn broken_file_put_back_from_bak() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("project.json");
        write_json(&p, &json!({"a": 1}), true, Some(1)).unwrap();
        assert_eq!(read_json_with(&p, None, &ReadOpts { keep_copy: true, ..Default::default() }), Some(json!({"a": 1})));
        fs::write(&p, b"\0\0\0").unwrap();
        assert_eq!(read_json(&p, Some(json!({}))), Some(json!({"a": 1})));
        assert_eq!(load_json(&p), Some(json!({"a": 1})));
        let broken: Vec<_> = fs::read_dir(d.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".broken-"))
            .collect();
        assert_eq!(broken.len(), 1);
    }
}
