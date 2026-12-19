//! Port of apps/gfxengine/gfxengine/sysfonts.py: the fonts installed on this
//! PC (Windows' Fonts folder and the fonts installed for this user only; the
//! usual folders on macOS / Linux), listed like added fonts so designs that
//! name "Gotham-Bold" find the installed Gotham. HUD Builder and the GFX
//! Engine share one list per library folder ([`shared`]); names are read from
//! the files' name / OS/2 tables and cached in `<library>/system-fonts.json`.

use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

pub const EXTS: [&str; 4] = [".ttf", ".otf", ".ttc", ".otc"];
pub const CACHE_FILE: &str = "system-fonts.json";
pub const URL_PREFIX: &str = "sysfonts/";

/// `font_dirs()`: the folders installed fonts are in, on this PC.
pub fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![];
    #[cfg(windows)]
    {
        let windir = std::env::var("WINDIR").or_else(|_| std::env::var("SystemRoot")).unwrap_or_else(|_| r"C:\Windows".into());
        dirs.push(PathBuf::from(windir).join("Fonts"));
        let local = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| home().join("AppData").join("Local"));
        dirs.push(local.join("Microsoft").join("Windows").join("Fonts"));
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/Library/Fonts"));
        dirs.push(home().join("Library/Fonts"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        dirs.push(home().join(".local/share/fonts"));
        dirs.push(home().join(".fonts"));
    }
    dirs
}

#[allow(dead_code)]
fn home() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("~"))
}

/// `_registry_files()`: font files Windows has registered (installers can put them anywhere).
#[cfg(windows)]
fn registry_files() -> Vec<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::*;
    let mut out = vec![];
    let path: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts\0".encode_utf16().collect();
    for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let mut key = HKEY::default();
        unsafe {
            if RegOpenKeyExW(hive, PCWSTR(path.as_ptr()), Some(0), KEY_READ, &mut key).is_err() {
                continue;
            }
            let mut i = 0u32;
            loop {
                let mut name = [0u16; 512];
                let mut name_len = name.len() as u32;
                let mut data = [0u8; 2048];
                let mut data_len = data.len() as u32;
                let mut kind = 0u32;
                let r = RegEnumValueW(
                    key,
                    i,
                    Some(windows::core::PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut kind as *mut u32),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len as *mut u32),
                );
                let kind = REG_VALUE_TYPE(kind);
                if r.is_err() {
                    break;
                }
                i += 1;
                if kind == REG_SZ || kind == REG_EXPAND_SZ {
                    let w: Vec<u16> = data[..data_len as usize].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
                    let s = String::from_utf16_lossy(&w);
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
    let s = p.to_string_lossy().to_lowercase();
    EXTS.iter().any(|e| s.ends_with(e))
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>, add: &mut dyn FnMut(&Path, &mut Vec<PathBuf>)) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut files = vec![];
    let mut dirs = vec![];
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let p = e.path();
        if p.is_dir() {
            // (os.walk: a linked folder is listed but not entered)
            let link = fs::symlink_metadata(&p).map(|m| m.file_type().is_symlink()).unwrap_or(false);
            if !name.starts_with('.') {
                dirs.push((name, link));
            }
        } else {
            files.push(name);
        }
    }
    files.sort();
    dirs.sort();
    for f in files {
        add(&dir.join(f), out);
    }
    for (d, link) in dirs {
        if !link {
            walk(&dir.join(d), out, add);
        }
    }
}

/// `font_files()`: every installed font file (each once).
pub fn font_files() -> Vec<PathBuf> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |p: &Path, out: &mut Vec<PathBuf>| {
        let abs = std::path::absolute(p).unwrap_or(p.to_path_buf());
        let key = if cfg!(windows) { abs.to_string_lossy().to_lowercase().replace('/', "\\") } else { abs.to_string_lossy().into_owned() };
        if !seen.contains(&key) && has_ext(p) && p.is_file() {
            seen.insert(key);
            out.push(p.to_path_buf());
        }
    };
    let mut out = vec![];
    for d in font_dirs() {
        walk(&d, &mut out, &mut add);
    }
    for p in registry_files() {
        add(&p, &mut out);
    }
    out
}

// --- reading a font file's names (only the tables needed) ---
struct Bad;

fn be16(b: &[u8], at: usize) -> Result<u16, Bad> {
    Ok(u16::from_be_bytes([*b.get(at).ok_or(Bad)?, *b.get(at + 1).ok_or(Bad)?]))
}

