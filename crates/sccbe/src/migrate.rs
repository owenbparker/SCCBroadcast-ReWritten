//! Port of sccbe/migrate.py: brings in the data of the apps SCC Broadcast
//! Engine replaced (the GFX Engine and the game HUDs installed on their own,
//! e.g. `C:\SCC GFX Engine`), and of an SCC Broadcast Engine installed in
//! another folder: above all the Python SCC Broadcast Engine
//! (`C:\SCC Broadcast Engine\data` by default), which this Rust app sits
//! beside (`C:\SCC Broadcast Engine RS`).
//!
//! A copy of this app's data folder is made first (data/_backups, see
//! backup.rs). It only ever ADDS, by COPYING: the old folders are read,
//! never changed (nothing is moved, nothing is written there), and nothing
//! in this app's data folder is replaced.
//!
//! ```text
//! GFX Engine   workspaces/<id>   copied in; one whose id is taken here (and
//!                                isn't the same) comes in under a new id
//!              library/teams.csv the old teams added to the list (a team
//!                                that's already here, same name + game, is kept as it is)
//!              library/...       logos, photos, fonts: copied when missing; a
//!                                different file with the same name gets a new name
//!              settings.json     the saved camera looks and name, when this
//!                                app has none (never the open workspace)
//! game HUDs    config.json       settings this app doesn't have yet
//!              logos/, ...       files copied when missing
//! ```
//!
//! From an SCC Broadcast Engine folder (the Python app's), every part's data
//! folder comes in the same way, the ones the Python app added since too
//! (R6 HUD, EA FC HUD, HUD Builder, the shell's own run of show and browser
//! control); the shell's own settings only on the very first start, when
//! this app has none yet (the Python app on this same PC: it isn't set up
//! again).
//!
//! It runs when the app starts (before any part does), once for each old
//! folder (data/shell/imported.json says which), and again from Settings >
//! Folders.

use crate::log::log;
use crate::teams;
use regex::Regex;
use scc_core::pyjson;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// part folder (data/<part>) -> the name the app was installed under on its own
pub const OLD_APPS: [(&str, &str); 8] = [
    ("gfxengine", "SCC GFX Engine"),
    ("lolhud", "SCC LoL HUD"),
    ("valhud", "SCC VAL HUD"),
    ("codhud", "SCC CoD HUD"),
    ("rlhud", "SCC RL HUD"),
    ("smashhud", "SCC Smash HUD"),
    ("owhud", "SCC Overwatch HUD"),
    ("multistream", "SCC Multistream"),
];
/// Data folders an SCC Broadcast Engine (the Python app) has besides OLD_APPS.
pub const SCCBE_PARTS: [&str; 4] = ["r6hud", "eafchud", "hudbuilder", "shell"];
pub const SCCBE_NAME: &str = "SCC Broadcast Engine";
/// The Python app's data folder when it was installed where its installer suggests.
pub const PYTHON_APP_DATA: &str = r"C:\SCC Broadcast Engine\data";

const SKIP_DIRS: [&str; 8] = ["_internal", "_update", "_backup", "certs", "frames", "__pycache__", "data", "_backups"];
/// The shell's files that are this PC's own (never copied from another app).
const SHELL_SKIP: [&str; 5] = ["imported.json", "log.txt", "parts", "perf", "settings.json"];
const SETTINGS_FILES: [&str; 2] = ["settings.json", "config.json"];
pub const MARK: &str = "imported.json";
const ENGINE_SETTINGS: [&str; 2] = ["name", "camera_looks"];

fn skip_files() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)(\.(exe|dll|pyd|log|tmp|lock|bak)$|\.broken-[\d_-]+$|^unins\d*\.|^smoke-test\.txt$)").unwrap()
    })
}

fn all_parts() -> Vec<&'static str> {
    OLD_APPS.iter().map(|(p, _)| *p).chain(SCCBE_PARTS.iter().copied()).collect()
}

// --- finding the old folders -----------------------------------------------------

