//! Port of apps/multistream/multistream/config.py: where the app's files
//! are, and its ports.

use std::path::{Path, PathBuf};

pub const PORT: u16 = 8775; // the control panel
pub const RTMP_PORT: u16 = 1935; // where OBS streams to
pub const API_PORT: u16 = 9987; // MediaMTX's API (this PC only)

/// `RESOURCE_DIR`: read-only files shipped with the app (the page, MediaMTX
/// and FFmpeg): `apps/multistream` in the resources.
pub fn resource_dir() -> PathBuf {
    scc_core::paths::part_resources("multistream")
}

/// `DATA_DIR`: things the app writes (settings, MediaMTX's config): data/multistream.
pub fn data_dir() -> PathBuf {
    scc_core::paths::data_root().join("multistream")
}

/// `WEB_DIR`
pub fn web_dir() -> PathBuf {
    resource_dir().join("web")
}

/// `BIN_DIR`
pub fn bin_dir() -> PathBuf {
    resource_dir().join("bin")
}

/// `SETTINGS_FILE`
pub fn settings_file() -> PathBuf {
    data_dir().join("config.json")
}

fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{}.exe", name)
    } else {
        name.to_string()
    }
}

/// `shutil.which(name)`: the program on PATH (on Windows also with the
/// PATHEXT extensions), or None.
pub fn which(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    // (a path with a folder in it is checked as it is)
    if p.parent().map(|d| !d.as_os_str().is_empty()).unwrap_or(false) {
        return runnable(p).then(|| p.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        let mut v: Vec<String> = pathext.split(';').filter(|e| !e.is_empty()).map(|e| e.to_string()).collect();
        let lower = name.to_ascii_lowercase();
        if v.iter().any(|e| lower.ends_with(&e.to_ascii_lowercase())) {
            v.insert(0, String::new());
        }
        v
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let cand = dir.join(format!("{}{}", name, ext));
            if runnable(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

fn runnable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else { return false };
    if meta.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// `tool(name)`: path to a bundled program (bin/mediamtx.exe,
/// bin/ffmpeg.exe), or the one on PATH when running from source without
/// bin/. (The Rust release may also carry them in the app's `tools` folder
/// or beside the exe, as the app's smoke test looks for them: those come
/// after the Python's bin/ and before PATH.)
pub fn tool(name: &str) -> String {
    let exe = exe_name(name);
    let bundled = bin_dir().join(&exe);
    if bundled.is_file() {
        return bundled.to_string_lossy().into_owned();
    }
    let app = scc_core::paths::app_dir();
    let res = scc_core::paths::resource_root();
    for cand in [app.join("tools").join(&exe), app.join(&exe), res.join("tools").join(&exe)] {
        if cand.is_file() {
            return cand.to_string_lossy().into_owned();
        }
    }
    match which(name) {
        Some(p) => p.to_string_lossy().into_owned(),
        None => bundled.to_string_lossy().into_owned(),
    }
}
