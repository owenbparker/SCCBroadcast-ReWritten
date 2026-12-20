//! Port of apps/valhud/valhud/fonts.py: the fonts installed on this PC, for
//! the HUD's player cam name and K / D / A.
//!
//! Each font file's family and style are read from the file itself (its
//! name table, as FreeType reads it for Pillow's `getname()`); a family's
//! regular style is the one served (at /fonts/local/<family>), so the
//! overlay shows the font even in OBS / vMix on another PC that doesn't
//! have it.

use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const REGULAR: [&str; 6] = ["regular", "normal", "book", "roman", "medium", ""];

pub fn font_dirs() -> Vec<PathBuf> {
    if cfg!(windows) {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        return vec![Path::new(&windir).join("Fonts"), Path::new(&local).join("Microsoft").join("Windows").join("Fonts")];
    }
    let home = std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("~"));
    vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
        home.join(".fonts"),
        home.join(".local").join("share").join("fonts"),
        PathBuf::from("/Library/Fonts"),
        home.join("Library").join("Fonts"),
    ]
}

/// A name from the font's name table, as FreeType picks it: Windows
/// Unicode English (US) first, then any Windows Unicode, then Apple Roman
/// English.
fn name_of(face: &ttf_parser::Face, id: u16) -> Option<String> {
    let names = face.names();
    let mut best: Option<(u8, String)> = None;
    for n in names {
        if n.name_id != id {
            continue;
        }
        let rank = match (n.platform_id, n.encoding_id, n.language_id) {
            (ttf_parser::PlatformId::Windows, 1 | 10, 0x409) => 0,
            (ttf_parser::PlatformId::Windows, 1 | 10, _) => 1,
            (ttf_parser::PlatformId::Unicode, _, _) => 2,
            (ttf_parser::PlatformId::Macintosh, 0, 0) => 3,
            _ => continue,
        };
        let text = if n.platform_id == ttf_parser::PlatformId::Macintosh {
            Some(n.name.iter().map(|&b| b as char).collect::<String>())
        } else {
            n.to_string()
        };
        if let Some(t) = text {
            if best.as_ref().map(|b| rank < b.0).unwrap_or(true) {
                best = Some((rank, t));
            }
        }
    }
    best.map(|b| b.1)
}

/// (family, style) of a font file (the first face of a collection), or None.
pub fn family_style(path: &Path) -> Option<(String, String)> {
    let data = std::fs::read(path).ok()?;
    let face = ttf_parser::Face::parse(&data, 0).ok()?;
    // (an outline font: bitmap-only files are left out, as Pillow can't size them)
    if face.number_of_glyphs() == 0 {
        return None;
    }
    let family = name_of(&face, 16).or_else(|| name_of(&face, 1))?;
    let style = name_of(&face, 17).or_else(|| name_of(&face, 2)).unwrap_or_default();
    Some((family, style))
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    let mut subdirs = Vec::new();
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            subdirs.push(p);
        } else {
            out.push(p);
        }
    }
    for d in subdirs {
        walk(&d, out);
    }
}

fn scan(dirs: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let mut found: BTreeMap<String, (usize, PathBuf)> = BTreeMap::new();
    for base in dirs {
        let mut files = Vec::new();
        walk(base, &mut files);
        for path in files {
            let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !(name.ends_with(".ttf") || name.ends_with(".otf") || name.ends_with(".ttc")) {
                continue;
            }
            let Some((family, style)) = family_style(&path) else { continue };
            if family.is_empty() {
                continue;
            }
            let style = style.trim().to_lowercase();
            let rank = REGULAR.iter().position(|r| *r == style).unwrap_or(REGULAR.len() + style.chars().count());
            if found.get(&family).map(|(r, _)| rank < *r).unwrap_or(true) {
                found.insert(family, (rank, path));
            }
        }
    }
    found.into_iter().map(|(f, (_, p))| (f, p)).collect()
}

fn cache() -> &'static Mutex<Option<BTreeMap<String, PathBuf>>> {
    static C: OnceLock<Mutex<Option<BTreeMap<String, PathBuf>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// `installed(refresh, dirs)`: {family: file} of the fonts installed here
/// (scanned once).
pub fn installed(refresh: bool, dirs: Option<&[PathBuf]>) -> BTreeMap<String, PathBuf> {
    let mut c = cache().lock();
    if let Some(d) = dirs {
        return scan(d);
    }
    if c.is_none() || refresh {
        *c = Some(scan(&font_dirs()));
    }
    c.clone().unwrap_or_default()
}

/// `families()`: sorted by lower-case name.
pub fn families() -> Vec<String> {
    let mut f: Vec<String> = installed(false, None).into_keys().collect();
    f.sort_by_key(|a| a.to_lowercase());
    f
}

pub fn path_of(family: &str) -> Option<PathBuf> {
    installed(false, None).get(family).cloned()
}