/// Where Windows says an app called name (or name + version) is installed.
#[cfg(windows)]
fn registry_folders(name: &str) -> Vec<String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Registry::*;
    let mut out = vec![];
    let keys = [
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_CURRENT_USER, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
    ];
    let read = |k: HKEY, value: &str| -> Option<String> {
        let mut buf = vec![0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let v = HSTRING::from(value);
        let r = unsafe {
            RegGetValueW(k, PCWSTR::null(), &v, RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size))
        };
        if r.is_err() {
            return None;
        }
        let n = (size as usize / 2).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..n.min(buf.len())]))
    };
    for (hive, path) in keys {
        let mut root = HKEY::default();
        if unsafe { RegOpenKeyExW(hive, &HSTRING::from(path), None, KEY_READ, &mut root) }.is_err() {
            continue;
        }
        let mut i = 0u32;
        loop {
            let mut name_buf = vec![0u16; 512];
            let mut len = name_buf.len() as u32;
            let r = unsafe {
                RegEnumKeyExW(root, i, Some(windows::core::PWSTR(name_buf.as_mut_ptr())), &mut len, None, None, None, None)
            };
            if r.is_err() {
                break;
            }
            i += 1;
            let sub = String::from_utf16_lossy(&name_buf[..len as usize]);
            let mut k = HKEY::default();
            if unsafe { RegOpenKeyExW(root, &HSTRING::from(sub.as_str()), None, KEY_READ, &mut k) }.is_err() {
                continue;
            }
            if let Some(shown) = read(k, "DisplayName") {
                if shown.to_lowercase().starts_with(&name.to_lowercase()) {
                    for value in ["InstallLocation", "Inno Setup: App Path"] {
                        if let Some(v) = read(k, value) {
                            out.push(v);
                        }
                    }
                }
            }
            unsafe {
                let _ = RegCloseKey(k);
            }
        }
        unsafe {
            let _ = RegCloseKey(root);
        }
    }
    out
}

#[cfg(not(windows))]
fn registry_folders(_name: &str) -> Vec<String> {
    vec![]
}

/// The usual places an app called name was installed.
fn guesses(name: &str) -> Vec<String> {
    let mut out = vec![];
    if cfg!(windows) {
        for d in 'A'..='Z' {
            if Path::new(&format!("{}:\\", d)).is_dir() {
                out.push(format!("{}:\\{}", d, name));
            }
        }
        for env in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA", "APPDATA"] {
            if let Ok(base) = std::env::var(env) {
                if !base.is_empty() {
                    out.push(Path::new(&base).join(name).to_string_lossy().into_owned());
                    out.push(Path::new(&base).join("Programs").join(name).to_string_lossy().into_owned());
                }
            }
        }
        if let Ok(home) = std::env::var("USERPROFILE") {
            for w in ["Desktop", "Documents", "Downloads"] {
                out.push(Path::new(&home).join(w).join(name).to_string_lossy().into_owned());
            }
        }
    }
    out
}

/// `os.path.normcase(os.path.abspath(path.rstrip("\\/")))`.
pub fn norm(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let p = path.trim_end_matches(['\\', '/']);
    let p = if p.is_empty() { "/" } else { p };
    let abs = if Path::new(p).is_absolute() {
        PathBuf::from(p)
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    // (abspath: "." and ".." taken out)
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    let s = out.to_string_lossy().into_owned();
    if cfg!(windows) {
        s.replace('/', "\\").to_lowercase()
    } else {
        s
    }
}

fn has_data(part: &str, folder: &Path) -> bool {
    if !folder.is_dir() {
        return false;
    }
    if part == "gfxengine" {
        return ["workspaces", "workspace", "library", "settings.json"].iter().any(|n| folder.join(n).exists());
    }
    if part == "shell" {
        return ["run-of-show.json", "browser-control.json"].iter().any(|n| folder.join(n).exists());
    }
    SETTINGS_FILES.iter().chain(["logos", "profiles", "huds"].iter()).any(|n| folder.join(n).exists())
}

fn join(base: &str, more: &str) -> String {
    Path::new(base).join(more).to_string_lossy().into_owned()
}

fn basename(p: &str) -> String {
    let p = p.trim_end_matches(['\\', '/']);
    p.rsplit(['\\', '/']).next().unwrap_or("").to_string()
}

/// [(part, old folder)] for every old app found with data in it. extra:
/// folders to look in as well (an old app's install folder, an old SCC
/// Broadcast Engine's install or data folder).
pub fn find_sources(data_dir: &Path, extra: &[String]) -> Vec<(String, String)> {
    let here = norm(&data_dir.to_string_lossy());
    let sep = std::path::MAIN_SEPARATOR;
    let mut found: Vec<(String, String)> = vec![];
    let mut seen = std::collections::HashSet::new();
    let mut add = |part: &str, folder: &str| {
        let n = norm(folder);
        if n.is_empty() || seen.contains(&n) || n == here || n.starts_with(&format!("{}{}", here, sep)) || !has_data(part, Path::new(folder)) {
            return;
        }
        seen.insert(n);
        found.push((part.to_string(), folder.to_string()));
    };
    for (part, name) in OLD_APPS {
        for folder in registry_folders(name).into_iter().chain(guesses(name)) {
            add(part, &folder);
        }
    }
    // An SCC Broadcast Engine (the Python app) somewhere else: every part's data.
    let mut sccbe: Vec<String> = registry_folders(SCCBE_NAME).into_iter().chain(guesses(SCCBE_NAME)).collect();
    if cfg!(windows) {
        sccbe.push(PYTHON_APP_DATA.trim_end_matches("\\data").to_string());
    }
    for folder in sccbe {
        for part in all_parts() {
            add(part, &join(&join(&folder, "data"), part));
        }
    }
    for folder in extra {
        let folder = folder.trim().trim_matches('"');
        if folder.is_empty() {
            continue;
        }
        for base in [folder.to_string(), join(folder, "data")] {
            for part in all_parts() {
                add(part, &join(&base, part));
            }
        }
        for (part, name) in OLD_APPS {
            if basename(folder).to_lowercase() == name.to_lowercase() {
                add(part, folder);
            }
        }
        add("gfxengine", folder); // a GFX Engine folder under another name
    }
    found
}

// --- copying ---------------------------------------------------------------------

/// Every file under folder worth bringing over (paths relative to it, with "/").
fn files(folder: &Path) -> Vec<String> {
    fn walk(root: &Path, rel: &str, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(if rel.is_empty() { root.to_path_buf() } else { root.join(rel) }) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        let mut dirs = vec![];
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() { name.clone() } else { format!("{}/{}", rel, name) };
            if e.path().is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    dirs.push(r);
                }
            } else if !skip_files().is_match(&name) {
                out.push(r);
            }
        }
        for d in dirs {
            walk(root, &d, out);
        }
    }
    let mut out = vec![];
    walk(folder, "", &mut out);
    out
}

