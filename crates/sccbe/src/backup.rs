//! Port of sccbe/backup.py: backups of the data folder, made before anything
//! changes it on its own: the first start of a new version (each part may
//! upgrade its files then) and every import of the old apps' data.
//!
//! ```text
//! data/_backups/<date>-<why>/<part>/...     a copy of data/ as it was
//! data/_backups/<date>-<why>/README.txt     what it is, how to put it back
//! data/_backups/last-version.txt            the version that last started
//! ```
//!
//! Big files (videos over [`BIG`] bytes) are left out: they're listed in the
//! README and are never changed by an update. The newest [`KEEP`] backups
//! are kept.

use crate::log::log;
use regex::Regex;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "_backups";
pub const KEEP: usize = 10;
pub const BIG: u64 = 50 * 1024 * 1024;
const SKIP_DIRS: [&str; 5] = [FOLDER, "parts", "_update", "frames", "__pycache__"];

pub fn backups_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(FOLDER)
}

fn has_data(data_dir: &Path) -> bool {
    match std::fs::read_dir(data_dir) {
        Ok(rd) => rd.flatten().any(|e| e.file_name() != FOLDER),
        Err(_) => false,
    }
}

/// `shutil.copy2`: the file and its modification time.
pub fn copy2(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::copy(src, dest)?;
    if let Ok(m) = std::fs::metadata(src).and_then(|m| m.modified()) {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(dest) {
            let _ = f.set_modified(m);
        }
    }
    Ok(())
}

fn walk(root: &Path, rel: &Path, out: &mut Vec<PathBuf>, top_skip: &[&str]) {
    let Ok(rd) = std::fs::read_dir(root.join(rel)) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    let mut dirs = vec![];
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let ft = match e.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        let is_dir = ft.is_dir() || (ft.is_symlink() && e.path().is_dir());
        if is_dir {
            if (rel.as_os_str().is_empty() && top_skip.contains(&name.as_str())) || name == "__pycache__" {
                continue;
            }
            dirs.push(rel.join(&name));
        } else {
            out.push(rel.join(&name));
        }
    }
    for d in dirs {
        walk(root, &d, out, top_skip);
    }
}

/// Copies data_dir into `_backups/<date>-<why>`. Returns the folder (None
/// when there's nothing to back up).
pub fn make(data_dir: &Path, why: &str) -> std::io::Result<Option<PathBuf>> {
    if !has_data(data_dir) {
        return Ok(None);
    }
    let re = Regex::new(r"[^A-Za-z0-9.]+").unwrap();
    let mut why: String = re.replace_all(why, "-").trim_matches('-').chars().take(40).collect();
    if why.is_empty() {
        why = "backup".into();
    }
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H%M%S").to_string();
    let mut dest = backups_dir(data_dir).join(format!("{}-{}", stamp, why));
    let mut n = 2;
    while dest.exists() {
        dest = backups_dir(data_dir).join(format!("{}-{}-{}", stamp, why, n));
        n += 1;
    }
    let mut files = vec![];
    walk(data_dir, Path::new(""), &mut files, &SKIP_DIRS);
    let mut skipped: Vec<String> = vec![];
    let mut count = 0;
    for rel in files {
        let name = rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.ends_with(".tmp") || name.ends_with(".log") {
            continue;
        }
        let src = data_dir.join(&rel);
        let rel_s = rel.to_string_lossy().into_owned();
        let r = (|| -> std::io::Result<bool> {
            if std::fs::metadata(&src)?.len() > BIG {
                return Ok(false);
            }
            let to = dest.join(&rel);
            if let Some(p) = to.parent() {
                std::fs::create_dir_all(p)?;
            }
            copy2(&src, &to)?;
            Ok(true)
        })();
        match r {
            Ok(true) => count += 1,
            Ok(false) => skipped.push(rel_s),
            Err(e) => skipped.push(format!("{} ({})", rel_s, crate::net::py_oserror(&e))),
        }
    }
    std::fs::create_dir_all(&dest)?;
    let mut text = format!(
        "SCC Broadcast Engine data, backed up {} ({}).\n\nTo put it back: close SCC Broadcast Engine, then copy the folders in here\n(gfxengine, shell, ...) over the ones in {}.\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        why,
        data_dir.display()
    );
    if !skipped.is_empty() {
        text.push_str(&format!("\nNot copied (big video files, never changed by updates):\n{}\n", skipped.join("\n")));
    }
    std::fs::write(dest.join("README.txt"), text)?;
    log(format!("Backed up the data folder ({} files) to {}", count, dest.display()), "info");
    trim(data_dir);
    Ok(Some(dest))
}

fn trim(data_dir: &Path) {
    let root = backups_dir(data_dir);
    let Ok(rd) = std::fs::read_dir(&root) else { return };
    let mut old: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| (e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), e.path()))
        .collect();
    old.sort();
    if old.len() > KEEP {
        for (_, d) in &old[..old.len() - KEEP] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

/// A backup when this is the first start of another version than last time.
pub fn on_start(data_dir: &Path, version: &str) -> std::io::Result<Option<PathBuf>> {
    let marker = backups_dir(data_dir).join("last-version.txt");
    let last = std::fs::read_to_string(&marker).map(|s| s.trim().to_string()).unwrap_or_default();
    if last == version {
        return Ok(None);
    }
    let why = format!("before-{}{}", version, if last.is_empty() { String::new() } else { format!("-from-{}", last) });
    let dest = make(data_dir, &why)?;
    std::fs::create_dir_all(backups_dir(data_dir))?;
    std::fs::write(&marker, version)?;
    Ok(dest)
}

pub fn listing(data_dir: &Path) -> Value {
    let root = backups_dir(data_dir);
    let mut names: Vec<String> = match std::fs::read_dir(&root) {
        Ok(rd) => rd.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
        Err(_) => vec![],
    };
    names.sort();
    names.reverse();
    json!({"folder": root.to_string_lossy(), "backups": names})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn once_per_version_and_kept() {
        let d = tempfile::tempdir().unwrap();
        let data = d.path();
        assert!(on_start(data, "v1.0.50").unwrap().is_none()); // nothing to back up yet
        write(&data.join("gfxengine/workspaces/w/project.json"), r#"{"name": "W"}"#);
        write(&data.join("shell/parts/lol.log"), "log");
        let first = on_start(data, "v1.0.51").unwrap().unwrap();
        assert!(first.join("gfxengine/workspaces/w/project.json").is_file());
        assert!(!first.join("shell/parts").exists());
        assert!(on_start(data, "v1.0.51").unwrap().is_none()); // same version: no new one
        for i in 52..52 + KEEP + 3 {
            assert!(on_start(data, &format!("v1.0.{}", i)).unwrap().is_some());
        }
        let names = listing(data)["backups"].as_array().unwrap().clone();
        assert_eq!(names.len(), KEEP);
        for n in names {
            assert!(!backups_dir(data).join(n.as_str().unwrap()).join("_backups").exists());
        }
    }
}
