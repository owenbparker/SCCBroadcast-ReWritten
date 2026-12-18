//! Where things are. The same layout as the Python app, so the Rust app reads
//! the same data folder and serves the same web files:
//!
//! ```text
//! <app dir>/SCCBroadcastEngine.exe
//! <app dir>/_internal/            resources (replaced on every update)
//!     web/                        the top bar, Home and Settings pages
//!     apps/<part>/web/            each part's own pages
//!     apps/<part>/<pkg>/...       each part's other files (reader templates, ...)
//! <app dir>/data/                 everything that's the user's (kept by updates)
//!     shell/ gfxengine/ lolhud/ ...
//! ```
//!
//! * `SCCBE_DATA` overrides the data folder (the Python app sets it too).
//! * `SCCBE_RESOURCES` overrides the resource folder. In development point it
//!   at a checkout of owenbparker/SCCBroadcastEngine: its layout is the same.
//!   Without it, `<app dir>/_internal` is used, else the folder holding the
//!   exe if it has `web/`, else (running from `cargo`) `../sccbroadcastengine`
//!   next to this repository.

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The folder the app is installed in (holds the exe and `data/`).
pub fn app_dir() -> PathBuf {
    if let Ok(d) = std::env::var("SCCBE_APP_DIR") {
        return PathBuf::from(d);
    }
    exe_dir()
}

/// The resource root (`web/`, `apps/<part>/...`).
pub fn resource_root() -> &'static Path {
    static R: OnceLock<PathBuf> = OnceLock::new();
    R.get_or_init(|| {
        if let Ok(d) = std::env::var("SCCBE_RESOURCES") {
            return PathBuf::from(d);
        }
        let app = app_dir();
        for cand in [app.join("_internal"), app.clone()] {
            if cand.join("web").is_dir() || cand.join("apps").is_dir() {
                return cand;
            }
        }
        // cargo run / cargo test: the SCCBE checkout beside this repository.
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        for up in manifest.ancestors() {
            let c = up.join("sccbroadcastengine");
            if c.join("apps").is_dir() {
                return c;
            }
            let c = up.join("SCCBroadcastEngine");
            if c.join("apps").is_dir() {
                return c;
            }
        }
        app.join("_internal")
    })
}

/// The data root (`data/`).
pub fn data_root() -> PathBuf {
    if let Ok(d) = std::env::var("SCCBE_DATA") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    app_dir().join("data")
}

/// `apps/<folder>` in the resources (e.g. `part_resources("valhud")`).
pub fn part_resources(folder: &str) -> PathBuf {
    resource_root().join("apps").join(folder)
}

/// `apps/<folder>/web`.
pub fn part_web(folder: &str) -> PathBuf {
    part_resources(folder).join("web")
}

/// `data/<folder>`, made if it isn't there.
pub fn part_data(folder: &str) -> PathBuf {
    let d = data_root().join(folder);
    let _ = std::fs::create_dir_all(&d);
    d
}

/// The shell's own web folder (`web/`).
pub fn shell_web() -> PathBuf {
    resource_root().join("web")
}

/// `base` joined with the URL path `rel`, or None when `rel` climbs out of
/// `base` (`..`, an absolute path, a drive) or the file isn't there. The
/// same as every Python part's `web_file`.
pub fn safe_join(base: &Path, rel: &str) -> Option<PathBuf> {
    let p = safe_join_any(base, rel)?;
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

/// Like [`safe_join`] but the file needn't exist (for writing).
pub fn safe_join_any(base: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    let mut out = base.to_path_buf();
    let mut depth = 0usize;
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(c) => {
                let s = c.to_string_lossy();
                if s.contains(':') {
                    return None;
                }
                out.push(c);
                depth += 1;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return None;
                }
                out.pop();
                depth -= 1;
            }
            _ => return None,
        }
    }
    if depth == 0 {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn joins() {
        let b = Path::new("/srv/web");
        assert_eq!(safe_join_any(b, "/a/b.html"), Some(PathBuf::from("/srv/web/a/b.html")));
        assert_eq!(safe_join_any(b, "a/../b.html"), Some(PathBuf::from("/srv/web/b.html")));
        assert_eq!(safe_join_any(b, "../x"), None);
        assert_eq!(safe_join_any(b, "a/../../x"), None);
        assert_eq!(safe_join_any(b, "C:/x"), None);
        assert_eq!(safe_join_any(b, "/"), None);
        assert_eq!(safe_join_any(b, "a\\..\\..\\x"), None);
    }
}