fn split_ext(p: &str) -> (String, String) {
    let name_start = p.rfind(['/', '\\']).map(|i| i + 1).unwrap_or(0);
    let name = &p[name_start..];
    let trimmed = name.trim_start_matches('.');
    match trimmed.rfind('.') {
        Some(i) => {
            let at = name_start + (name.len() - trimmed.len()) + i;
            (p[..at].to_string(), p[at..].to_string())
        }
        None => (p.to_string(), String::new()),
    }
}

fn old_name(path: &str, n: usize) -> String {
    let (stem, ext) = split_ext(path);
    format!("{}-old{}{}", stem, if n == 1 { String::new() } else { n.to_string() }, ext)
}

fn free_name(path: &str) -> String {
    let mut n = 1;
    loop {
        let p = old_name(path, n);
        if !Path::new(&p).exists() {
            return p;
        }
        n += 1;
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) if x.len() == y.len() => {}
        _ => return false,
    }
    matches!((std::fs::read(a), std::fs::read(b)), (Ok(x), Ok(y)) if x == y)
}

/// The `<name>-old<n>` copy of path that is the same as src, if there is one.
fn same_old(src: &Path, path: &str) -> Option<String> {
    for n in 1..100 {
        let p = old_name(path, n);
        if !Path::new(&p).exists() {
            return None;
        }
        if same_file(src, Path::new(&p)) {
            return Some(p);
        }
    }
    None
}

fn rel_to(path: &str, base: &Path) -> String {
    let b = base.to_string_lossy();
    path.strip_prefix(b.as_ref()).unwrap_or(path).trim_start_matches(['/', '\\']).replace('\\', "/")
}

#[derive(Default)]
struct Report {
    teams: usize,
    workspaces: Vec<String>,
    files: usize,
    settings: usize,
}

/// Copies the files of src that dest hasn't got. A different file with the
/// same name: left alone, or (rename) copied under a new name. Returns {old
/// relative path: new relative path} for the renamed ones.
fn copy_missing(src: &Path, dest: &Path, report: &mut Report, rename: bool, skip: &[&str]) -> std::io::Result<Map<String, Value>> {
    let mut renamed = Map::new();
    for rel in files(src) {
        if skip.iter().any(|k| rel == *k || rel.starts_with(&format!("{}/", k))) {
            continue;
        }
        let s = src.join(&rel);
        let mut d = dest.join(&rel).to_string_lossy().into_owned();
        if Path::new(&d).exists() {
            if !rename || same_file(&s, Path::new(&d)) {
                continue;
            }
            if let Some(same) = same_old(&s, &d) {
                renamed.insert(rel.clone(), Value::String(rel_to(&same, dest)));
                continue;
            }
            d = free_name(&d);
            renamed.insert(rel.clone(), Value::String(rel_to(&d, dest)));
        }
        if let Some(p) = Path::new(&d).parent() {
            std::fs::create_dir_all(p)?;
        }
        crate::backup::copy2(&s, Path::new(&d))?;
        report.files += 1;
    }
    Ok(renamed)
}

