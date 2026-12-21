//! Finding Steam and Counter-Strike 2 on this PC: Steam's folder (the
//! registry on Windows), its library folders (libraryfolders.vdf, any
//! drive), CS2's folder (appmanifest_730.acf), and CS2's display mode
//! (cs2_video.txt in Steam's userdata).

use crate::vdf;
use std::path::{Path, PathBuf};

pub const CS2_APP_ID: &str = "730";

/// Steam's folder: the registry (HKCU SteamPath, then HKLM InstallPath),
/// else the usual places.
pub fn steam_dir() -> Option<PathBuf> {
    let mut cands: Vec<PathBuf> = registry_steam().into_iter().map(PathBuf::from).collect();
    if cfg!(windows) {
        cands.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
        cands.push(PathBuf::from(r"C:\Program Files\Steam"));
    } else if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        cands.push(home.join(".steam/steam"));
        cands.push(home.join(".local/share/Steam"));
    }
    cands.into_iter().find(|p| p.join("steamapps").is_dir())
}

#[cfg(windows)]
fn registry_steam() -> Vec<String> {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::*;
    let read = |hive: HKEY, path: &str, value: &str| -> Option<String> {
        let mut buf = vec![0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(hive, &HSTRING::from(path), &HSTRING::from(value), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size))
        };
        if r.is_err() {
            return None;
        }
        let n = (size as usize / 2).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..n.min(buf.len())]).replace('/', "\\"))
    };
    [
        read(HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
        read(HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
        read(HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath"),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(not(windows))]
fn registry_steam() -> Vec<String> {
    Vec::new()
}

/// Every Steam library folder (Steam's own first).
pub fn library_folders(steam: &Path) -> Vec<PathBuf> {
    let mut out = vec![steam.to_path_buf()];
    let file = steam.join("steamapps").join("libraryfolders.vdf");
    if let Ok(text) = std::fs::read_to_string(&file) {
        let v = vdf::parse(&text);
        if let Some(folders) = vdf::get_ci(&v, "libraryfolders").and_then(|f| f.as_object()) {
            for (_, f) in folders {
                if let Some(p) = vdf::get_ci(f, "path").and_then(|p| p.as_str()) {
                    let p = PathBuf::from(p);
                    if !out.iter().any(|o| same_path(o, &p)) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
    n(a) == n(b)
}

/// CS2's folder (the one holding `game/`), from the library that has
/// appmanifest_730.acf.
pub fn find_cs2(steam: &Path) -> Option<PathBuf> {
    for lib in library_folders(steam) {
        let apps = lib.join("steamapps");
        let manifest = apps.join(format!("appmanifest_{}.acf", CS2_APP_ID));
        let installdir = std::fs::read_to_string(&manifest)
            .ok()
            .and_then(|t| vdf::str_at(&vdf::parse(&t), &["AppState", "installdir"]))
            .unwrap_or_else(|| "Counter-Strike Global Offensive".into());
        let dir = apps.join("common").join(installdir);
        if is_cs2(&dir) {
            return Some(dir);
        }
    }
    None
}

/// A CS2 folder: has game/csgo.
pub fn is_cs2(dir: &Path) -> bool {
    dir.join("game").join("csgo").is_dir()
}

/// Where CS2 reads cfg files (the GSI file and the observer cfg go here).
pub fn cfg_dir(cs2: &Path) -> PathBuf {
    cs2.join("game").join("csgo").join("cfg")
}

/// cs2.exe.
pub fn cs2_exe(cs2: &Path) -> PathBuf {
    cs2.join("game").join("bin").join("win64").join("cs2.exe")
}

/// steam.exe (steam.sh elsewhere).
pub fn steam_exe(steam: &Path) -> PathBuf {
    if cfg!(windows) {
        steam.join("steam.exe")
    } else {
        steam.join("steam.sh")
    }
}

/// CS2's display mode from the newest cs2_video.txt in Steam's userdata:
/// ("fullscreen" | "windowed fullscreen" | "windowed", the file).
pub fn video_mode(steam: &Path) -> Option<(String, PathBuf)> {
    let users = std::fs::read_dir(steam.join("userdata")).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for u in users.flatten() {
        let f = u.path().join(CS2_APP_ID).join("local").join("cfg").join("cs2_video.txt");
        if let Ok(meta) = std::fs::metadata(&f) {
            let t = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            if best.as_ref().map(|(b, _)| t > *b).unwrap_or(true) {
                best = Some((t, f));
            }
        }
    }
    let (_, file) = best?;
    let text = std::fs::read_to_string(&file).ok()?;
    Some((mode_of(&text), file))
}

/// The display mode a cs2_video.txt says.
pub fn mode_of(text: &str) -> String {
    let v = vdf::parse(text);
    let root = v.as_object().and_then(|o| o.values().next()).cloned().unwrap_or_default();
    let on = |k: &str| vdf::get_ci(&root, k).and_then(|x| x.as_str()).map(|s| s.trim() == "1").unwrap_or(false);
    if on("setting.fullscreen") {
        "fullscreen".into()
    } else if on("setting.nowindowborder") {
        "windowed fullscreen".into()
    } else {
        "windowed".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_cs2_in_a_second_library() {
        let d = tempfile::tempdir().unwrap();
        let steam = d.path().join("Steam");
        let lib = d.path().join("Lib2");
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        std::fs::create_dir_all(lib.join("steamapps/common/Counter-Strike Global Offensive/game/csgo/cfg")).unwrap();
        std::fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            format!("\"libraryfolders\"\n{{\n \"0\" {{ \"path\" \"{}\" }}\n \"1\" {{ \"path\" \"{}\" }}\n}}", steam.display(), lib.display()).replace('\\', "\\\\"),
        )
        .unwrap();
        std::fs::write(lib.join("steamapps/appmanifest_730.acf"), "\"AppState\" { \"appid\" \"730\" \"installdir\" \"Counter-Strike Global Offensive\" }").unwrap();
        let cs2 = find_cs2(&steam).unwrap();
        assert!(cs2.ends_with("Counter-Strike Global Offensive"));
        assert!(cfg_dir(&cs2).is_dir());
    }

    #[test]
    fn display_modes() {
        assert_eq!(mode_of("\"video.cfg\" { \"setting.fullscreen\" \"1\" \"setting.nowindowborder\" \"0\" }"), "fullscreen");
        assert_eq!(mode_of("\"video.cfg\" { \"setting.fullscreen\" \"0\" \"setting.nowindowborder\" \"1\" }"), "windowed fullscreen");
        assert_eq!(mode_of("\"video.cfg\" { \"setting.fullscreen\" \"0\" }"), "windowed");
    }
}