fn be32(b: &[u8], at: usize) -> Result<u32, Bad> {
    let s = b.get(at..at + 4).ok_or(Bad)?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_at(f: &mut fs::File, at: u64, n: usize) -> Result<Vec<u8>, Bad> {
    f.seek(SeekFrom::Start(at)).map_err(|_| Bad)?;
    let mut out = vec![];
    f.take(n as u64).read_to_end(&mut out).map_err(|_| Bad)?;
    Ok(out)
}

fn tables(f: &mut fs::File, offset: u64) -> Result<HashMap<[u8; 4], (u32, u32)>, Bad> {
    let head = read_at(f, offset, 12)?;
    if head.len() < 12 {
        return Ok(HashMap::new());
    }
    let num = be16(&head, 4)? as usize;
    let raw = read_at(f, offset + 12, 16 * num)?;
    let mut out = HashMap::new();
    for i in 0..num {
        let r = raw.get(16 * i..16 * i + 16).ok_or(Bad)?;
        out.insert([r[0], r[1], r[2], r[3]], (be32(r, 8)?, be32(r, 12)?));
    }
    Ok(out)
}

fn read_table(f: &mut fs::File, w: (u32, u32)) -> Result<Vec<u8>, Bad> {
    read_at(f, w.0 as u64, (w.1 as usize).min(1 << 20))
}

const MAC_ROMAN: [char; 128] = [
    'Ä', 'Å', 'Ç', 'É', 'Ñ', 'Ö', 'Ü', 'á', 'à', 'â', 'ä', 'ã', 'å', 'ç', 'é', 'è', 'ê', 'ë', 'í', 'ì', 'î', 'ï', 'ñ', 'ó', 'ò', 'ô', 'ö', 'õ', 'ú', 'ù', 'û', 'ü',
    '†', '°', '¢', '£', '§', '•', '¶', 'ß', '®', '©', '™', '´', '¨', '≠', 'Æ', 'Ø', '∞', '±', '≤', '≥', '¥', 'µ', '∂', '∑', '∏', 'π', '∫', 'ª', 'º', 'Ω', 'æ', 'ø',
    '¿', '¡', '¬', '√', 'ƒ', '≈', '∆', '«', '»', '…', '\u{a0}', 'À', 'Ã', 'Õ', 'Œ', 'œ', '–', '—', '“', '”', '‘', '’', '÷', '◊', 'ÿ', 'Ÿ', '⁄', '€', '‹', '›', 'ﬁ', 'ﬂ',
    '‡', '·', '‚', '„', '‰', 'Â', 'Ê', 'Á', 'Ë', 'È', 'Í', 'Î', 'Ï', 'Ì', 'Ó', 'Ô', '\u{f8ff}', 'Ò', 'Ú', 'Û', 'Ù', 'ı', 'ˆ', '˜', '¯', '˘', '˙', '˚', '¸', '˝', '˛', 'ˇ',
];

fn mac_roman(b: &[u8]) -> String {
    b.iter().map(|&c| if c < 128 { c as char } else { MAC_ROMAN[(c - 128) as usize] }).collect()
}

/// `raw.decode("utf-16-be", "replace")`.
fn utf16_replace(b: &[u8]) -> String {
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
    let mut s: String = char::decode_utf16(units).map(|r| r.unwrap_or('\u{fffd}')).collect();
    if b.len() % 2 == 1 {
        s.push('\u{fffd}');
    }
    s
}

fn names(table: &[u8]) -> Result<HashMap<u16, String>, Bad> {
    let count = be16(table, 2)? as usize;
    let string_off = be16(table, 4)? as usize;
    let mut found: HashMap<u16, (u8, String)> = HashMap::new();
    for i in 0..count {
        let r = table.get(6 + 12 * i..18 + 12 * i).ok_or(Bad)?;
        let (platform, lang, name_id, length, off) = (be16(r, 0)?, be16(r, 4)?, be16(r, 6)?, be16(r, 8)? as usize, be16(r, 10)? as usize);
        if ![1, 2, 4, 6, 16, 17].contains(&name_id) {
            continue;
        }
        let start = (string_off + off).min(table.len());
        let end = (string_off + off + length).min(table.len());
        let raw = &table[start..end];
        let (text, rank) = match platform {
            0 | 3 => (utf16_replace(raw), if platform == 3 && lang == 0x409 { 2 } else { 1 }),
            1 => (mac_roman(raw), 0),
            _ => continue,
        };
        let text = text.trim().trim_matches('\0').to_string();
        if !text.is_empty() && found.get(&name_id).map(|f| rank > f.0).unwrap_or(true) {
            found.insert(name_id, (rank, text));
        }
    }
    Ok(found.into_iter().map(|(k, v)| (k, v.1)).collect())
}

/// `read_faces(path)`: [{"postscript", "family", "style", "full", "weight",
/// "italic", "index", "legacy"}] (several for a collection).
pub fn read_faces(path: &Path) -> Option<Vec<Value>> {
    read_faces_inner(path).ok()
}

fn read_faces_inner(path: &Path) -> Result<Vec<Value>, Bad> {
    let mut f = fs::File::open(path).map_err(|_| Bad)?;
    let head = read_at(&mut f, 0, 12)?;
    let offsets: Vec<u64> = if head.starts_with(b"ttcf") {
        let n = be32(&head, 8)?.min(64) as usize;
        let raw = read_at(&mut f, 12, 4 * n)?;
        (0..n).map(|i| be32(&raw, 4 * i).map(|v| v as u64)).collect::<Result<_, _>>()?
    } else {
        vec![0]
    };
    let mut out = vec![];
    for (index, offset) in offsets.into_iter().enumerate() {
        let t = tables(&mut f, offset)?;
        let Some(nw) = t.get(b"name") else { continue };
        let tb = read_table(&mut f, *nw)?;
        let n = names(&tb)?;
        let Some(family) = n.get(&16).or(n.get(&1)).cloned() else { continue };
        let style = n.get(&17).or(n.get(&2)).cloned().unwrap_or_else(|| "Regular".into());
        let low = style.to_lowercase();
        let mut weight: i64 = 400;
        let mut italic = low.contains("italic") || low.contains("oblique");
        if let Some(ow) = t.get(b"OS/2") {
            let os2 = read_table(&mut f, *ow)?;
            if os2.len() >= 64 {
                let w = be16(&os2, 4)? as i64;
                weight = if w == 0 { 400 } else { w };
                italic = italic || (be16(&os2, 62)? & 1) != 0;
            }
        }
        let weight = if weight >= 50 { (((weight as f64) / 100.0).round_ties_even() as i64 * 100).clamp(100, 900) } else { 400 };
        let full = n.get(&4).cloned().unwrap_or_else(|| format!("{} {}", family, style));
        let legacy = match n.get(&1) {
            Some(f1) => format!("{}-{}", f1, n.get(&2).cloned().unwrap_or_else(|| "None".into())).replace(' ', ""),
            None => String::new(),
        };
        let ps = n.get(&6).cloned().unwrap_or_else(|| full.replace(' ', "-"));
        out.push(json!({"postscript": ps, "family": family, "style": style, "full": full, "weight": weight, "italic": italic,
                        "index": index, "legacy": legacy}));
    }
    Ok(out)
}

/// `gfxengine.fonts._unique(names)`.
pub fn unique(names: &[Option<String>]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for n in names.iter().flatten() {
        if !n.is_empty() && n != "-" && seen.insert(n.to_lowercase()) {
            out.push(n.clone());
        }
    }
    out
}

/// `face_entry(face, url)`: a font as the pages take it.
pub fn face_entry(face: &Value, url: Option<&str>) -> Value {
    let g = |k: &str| face.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let (family, style, full, ps) = (g("family"), g("style"), g("full"), g("postscript"));
    let legacy = face.get("legacy").and_then(Value::as_str).map(str::to_string);
    let aliases = unique(&[
        Some(ps.clone()),
        Some(full.clone()),
        Some(full.replace(' ', "-")),
        Some(full.replace(' ', "")),
        Some(format!("{}-{}", family, style).replace(' ', "")),
        Some(format!("{} {}", family, style)),
        legacy,
    ]);
    let mut out = json!({"postscript": ps, "family": family, "style": style, "aliases": aliases,
                         "weight": face["weight"], "italic": face["italic"], "system": true,
                         "local": unique(&[Some(g("postscript")), Some(full)])});
    if let Some(u) = url {
        out["path"] = json!(u);
    }
    out
}

/// `known_names(fonts)`: every name (lower case) the installed fonts answer to.
pub fn known_names(fonts: &[Value]) -> HashSet<String> {
    let mut out = HashSet::new();
    for f in fonts {
        if let Some(fam) = f.get("family").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.insert(fam.to_lowercase());
        }
        for a in f.get("aliases").and_then(Value::as_array).map(|a| a.as_slice()).unwrap_or(&[]) {
            if let Some(a) = a.as_str().filter(|s| !s.is_empty()) {
                out.insert(a.to_lowercase());
            }
        }
    }
    out
}