fn read_json(path: &Path) -> Map<String, Value> {
    match std::fs::read_to_string(path).ok().and_then(|t| pyjson::loads(&t).ok()) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn write_json(path: &Path, data: &Value) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, pyjson::dumps_indent(data, 2))?;
    scc_core::safefile::replace(Path::new(&tmp), path)
}

fn empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}

/// Settings the old file has and this app's hasn't (nothing replaced).
fn merge_settings_data(old: Map<String, Value>, dest: &Path, report: &mut Report) -> std::io::Result<()> {
    if old.is_empty() {
        return Ok(());
    }
    if !dest.exists() {
        write_json(dest, &Value::Object(old))?;
        report.settings += 1;
        return Ok(());
    }
    let mut new = read_json(dest);
    let mut changed = false;
    for (k, v) in old {
        let missing = new.get(&k).map(empty).unwrap_or(true);
        if missing && !empty(&v) {
            new.insert(k, v);
            changed = true;
        }
    }
    if changed {
        write_json(dest, &Value::Object(new))?;
        report.settings += 1;
    }
    Ok(())
}

// --- the GFX Engine ------------------------------------------------------------------

fn copytree(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let name = e.file_name();
        let to = dest.join(&name);
        if e.path().is_dir() {
            copytree(&e.path(), &to)?;
        } else if !name.to_string_lossy().ends_with(".tmp") {
            crate::backup::copy2(&e.path(), &to)?;
        }
    }
    Ok(())
}

/// Old workspaces copied in. done: {old id: id here} from earlier imports (updated).
fn import_workspaces(src: &Path, dest: &Path, done: &mut Map<String, Value>, report: &mut Report) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    let mut folders: Vec<(String, PathBuf)> = vec![];
    let ws_root = src.join("workspaces");
    if ws_root.is_dir() {
        let mut names: Vec<String> =
            std::fs::read_dir(&ws_root)?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        folders.extend(names.into_iter().map(|w| (w.clone(), ws_root.join(&w))));
    }
    let legacy = src.join("workspace"); // GFX Engine v1.0.1: one workspace
    if legacy.join("project.json").is_file() {
        folders.push(("workspace".into(), legacy));
    }
    for (wid, folder) in folders {
        let pj = folder.join("project.json");
        if !pj.is_file() {
            continue;
        }
        if let Some(Value::String(d)) = done.get(&wid) {
            if dest.join(d).join("project.json").is_file() {
                continue; // brought in before
            }
        }
        let here = dest.join(&wid);
        if here.join("project.json").is_file() && same_file(&pj, &here.join("project.json")) {
            done.insert(wid.clone(), Value::String(wid.clone()));
            continue; // the same workspace is already here
        }
        let mut new_id = wid.clone();
        let mut n = 2;
        while dest.join(&new_id).exists() {
            new_id = format!("{}-{}", wid, n);
            n += 1;
        }
        copytree(&folder, &dest.join(&new_id))?;
        if new_id != wid {
            // Same name as one here: say which is which on the home screen.
            let mut data = read_json(&dest.join(&new_id).join("project.json"));
            if !data.is_empty() {
                let name = data.get("name").filter(|v| pyjson::truthy(v)).map(pyjson::py_str).unwrap_or_else(|| wid.clone());
                data.insert("name".into(), Value::String(format!("{} (old GFX Engine)", name)));
                std::fs::write(dest.join(&new_id).join("project.json"), pyjson::dumps_indent(&Value::Object(data), 1))?;
            }
        }
        done.insert(wid.clone(), Value::String(new_id.clone()));
        report.workspaces.push(new_id.clone());
        log(format!("Import: workspace {} from {} -> {}", wid, folder.display(), new_id), "info");
    }
    Ok(())
}

