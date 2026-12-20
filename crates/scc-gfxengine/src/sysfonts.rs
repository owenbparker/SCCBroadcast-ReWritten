//! Port of apps/gfxengine/gfxengine/sysfonts.py: fonts installed on this PC
//! (Windows' Fonts folder, fonts installed "for this user only", the usual
//! folders on macOS / Linux), listed like added fonts with "system": true,
//! "local" (CSS local() names) and "path" ("sysfonts/<n>/<file>", served by
//! the engine only from these folders). Names come from the files' name /
//! OS/2 tables, cached by size and time in library/system-fonts.json.

use crate::fonts::{mac_roman, utf16be};
use crate::py::{self, g, list};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const EXTS: [&str; 4] = [".ttf", ".otf", ".ttc", ".otc"];
pub const CACHE_FILE: &str = "system-fonts.json";
pub const URL_PREFIX: &str = "sysfonts/";

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default())
}

/// The folders installed fonts are in, on this PC.
pub fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![];
    if cfg!(windows) {
        let windir = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot")).unwrap_or_else(|| r"C:\Windows".into());
        dirs.push(PathBuf::from(windir).join("Fonts"));
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| home().join("AppData").join("Local"));
        dirs.push(local.join("Microsoft").join("Windows").join("Fonts"));
    } else if cfg!(target_os = "macos") {
        dirs.extend([PathBuf::from("/System/Library/Fonts"), PathBuf::from("/Library/Fonts"), home().join("Library/Fonts")]);
    } else {
        dirs.extend([
            PathBuf::from("/usr/share/fonts"),
            PathBuf::from("/usr/local/share/fonts"),
            home().join(".local/share/fonts"),
            home().join(".fonts"),
        ]);
    }
    dirs
}

/// Font files Windows has registered (installers can put them anywhere).
#[cfg(windows)]
fn registry_files() -> Vec<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::*;
    let mut out = vec![];
    let key_path: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts\0".encode_utf16().collect();
    for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let mut key = HKEY::default();
        unsafe {
            if RegOpenKeyExW(hive, PCWSTR(key_path.as_ptr()), Some(0), KEY_READ, &mut key).is_err() {
                continue;
            }
            let mut i = 0u32;
            loop {
                let mut name = [0u16; 512];
                let mut name_len = name.len() as u32;
                let mut data = vec![0u8; 2048];
                let mut data_len = data.len() as u32;
                let mut kind = REG_VALUE_TYPE::default();
                let r = RegEnumValueW(
                    key,
                    i,
                    Some(windows::core::PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut kind.0 as *mut u32),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                );
                if r.is_err() {
                    break;
                }
                i += 1;
                if kind == REG_SZ || kind == REG_EXPAND_SZ {
                    let units: Vec<u16> = data[..data_len as usize].chunks(2).map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect();
                    let s = String::from_utf16_lossy(&units).trim_end_matches('\0').to_string();
                    let p = PathBuf::from(&s);
                    if p.is_absolute() {
                        out.push(p);
                    }
                }
            }
            let _ = RegCloseKey(key);
        }
    }
    out
}

#[cfg(not(windows))]
fn registry_files() -> Vec<PathBuf> {
    vec![]
}

fn has_ext(p: &Path) -> bool {
    let l = p.to_string_lossy().to_lowercase();
    EXTS.iter().any(|e| l.ends_with(e))
}

/// Every installed font file (each once).
pub fn font_files() -> Vec<PathBuf> {
    files_in(&font_dirs(), true)
}

/// The font files in these folders (and Windows' registered ones when `registry`).
fn files_in(dirs: &[PathBuf], registry: bool) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    let mut add = |p: PathBuf| {
        let abs = std::path::absolute(&p).unwrap_or_else(|_| p.clone());
        let key = if cfg!(windows) { abs.to_string_lossy().to_lowercase() } else { abs.to_string_lossy().into_owned() };
        if !seen.contains(&key) && has_ext(&p) && p.is_file() {
            seen.insert(key);
            out.push(p);
        }
    };
    for d in dirs {
        for f in crate::util::walk_files(d, &|n| n.starts_with('.')) {
            add(f);
        }
    }
    if registry {
        for p in registry_files() {
            add(p);
        }
    }
    out
}