struct Listed {
    list: Option<Arc<Vec<Value>>>,
    files: Vec<PathBuf>,
    seen_dirs: Option<Vec<Option<std::time::SystemTime>>>,
}

/// `SystemFonts(library_dir)`: the installed fonts, read once and kept in
/// library/system-fonts.json.
pub struct SystemFonts {
    library_dir: Option<PathBuf>,
    state: Mutex<Listed>,
}

impl SystemFonts {
    pub fn new(library_dir: Option<PathBuf>) -> SystemFonts {
        SystemFonts { library_dir, state: Mutex::new(Listed { list: None, files: vec![], seen_dirs: None }) }
    }

    fn cache_path(&self) -> Option<PathBuf> {
        self.library_dir.as_ref().map(|d| d.join(CACHE_FILE))
    }

    fn load_cache(&self) -> Map<String, Value> {
        let Some(p) = self.cache_path() else { return Map::new() };
        fs::read(&p)
            .ok()
            .and_then(|b| scc_core::pyjson::loads(&String::from_utf8_lossy(&b)).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    fn save_cache(&self, cache: &Map<String, Value>) {
        let Some(p) = self.cache_path() else { return };
        let mut tmp = p.as_os_str().to_owned();
        tmp.push(".part");
        let tmp = PathBuf::from(tmp);
        if fs::write(&tmp, scc_core::pyjson::dumps(&Value::Object(cache.clone()))).is_ok() {
            let _ = scc_core::safefile::replace(&tmp, &p);
        }
    }

    /// `scan()`: (fonts, files).
    pub fn scan(&self) -> (Vec<Value>, Vec<PathBuf>) {
        let cache = self.load_cache();
        let mut fresh = Map::new();
        let (mut files, mut fonts) = (vec![], vec![]);
        for path in font_files() {
            let Ok(st) = fs::metadata(&path) else { continue };
            let mtime = st.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            let key = format!("{}:{}", st.len(), mtime);
            let ps = path.to_string_lossy().into_owned();
            let entry = match cache.get(&ps) {
                Some(e) if e.get("key").and_then(Value::as_str) == Some(key.as_str()) => e.clone(),
                _ => json!({"key": key, "faces": read_faces(&path).unwrap_or_default()}),
            };
            fresh.insert(ps, entry.clone());
            let faces = entry.get("faces").and_then(Value::as_array).cloned().unwrap_or_default();
            if faces.is_empty() {
                continue;
            }
            let n = files.len();
            let base = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            files.push(path);
            let url = format!("{}{}/{}", URL_PREFIX, n, base);
            for face in &faces {
                let first = face.get("index").and_then(Value::as_i64).unwrap_or(0) == 0;
                fonts.push(face_entry(face, if first { Some(&url) } else { None }));
            }
        }
        if fresh != cache {
            self.save_cache(&fresh);
        }
        (fonts, files)
    }

    fn dirs_key() -> Vec<Option<std::time::SystemTime>> {
        font_dirs().iter().map(|d| fs::metadata(d).and_then(|m| m.modified()).ok()).collect()
    }

    /// `fonts(refresh)`: the installed fonts (read again when a font folder changed).
    pub fn fonts(&self, refresh: bool) -> Arc<Vec<Value>> {
        let mut st = self.state.lock();
        let key = Self::dirs_key();
        if st.list.is_none() || refresh || st.seen_dirs.as_ref() != Some(&key) {
            st.seen_dirs = Some(key);
            let (list, files) = self.scan();
            st.list = Some(Arc::new(list));
            st.files = files;
        }
        st.list.clone().unwrap()
    }

    /// `file(rel)`: the installed font file for "sysfonts/<n>/<name>".
    pub fn file(&self, rel: &str) -> Option<PathBuf> {
        let rel = rel.replace('\\', "/");
        let rel = rel.trim_start_matches('/');
        let rest = rel.strip_prefix(URL_PREFIX)?;
        let (n, name) = rest.split_once('/')?;
        if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        self.fonts(false);
        let st = self.state.lock();
        let n: usize = n.parse().ok()?;
        let p = st.files.get(n)?;
        if p.file_name().map(|s| s.to_string_lossy() == name).unwrap_or(false) {
            Some(p.clone())
        } else {
            None
        }
    }
}

/// `shared(library_dir)`: one list per library folder (the engine and HUD Builder share it).
pub fn shared(library_dir: Option<&Path>) -> Arc<SystemFonts> {
    static ALL: OnceLock<Mutex<HashMap<Option<PathBuf>, Arc<SystemFonts>>>> = OnceLock::new();
    let mut all = ALL.get_or_init(|| Mutex::new(HashMap::new())).lock();
    let k = library_dir.map(Path::to_path_buf);
    all.entry(k.clone()).or_insert_with(|| Arc::new(SystemFonts::new(k))).clone()
}

/// The GFX Engine's shared library folder (data/gfxengine/library), where
/// HUD Builder finds the installed fonts' cache and the Adobe Fonts project.
pub fn gfx_library_dir() -> PathBuf {
    scc_core::paths::data_root().join("gfxengine").join("library")
}