/// The old team list added to this one: teams here are kept as they are.
fn import_teams(src_lib: &Path, dest_lib: &Path, renamed: &Map<String, Value>, report: &mut Report) -> std::io::Result<()> {
    if !src_lib.join("teams.csv").is_file() {
        return Ok(());
    }
    let old = teams::read(src_lib); // (nothing written in the old app's folder)
    if old.is_empty() {
        return Ok(());
    }
    let path = dest_lib.join("teams.csv");
    if path.exists() {
        scc_core::safefile::keep_good_copy(&path);
    }
    let current = teams::read(dest_lib);
    let mut have: std::collections::HashSet<(String, String)> = current.iter().map(teams::key).collect();
    let fix = |p: &str| -> String {
        let r = &p["library/".len()..];
        renamed.get(r).map(pyjson::py_str).unwrap_or_else(|| r.to_string())
    };
    let mut added = vec![];
    for mut t in old {
        let k = teams::key(&t);
        if have.contains(&k) {
            continue;
        }
        have.insert(k);
        let logo = pyjson::py_str(&t["logo"]);
        if !logo.is_empty() && logo.starts_with("library/") {
            t["logo"] = Value::String(format!("library/{}", fix(&logo)));
        }
        if let Some(players) = t["players"].as_array_mut() {
            for p in players {
                let photo = p.get("photo").map(pyjson::py_str).unwrap_or_default();
                if photo.starts_with("library/") {
                    p["photo"] = Value::String(format!("library/{}", fix(&photo)));
                }
            }
        }
        added.push(t);
    }
    if added.is_empty() {
        return Ok(());
    }
    if path.is_file() {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let mut to = path.as_os_str().to_owned();
        to.push(format!(".before-import-{}", stamp));
        crate::backup::copy2(&path, Path::new(&to))?;
    }
    let n = added.len();
    let all: Vec<Value> = current.into_iter().chain(added).collect();
    teams::save(dest_lib, &all)?;
    report.teams += n;
    log(format!("Import: {} teams from {}", n, src_lib.display()), "info");
    Ok(())
}

