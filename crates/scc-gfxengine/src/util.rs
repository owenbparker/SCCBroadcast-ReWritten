//! `shutil` / `os` helpers the GFX Engine's modules use: copytree, move,
//! rmtree, walk (sorted like the Python's loops), mtime.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// `shutil.copytree(src, dest, dirs_exist_ok=True)` (copy2: times kept where the OS lets).
pub fn copy_tree(src: &Path, dest: &Path) -> io::Result<()> {
    copy_tree_filtered(src, dest, &|_| true)
}

/// copytree with a filter on names (false: left out).
pub fn copy_tree_filtered(src: &Path, dest: &Path, keep: &dyn Fn(&str) -> bool) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().to_string();
        if !keep(&name) {
            continue;
        }
        let from = e.path();
        let to = dest.join(&name);
        if e.file_type()?.is_dir() {
            copy_tree_filtered(&from, &to, keep)?;
        } else {
            copy2(&from, &to)?;
        }
    }
    Ok(())
}

/// `shutil.copy2`: the bytes and the modified time.
pub fn copy2(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to)?;
    if let Ok(m) = fs::metadata(from).and_then(|m| m.modified()) {
        if let Ok(f) = fs::OpenOptions::new().write(true).open(to) {
            let _ = f.set_modified(m);
        }
    }
    Ok(())
}

/// `shutil.move`: a rename, or copy + delete across disks.
pub fn move_path(from: &Path, to: &Path) -> io::Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    if from.is_dir() {
        copy_tree(from, to)?;
        fs::remove_dir_all(from)
    } else {
        copy2(from, to)?;
        fs::remove_file(from)
    }
}

/// `shutil.rmtree(path, ignore_errors=True)`.
pub fn rmtree(p: &Path) {
    let _ = fs::remove_dir_all(p);
}

/// `os.walk(root)`: every file under root (folders in sorted order, files sorted).
/// skip_dir(name): folders left out.
pub fn walk_files(root: &Path, skip_dir: &dyn Fn(&str) -> bool) -> Vec<PathBuf> {
    let mut out = vec![];
    fn go(d: &Path, skip: &dyn Fn(&str) -> bool, out: &mut Vec<PathBuf>) {
        let Ok(rd) = fs::read_dir(d) else { return };
        let mut files = vec![];
        let mut dirs = vec![];
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            match e.file_type() {
                Ok(t) if t.is_dir() => {
                    if !skip(&name) {
                        dirs.push(name)
                    }
                }
                Ok(_) => files.push(name),
                Err(_) => {}
            }
        }
        files.sort();
        dirs.sort();
        for f in files {
            out.push(d.join(f));
        }
        for x in dirs {
            go(&d.join(x), skip, out);
        }
    }
    go(root, skip_dir, &mut out);
    out
}

/// `os.path.getmtime(path)` as seconds.
pub fn mtime(p: &Path) -> f64 {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// `os.path.relpath(path, root)` with / separators.
pub fn rel_slash(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
}

/// The sorted names in a folder (`sorted(os.listdir(d))`).
pub fn listdir(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(d)
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// A temp folder made in `dir` (or the system's) with a prefix (`tempfile.mkdtemp`).
pub fn mkdtemp(prefix: &str, dir: Option<&Path>) -> io::Result<PathBuf> {
    let b = tempfile::Builder::new().prefix(prefix).tempdir_in(dir.map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir))?;
    Ok(b.keep())
}

/// A temp file (`tempfile.mkstemp(dir, suffix)`): its path (the file is made, empty).
pub fn mkstemp(dir: Option<&Path>, suffix: &str) -> io::Result<PathBuf> {
    let f = tempfile::Builder::new()
        .suffix(suffix)
        .tempfile_in(dir.map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir))?;
    let (_, p) = f.keep().map_err(|e| e.error)?;
    Ok(p)
}

/// `hostname()` (`socket.gethostname()`).
pub fn hostname() -> String {
    gethostname::gethostname().to_string_lossy().to_string()
}