fn be16(d: &[u8], i: usize) -> Option<u16> {
    d.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn be32(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn tables(f: &mut std::fs::File, offset: u64) -> std::io::Result<HashMap<[u8; 4], (u64, u64)>> {
    f.seek(SeekFrom::Start(offset))?;
    let mut head = [0u8; 12];
    if f.read_exact(&mut head).is_err() {
        return Ok(HashMap::new());
    }
    let num = u16::from_be_bytes([head[4], head[5]]) as usize;
    let mut raw = vec![0u8; 16 * num];
    let n = f.read(&mut raw)?;
    raw.truncate(n);
    let mut out = HashMap::new();
    for i in 0..num {
        let r = 16 * i;
        let (Some(tag), Some(off), Some(len)) = (raw.get(r..r + 4), be32(&raw, r + 8), be32(&raw, r + 12)) else {
            return Err(std::io::Error::other("unpack requires a buffer of 16 bytes"));
        };
        out.insert([tag[0], tag[1], tag[2], tag[3]], (off as u64, len as u64));
    }
    Ok(out)
}

fn read_at(f: &mut std::fs::File, at: (u64, u64)) -> std::io::Result<Vec<u8>> {
    f.seek(SeekFrom::Start(at.0))?;
    let mut buf = vec![];
    f.take(at.1.min(1 << 20)).read_to_end(&mut buf)?;
    Ok(buf)
}

fn names(table: &[u8]) -> Option<HashMap<u16, String>> {
    let count = be16(table, 2)? as usize;
    let string_off = be16(table, 4)? as usize;
    let mut found: HashMap<u16, (u8, String)> = HashMap::new();
    for i in 0..count {
        let r = 6 + 12 * i;
        let platform = be16(table, r)?;
        let lang = be16(table, r + 4)?;
        let name_id = be16(table, r + 6)?;
        let length = be16(table, r + 8)? as usize;
        let off = be16(table, r + 10)? as usize;
        if ![1, 2, 4, 6, 16, 17].contains(&name_id) {
            continue;
        }
        let a = (string_off + off).min(table.len());
        let b = (string_off + off + length).min(table.len());
        let raw = &table[a..b];
        let (text, rank) = match platform {
            0 | 3 => (utf16be(raw), if platform == 3 && lang == 0x409 { 2 } else { 1 }),
            1 => (mac_roman(raw), 0),
            _ => continue,
        };
        let text = text.trim().trim_matches('\0').to_string();
        if !text.is_empty() && found.get(&name_id).map_or(true, |f| rank > f.0) {
            found.insert(name_id, (rank, text));
        }
    }
    Some(found.into_iter().map(|(k, v)| (k, v.1)).collect())
}

/// [{"postscript", "family", "style", "full", "weight", "italic", "index", "legacy"}]
/// for a font file (several for a collection).
pub fn read_faces(path: &Path) -> std::io::Result<Vec<Value>> {
    let mut out = vec![];
    let mut f = std::fs::File::open(path)?;
    let mut head = vec![0u8; 12];
    let n = f.read(&mut head)?;
    head.truncate(n);
    let offsets: Vec<u64> = if head.starts_with(b"ttcf") {
        let count = be32(&head, 8).ok_or_else(|| std::io::Error::other("unpack"))? as usize;
        let k = count.min(64);
        let mut raw = vec![0u8; 4 * k];
        f.read_exact(&mut raw).map_err(|_| std::io::Error::other("unpack"))?;
        (0..k).map(|i| be32(&raw, 4 * i).unwrap() as u64).collect()
    } else {
        vec![0]
    };
    for (index, offset) in offsets.into_iter().enumerate() {
        let t = tables(&mut f, offset)?;
        let Some(&name_at) = t.get(b"name") else { continue };
        let n = names(&read_at(&mut f, name_at)?).ok_or_else(|| std::io::Error::other("unpack"))?;
        let get = |k: u16| n.get(&k).cloned();
        let Some(family) = get(16).or_else(|| get(1)) else { continue };
        let style = get(17).or_else(|| get(2)).unwrap_or_else(|| "Regular".into());
        let sl = style.to_lowercase();
        let (mut weight, mut italic) = (400i64, sl.contains("italic") || sl.contains("oblique"));
        if let Some(&os2_at) = t.get(b"OS/2") {
            let os2 = read_at(&mut f, os2_at)?;
            if os2.len() >= 64 {
                let w = be16(&os2, 4).unwrap() as i64;
                weight = if w == 0 { 400 } else { w };
                italic = italic || be16(&os2, 62).unwrap() & 1 != 0;
            }
        }
        let weight = if weight >= 50 { (py::round0(weight as f64 / 100.0) * 100).clamp(100, 900) } else { 400 };
        let full = get(4).unwrap_or_else(|| format!("{} {}", family, style));
        let legacy = match get(1) {
            Some(f1) => format!("{}-{}", f1, get(2).map(|s| s.to_string()).unwrap_or_else(|| "None".into())).replace(' ', ""),
            None => String::new(),
        };
        out.push(json!({"postscript": get(6).unwrap_or_else(|| full.replace(' ', "-")), "family": family, "style": style,
                        "full": full, "weight": weight, "italic": italic, "index": index, "legacy": legacy}));
    }
    Ok(out)
}

fn unique(names: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for n in names {
        if !n.is_empty() && n != "-" && seen.insert(n.to_lowercase()) {
            out.push(n.clone());
        }
    }
    out
}

/// A font as the pages take it (like an added font's).
pub fn face_entry(face: &Value, url: Option<&str>) -> Value {
    let s = |k: &str| py::str_or_blank(g(face, k));
    let (family, style, full) = (s("family"), s("style"), s("full"));
    let aliases = unique(&[
        s("postscript"),
        full.clone(),
        full.replace(' ', "-"),
        full.replace(' ', ""),
        format!("{}-{}", family, style).replace(' ', ""),
        format!("{} {}", family, style),
        s("legacy"),
    ]);
    let mut out = json!({"postscript": face["postscript"], "family": family, "style": style, "aliases": aliases,
                         "weight": face["weight"], "italic": face["italic"], "system": true,
                         "local": unique(&[s("postscript"), full])});
    if let Some(u) = url {
        out["path"] = json!(u);
    }
    out
}

/// Every name (lowercase) the installed fonts answer to, families too.
pub fn known_names(fonts: &[Value]) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for f in fonts {
        let fam = g(f, "family");
        if py::truthy(fam) {
            out.insert(py::pystr(fam).to_lowercase());
        }
        for a in list(g(f, "aliases")) {
            if py::truthy(a) {
                out.insert(py::pystr(a).to_lowercase());
            }
        }
    }
    out
}

struct Inner {
    list: Option<Arc<Vec<Value>>>,
    files: Vec<PathBuf>,
    seen_dirs: Option<Vec<Option<f64>>>,
}

/// The installed fonts, read once and kept in library/system-fonts.json.
pub struct SystemFonts {
    library_dir: Option<PathBuf>,
    /// The font folders when not this PC's (`font_dirs()` and the registry).
    dirs: Option<Vec<PathBuf>>,
    inner: Mutex<Inner>,
}

impl SystemFonts {
    pub fn new(library_dir: Option<PathBuf>) -> SystemFonts {
        SystemFonts { library_dir, dirs: None, inner: Mutex::new(Inner { list: None, files: vec![], seen_dirs: None }) }
    }

    /// The fonts in these folders only (no registered ones): the Python
    /// tests' `font_dirs` / `_registry_files` stand-ins.
    pub fn with_dirs(library_dir: Option<PathBuf>, dirs: Vec<PathBuf>) -> SystemFonts {
        SystemFonts { library_dir, dirs: Some(dirs), inner: Mutex::new(Inner { list: None, files: vec![], seen_dirs: None }) }
    }

    fn dirs(&self) -> Vec<PathBuf> {
        self.dirs.clone().unwrap_or_else(font_dirs)
    }

    fn cache_path(&self) -> Option<PathBuf> {
        self.library_dir.as_ref().map(|d| d.join(CACHE_FILE))
    }

    fn load_cache(&self) -> Map<String, Value> {
        self.cache_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| scc_core::pyjson::loads(&t).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    fn save_cache(&self, cache: &Map<String, Value>) {
        let Some(p) = self.cache_path() else { return };
        let tmp = PathBuf::from(format!("{}.part", p.to_string_lossy()));
        if std::fs::write(&tmp, scc_core::pyjson::dumps(&Value::Object(cache.clone()))).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }

    pub fn scan(&self) -> (Vec<Value>, Vec<PathBuf>) {
        let cache = self.load_cache();
        let mut fresh = Map::new();
        let (mut files, mut fonts) = (vec![], vec![]);
        let paths = match &self.dirs {
            Some(d) => files_in(d, false),
            None => font_files(),
        };
        for path in paths {
            let Ok(st) = std::fs::metadata(&path) else { continue };
            let key = format!("{}:{}", st.len(), crate::util::mtime(&path) as i64);
            let ps = path.to_string_lossy().into_owned();
            let entry = match cache.get(&ps) {
                Some(e) if g(e, "key") == key.as_str() => e.clone(),
                _ => json!({"key": key, "faces": read_faces(&path).unwrap_or_default()}),
            };
            let faces = list(g(&entry, "faces")).to_vec();
            fresh.insert(ps, entry);
            if faces.is_empty() {
                continue;
            }
            let n = files.len();
            let url = format!("{}{}/{}", URL_PREFIX, n, path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default());
            files.push(path);
            for face in &faces {
                let first = g(face, "index").as_i64().unwrap_or(0) == 0;
                fonts.push(face_entry(face, if first { Some(&url) } else { None }));
            }
        }
        if !py::py_eq(&Value::Object(fresh.clone()), &Value::Object(cache)) {
            self.save_cache(&fresh);
        }
        (fonts, files)
    }

    fn dirs_key(&self) -> Vec<Option<f64>> {
        self.dirs().iter().map(|d| std::fs::metadata(d).ok().map(|_| crate::util::mtime(d))).collect()
    }

    pub fn fonts(&self) -> Arc<Vec<Value>> {
        self.fonts_refresh(false)
    }

    pub fn fonts_refresh(&self, refresh: bool) -> Arc<Vec<Value>> {
        let mut i = self.inner.lock();
        let key = self.dirs_key();
        if i.list.is_none() || refresh || Some(&key) != i.seen_dirs.as_ref() {
            i.seen_dirs = Some(key);
            let (l, f) = self.scan();
            i.list = Some(Arc::new(l));
            i.files = f;
        }
        i.list.clone().unwrap()
    }

    /// The installed font file for "sysfonts/<n>/<name>" (None if it isn't one).
    pub fn file(&self, rel: &str) -> Option<PathBuf> {
        let rel = rel.replace('\\', "/");
        let rel = rel.trim_start_matches('/');
        let rest = rel.strip_prefix(URL_PREFIX)?;
        let (n, name) = rest.split_once('/')?;
        if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        self.fonts();
        let n: usize = n.parse().ok()?;
        let i = self.inner.lock();
        let f = i.files.get(n)?;
        (f.file_name().map(|x| x.to_string_lossy() == name).unwrap_or(false)).then(|| f.clone())
    }
}

/// One list of installed fonts per library folder.
pub fn shared(library_dir: Option<&Path>) -> Arc<SystemFonts> {
    static SHARED: Mutex<Vec<(Option<PathBuf>, Arc<SystemFonts>)>> = Mutex::new(Vec::new());
    let mut s = SHARED.lock();
    let key = library_dir.map(Path::to_path_buf);
    if let Some((_, f)) = s.iter().find(|(k, _)| *k == key) {
        return f.clone();
    }
    let f = Arc::new(SystemFonts::new(key.clone()));
    s.push((key, f.clone()));
    f
}