fn import_engine(src: &Path, dest: &Path, mark: &mut Map<String, Value>, report: &mut Report) -> std::io::Result<()> {
    let mut done = match mark.remove("workspaces") {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    let r = import_workspaces(src, &dest.join("workspaces"), &mut done, report);
    mark.insert("workspaces".into(), Value::Object(done));
    r?;
    let (src_lib, dest_lib) = (src.join("library"), dest.join("library"));
    if src_lib.is_dir() {
        let renamed = copy_missing(&src_lib, &dest_lib, report, true, &["teams.csv"])?;
        import_teams(&src_lib, &dest_lib, &renamed, report)?;
    }
    // Settings: only the saved camera looks and the engine's name, and only
    // when this app has none. Never the open workspace, the network or the IDs.
    let old: Map<String, Value> =
        read_json(&src.join("settings.json")).into_iter().filter(|(k, _)| ENGINE_SETTINGS.contains(&k.as_str())).collect();
    if !old.is_empty() {
        merge_settings_data(old, &dest.join("settings.json"), report)?;
    }
    Ok(())
}

fn import_part(part: &str, src: &Path, dest: &Path, report: &mut Report) -> std::io::Result<()> {
    let mut skip: Vec<&str> = SETTINGS_FILES.to_vec();
    if part == "shell" {
        // (this PC's own: its settings, logs, what it imported)
        skip.extend(SHELL_SKIP);
        // The first start beside the Python app on this PC: its settings (what
        // this PC does, which parts run, the Control PC, its name) come too, so
        // it isn't set up again. Once this app has its own, they're never touched.
        let own = dest.join("settings.json");
        let old = read_json(&src.join("settings.json"));
        if !own.exists() && !old.is_empty() {
            write_json(&own, &Value::Object(old))?;
            report.settings += 1;
        }
        copy_missing(src, dest, report, false, &skip)?;
        return Ok(());
    }
    for name in SETTINGS_FILES {
        if src.join(name).is_file() {
            merge_settings_data(read_json(&src.join(name)), &dest.join(name), report)?;
        }
    }
    copy_missing(src, dest, report, false, &skip)?;
    Ok(())
}

// --- the whole thing ------------------------------------------------------------------

fn stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Imports every old folder found. again: also the ones imported before (it
/// still only adds). Returns what it did.
pub fn run(data_dir: &Path, extra: &[String], again: bool) -> Value {
    let mark_path = data_dir.join("shell").join(MARK);
    let mut marks = read_json(&mark_path);
    let mut out = json!({"sources": [], "teams": 0, "workspaces": [], "files": 0, "errors": []});
    let todo: Vec<(String, String)> = find_sources(data_dir, extra)
        .into_iter()
        .filter(|(p, f)| {
            again || !marks.get(&format!("{}|{}", p, norm(f))).and_then(|m| m.get("at")).map(pyjson::truthy).unwrap_or(false)
        })
        .collect();
    if !todo.is_empty() {
        // A copy of the data folder as it is, before anything is added.
        out["backup"] = match crate::backup::make(data_dir, "before-import") {
            Ok(Some(p)) => Value::String(p.to_string_lossy().into_owned()),
            _ => Value::Null,
        };
    }
    for (part, folder) in todo {
        let key = format!("{}|{}", part, norm(&folder));
        let mut mark = match marks.get(&key) {
            Some(Value::Object(m)) => m.clone(),
            _ => Map::new(),
        };
        let mut report = Report::default();
        let dest = data_dir.join(&part);
        let r = std::fs::create_dir_all(&dest).and_then(|_| {
            if part == "gfxengine" {
                import_engine(Path::new(&folder), &dest, &mut mark, &mut report)
            } else {
                import_part(&part, Path::new(&folder), &dest, &mut report)
            }
        });
        if let Err(e) = r {
            // one folder going wrong mustn't stop the app (or the others)
            log(format!("Import from {} failed: {:?}", folder, e), "error");
            out["errors"].as_array_mut().unwrap().push(Value::String(format!("{}: {}", folder, crate::net::py_oserror(&e))));
            continue;
        }
        mark.insert("at".into(), Value::String(stamp()));
        mark.insert("part".into(), Value::String(part.clone()));
        mark.insert("folder".into(), Value::String(folder.clone()));
        marks.insert(key, Value::Object(mark));
        let _ = write_json(&mark_path, &Value::Object(marks.clone()));
        out["sources"].as_array_mut().unwrap().push(json!({"part": part, "folder": folder, "teams": report.teams,
            "workspaces": report.workspaces, "files": report.files}));
        out["teams"] = json!(out["teams"].as_u64().unwrap_or(0) + report.teams as u64);
        for w in &report.workspaces {
            out["workspaces"].as_array_mut().unwrap().push(Value::String(w.clone()));
        }
        out["files"] = json!(out["files"].as_u64().unwrap_or(0) + report.files as u64);
        log(
            format!("Imported from {} ({}): {} teams, {} workspaces, {} files", folder, part, report.teams, report.workspaces.len(), report.files),
            "info",
        );
    }
    let has = |k: &str| out[k].as_array().map(|a| !a.is_empty()).unwrap_or(false);
    if has("sources") || has("errors") {
        let mut last = read_json(&mark_path);
        let mut l = Map::new();
        l.insert("at".into(), Value::String(stamp()));
        for (k, v) in out.as_object().unwrap() {
            l.insert(k.clone(), v.clone());
        }
        last.insert("_last".into(), Value::Object(l));
        let _ = write_json(&mark_path, &Value::Object(last));
    }
    out
}

/// What was imported, for Settings: {"folders": [...], "last": {...}}.
pub fn last(data_dir: &Path) -> Value {
    let marks = read_json(&data_dir.join("shell").join(MARK));
    let folders: Vec<Value> = marks
        .iter()
        .filter(|(k, m)| !k.starts_with('_') && m.is_object())
        .map(|(_, m)| json!({"part": m.get("part"), "folder": m.get("folder"), "at": m.get("at")}))
        .collect();
    json!({"folders": folders, "last": marks.get("_last").cloned().unwrap_or(Value::Null)})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, data: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    }
    fn rj(p: &Path) -> Value {
        pyjson::loads(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    struct T {
        _d: tempfile::TempDir,
        old: PathBuf,
        lol: PathBuf,
        data: PathBuf,
    }

    fn setup() -> T {
        let d = tempfile::tempdir().unwrap();
        let old = d.path().join("SCC GFX Engine");
        let data = d.path().join("SCC Broadcast Engine").join("data");
        let o = &old;
        let mut rows = vec!["Name,Short name,Logo,Colour,Game,Player 1 name,Player 1 headshot".to_string()];
        for i in 0..100 {
            rows.push(format!("Team {i},T{i},library/teams/t{i}.png,#112233,VALORANT,P{i},library/teams/p{i}.png"));
        }
        rows.push("Keep Me,OLD,library/teams/keep.png,#000000,VALORANT,,".into());
        write(&o.join("library/teams.csv"), (rows.join("\n") + "\n").as_bytes());
        for i in 0..100 {
            write(&o.join(format!("library/teams/t{i}.png")), format!("old{i}").as_bytes());
        }
        write(&o.join("library/teams/keep.png"), b"OLD LOGO");
        write(&o.join("library/fonts/Barlow.ttf"), b"font");
        write(&o.join("workspaces/scc-broadcast/project.json"), br#"{"name": "SCC Broadcast", "compositions": [1, 2, 3]}"#);
        write(&o.join("workspaces/scc-broadcast/assets/a.png"), b"a");
        write(&o.join("workspaces/lotd/project.json"), br#"{"name": "LOTD"}"#);
        write(&o.join("workspaces/.deleted/esm-1/project.json"), br#"{"name": "ESM"}"#);
        write(&o.join("settings.json"), br#"{"workspace": "scc-broadcast", "name": "Owen GFX", "engine_id": "oldid", "camera_looks": [{"name": "Day"}]}"#);
        write(&o.join("GFXEngine.exe"), b"exe");
        write(&o.join("_internal/x.dll"), b"dll");
        let n = data.join("gfxengine");
        write(&n.join("workspaces/scc-broadcast/project.json"), br#"{"name": "SCC Broadcast"}"#);
        write(&n.join("settings.json"), br#"{"workspace": "scc-broadcast", "name": "", "engine_id": "newid", "camera_looks": []}"#);
        write(&n.join("library/teams.csv"), b"Name,Short name,Logo,Colour,Game\nKeep Me,NEW,library/teams/keep.png,#ffffff,VALORANT\n");
        write(&n.join("library/teams/keep.png"), b"NEW LOGO");
        let lol = d.path().join("SCC LoL HUD");
        write(&lol.join("config.json"), br#"{"riot_id": "abc", "port": 1}"#);
        write(&lol.join("logos/x.png"), b"x");
        write(&data.join("lolhud/config.json"), br#"{"port": 2}"#);
        T { _d: d, old, lol, data }
    }

    fn snapshot(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        let mut out = std::collections::BTreeMap::new();
        fn walk(root: &Path, p: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
            for e in std::fs::read_dir(p).unwrap().flatten() {
                if e.path().is_dir() {
                    walk(root, &e.path(), out);
                } else {
                    out.insert(e.path().strip_prefix(root).unwrap().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap());
                }
            }
        }
        walk(root, root, &mut out);
        out
    }

    impl T {
        fn run(&self, again: bool) -> Value {
            run(&self.data, &[self.old.to_string_lossy().into_owned(), self.lol.to_string_lossy().into_owned()], again)
        }
    }

    #[test]
    fn imports_and_only_adds() {
        let t = setup();
        let before = snapshot(&t.old);
        let r = t.run(false);
        assert_eq!(r["teams"], 100);
        let n = t.data.join("gfxengine");
        let tm = teams::read(&n.join("library"));
        assert_eq!(tm.len(), 101);
        let keep = tm.iter().find(|x| x["name"] == "Keep Me").unwrap();
        assert_eq!(keep["short"], "NEW");
        let t5 = tm.iter().find(|x| x["name"] == "Team 5").unwrap();
        assert_eq!(t5["logo"], "library/teams/t5.png");
        assert_eq!(t5["players"][0]["photo"], "library/teams/p5.png");
        assert_eq!(std::fs::read(n.join("library/teams/keep.png")).unwrap(), b"NEW LOGO");
        assert_eq!(std::fs::read(n.join("library/teams/keep-old.png")).unwrap(), b"OLD LOGO");
        assert!(n.join("library/fonts/Barlow.ttf").is_file());
        assert_eq!(rj(&n.join("workspaces/scc-broadcast/project.json")), json!({"name": "SCC Broadcast"}));
        let old_ws = rj(&n.join("workspaces/scc-broadcast-2/project.json"));
        assert_eq!(old_ws["name"], "SCC Broadcast (old GFX Engine)");
        assert_eq!(old_ws["compositions"].as_array().unwrap().len(), 3);
        assert!(n.join("workspaces/scc-broadcast-2/assets/a.png").is_file());
        assert!(n.join("workspaces/lotd/project.json").is_file());
        assert!(!n.join("workspaces/.deleted").exists());
        let s = rj(&n.join("settings.json"));
        assert_eq!(s["engine_id"], "newid");
        assert_eq!(s["name"], "Owen GFX");
        assert_eq!(s["camera_looks"], json!([{"name": "Day"}]));
        assert_eq!(s["workspace"], "scc-broadcast");
        assert!(!n.join("GFXEngine.exe").exists());
        assert!(!n.join("_internal").exists());
        assert_eq!(rj(&t.data.join("lolhud/config.json")), json!({"port": 2, "riot_id": "abc"}));
        assert!(t.data.join("lolhud/logos/x.png").is_file());
        assert_eq!(snapshot(&t.old), before); // the old folders are exactly as they were
    }

    #[test]
    fn runs_once_and_again_adds_nothing_twice() {
        let t = setup();
        t.run(false);
        let r = t.run(false);
        assert_eq!(r["sources"], json!([]));
        let r = t.run(true);
        assert_eq!(r["teams"], 0);
        assert_eq!(r["workspaces"], json!([]));
        assert_eq!(r["files"], 0);
        let mut names: Vec<String> = std::fs::read_dir(t.data.join("gfxengine/workspaces"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["lotd", "scc-broadcast", "scc-broadcast-2"]);
        assert_eq!(last(&t.data)["folders"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn empty_new_app() {
        let t = setup();
        std::fs::remove_dir_all(t.data.join("gfxengine")).unwrap();
        let r = t.run(false);
        assert_eq!(r["teams"], 101);
        let n = t.data.join("gfxengine");
        assert!(n.join("workspaces/scc-broadcast/assets/a.png").is_file());
        assert!(rj(&n.join("settings.json")).get("workspace").is_none());
    }

    #[test]
    fn update_over_a_used_app_changes_nothing_of_it() {
        let t = setup();
        let n = t.data.join("gfxengine");
        let tournaments = json!({"active": "t2", "list": (1..6).map(|i| json!({"id": format!("t{i}"), "name": format!("Event {i}"), "data": {}})).collect::<Vec<_>>()});
        write(&n.join("workspaces/scc-broadcast/project.json"), pyjson::dumps(&json!({"name": "SCC Broadcast", "tournaments": tournaments})).as_bytes());
        write(&t.old.join("workspaces/cen/project.json"), br#"{"name": "CEN", "tournaments": {"active": "x", "list": [{"id": "x", "name": "NACE VARSITY"}]}}"#);
        write(&t.old.join("settings.json"), br#"{"workspace": "cen", "network_address": "10.0.0.5", "allow_network": false, "http_port": 9999}"#);
        let snap = snapshot(&t.data);
        let r = t.run(false);
        assert!(r["workspaces"].as_array().unwrap().contains(&json!("cen")));
        let s = rj(&n.join("settings.json"));
        assert_eq!(s["workspace"], "scc-broadcast");
        for k in ["network_address", "allow_network", "http_port"] {
            assert!(s.get(k).is_none());
        }
        assert_eq!(rj(&n.join("workspaces/scc-broadcast/project.json"))["tournaments"], tournaments);
        let sep = std::path::MAIN_SEPARATOR;
        let merged = [format!("gfxengine{sep}library{sep}teams.csv"), format!("gfxengine{sep}settings.json"), format!("lolhud{sep}config.json")];
        for (rel, data) in &snap {
            if !merged.contains(rel) {
                assert_eq!(&std::fs::read(t.data.join(rel)).unwrap(), data, "{}", rel);
            }
        }
        let backup = PathBuf::from(r["backup"].as_str().unwrap());
        assert!(backup.is_dir());
        for (rel, data) in &snap {
            assert_eq!(&std::fs::read(backup.join(rel)).unwrap(), data, "{}", rel);
        }
    }

    #[test]
    fn from_the_python_app_every_part_is_copied() {
        let d = tempfile::tempdir().unwrap();
        let py = d.path().join("SCC Broadcast Engine");
        let data = d.path().join("SCC Broadcast Engine RS").join("data");
        write(&py.join("data/eafchud/config.json"), br#"{"http_port": 8789, "teams": {"left": "A"}}"#);
        write(&py.join("data/shell/run-of-show.json"), br#"{"templates": []}"#);
        write(&py.join("data/shell/settings.json"), br#"{"setup_done": true}"#);
        write(&py.join("data/r6hud/logos/a.png"), b"a");
        write(&py.join("data/r6hud/config.json"), b"{}");
        write(&data.join("shell/settings.json"), br#"{"setup_done": false}"#);
        let before = snapshot(&py);
        let r = run(&data, &[py.to_string_lossy().into_owned()], false);
        assert_eq!(r["errors"], json!([]));
        assert_eq!(rj(&data.join("eafchud/config.json"))["teams"]["left"], "A");
        assert!(data.join("shell/run-of-show.json").is_file());
        assert_eq!(rj(&data.join("shell/settings.json"))["setup_done"], false); // (this PC's own)
        assert!(data.join("r6hud/logos/a.png").is_file());
        assert!(r["backup"].is_string());
        assert_eq!(snapshot(&py), before); // never written into

        // The very first start (this app has no settings yet): the Python app's come too.
        let fresh = d.path().join("fresh").join("data");
        std::fs::create_dir_all(&fresh).unwrap();
        let r = run(&fresh, &[py.to_string_lossy().into_owned()], false);
        assert_eq!(r["errors"], json!([]));
        assert_eq!(rj(&fresh.join("shell/settings.json"))["setup_done"], true);
        assert_eq!(snapshot(&py), before);
    }

    #[test]
    fn names() {
        assert_eq!(old_name("/a/b/keep.png", 1), "/a/b/keep-old.png");
        assert_eq!(old_name("/a/b/.hidden", 2), "/a/b/.hidden-old2");
        assert_eq!(old_name("/a/b.c/x.tar.gz", 1), "/a/b.c/x.tar-old.gz");
    }
}
