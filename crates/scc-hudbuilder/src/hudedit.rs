//! Port of apps/hudbuilder/hudbuilder/hudedit.py: edit a game HUD in place
//! (HUD Builder > Game HUDs).
//!
//! Every game HUD page loads /hudedit.js, which applies the changes saved for
//! its design (moved, resized, recoloured, hidden parts; new fonts and
//! pictures; boxes, text and pictures added on top) and follows them live.
//! Each HUD app answers these on its own port, from [`handle`]:
//!
//! ```text
//! GET  /hudedit.js                         the script
//! GET  /hudedit/picker.js                  the HUD design list helper (hudpicker.js)
//! GET  /hudedit/ping                       {"ok": true}
//! GET  /hudedit/edits?design=KEY[&rev=N]   the saved changes ({"rev": N, "same": true} when unchanged)
//! GET  /hudedit/asset/<name>               an uploaded picture or font
//! GET  /hudedit/history?design=KEY         earlier saved versions
//! POST /hudedit/save     {design, edits, base_rev}  (409 when someone saved meanwhile)
//! POST /hudedit/restore  {design, version}
//! POST /hudedit/upload?name=FILE           (raw bytes) -> {"name": stored name}
//! GET  /hudedit/copies                     {"copies": [...], "deleted": [...]}
//! POST /hudedit/copies   {action: make|rename|delete|undelete|apply|live, ...}
//! GET  /hudedit/live?game=G                which copy of each design is on air, and the HUD Builder HUDs for /overlay
//! GET  /overlay                            -> 302 to the HUD Builder HUD picked as live, if any
//! ```
//!
//! The library API for the game HUD ports: first thing in the handler,
//! `if let Some(r) = scc_hudbuilder::hudedit::handle(&req, &data_dir) { return r; }`
//! (`data_dir`: the game HUD's data folder; files go in `<data_dir>/hud-edits/`).
//! HUD Builder's Game HUDs page uses [`catalog`] and [`copies_action`].

use parking_lot::Mutex;
use regex::Regex;
use scc_core::http::{Req, Resp};
use scc_core::pyjson::{self, truthy};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

pub const HISTORY: usize = 60;
pub const MAX_UPLOAD: usize = 60 * 1024 * 1024;
const UPLOAD_EXT: [&str; 12] = ["png", "jpg", "jpeg", "webp", "gif", "svg", "ttf", "otf", "woff", "woff2", "webm", "mp4"];

macro_rules! regex {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| Regex::new($pat).unwrap())
        }
    };
}

regex!(key_re, r"^[a-z0-9][a-z0-9._:-]{0,95}$");
regex!(asset_re, r"^[a-f0-9]{16}\.(png|jpe?g|webp|gif|svg|ttf|otf|woff2?|webm|mp4)$");
regex!(color_re, r"^(?:#[0-9a-fA-F]{3,8}|rgba?\([0-9.,\s%]+\)|hsla?\([0-9.,\s%deg]+\)|[a-zA-Z]{3,20})$");
regex!(font_re, r#"^[^"'\\;{}<>]{1,80}$"#);
regex!(id_re, r"^[a-z0-9]{1,24}$");
regex!(selector_bad, r"[{}<;@\\]|/\*");
regex!(setting_key, r"^[a-z0-9_.-]{1,60}$");
regex!(setting_str, r"^[A-Za-z0-9 _.:-]{0,40}$");
regex!(copy_id_re, r"^[a-f0-9]{8}$");
regex!(path_re, r"^/[A-Za-z0-9/_.-]*(\?[A-Za-z0-9_.=&%-]*)?$");
regex!(hud_id_re, r"^[a-z0-9]{6,40}$");
regex!(deleted_tid_re, r"^[a-f0-9]{8}-\d{10,16}$");
regex!(host_re, r"^[A-Za-z0-9.-]{1,253}$");
regex!(history_name, r"^(\d+)\.json$");

static LOCK: Mutex<()> = Mutex::new(());

/// What the Python raises, as handle() answers it.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// `KeyError(msg)`: 404, `{"error": str(e).strip("'")}`.
    Key(String),
    /// `ValueError` / `TypeError` / `OSError`: 400.
    Value(String),
    /// `Conflict(rev)`: saved since (409).
    Conflict(i64),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Key(m) => f.write_str(&key_text(m)),
            Error::Value(m) => f.write_str(m),
            Error::Conflict(rev) => write!(f, "saved since (version {})", rev),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Value(scc_shared::enginelink::py_oserror(&e))
    }
}

/// `str(KeyError(msg)).strip("'")`: Python's repr of the message without its quotes.
pub fn key_text(msg: &str) -> String {
    scc_gfximport::common::py_repr(msg).trim_matches('\'').to_string()
}

pub type Result<T> = std::result::Result<T, Error>;

// What a part's rule may hold: name -> kind.
#[derive(Clone, Copy)]
enum Kind {
    Num,
    Bool,
    Color,
    Font,
    Asset,
    Id,
    Text,
    One(&'static [&'static str]),
}

const CASES: &[&str] = &["upper", "lower", "none", "capitalize"];
const RULE: &[(&str, Kind)] = &[
    ("x", Kind::Num), ("y", Kind::Num), ("sx", Kind::Num), ("sy", Kind::Num), ("rot", Kind::Num), ("op", Kind::Num), ("hide", Kind::Bool),
    ("color", Kind::Color), ("font", Kind::Font), ("size", Kind::Num), ("weight", Kind::Num), ("spacing", Kind::Num),
    ("case", Kind::One(CASES)), ("bg", Kind::Color), ("radius", Kind::Num),
    ("img", Kind::Asset), ("imgKind", Kind::One(&["img", "bg", "svg"])), ("svg", Kind::Bool), ("label", Kind::Text),
    ("dur", Kind::Num), ("delay", Kind::Num), ("noanim", Kind::Bool), ("del", Kind::Bool), ("lock", Kind::Bool),
    ("ease", Kind::One(&["ease", "linear", "ease-in", "ease-out", "ease-in-out", "snappy", "bounce"])),
];
const ADDED: &[(&str, Kind)] = &[
    ("id", Kind::Id), ("type", Kind::One(&["box", "shape", "text", "image"])),
    ("shape", Kind::One(&["rect", "ellipse", "triangle", "line", "slant", "star", "arrow", "chevron"])),
    ("fill", Kind::Color), ("fill2", Kind::Color), ("angle", Kind::Num), ("stroke", Kind::Color), ("strokeWidth", Kind::Num), ("slant", Kind::Num),
    ("italic", Kind::Bool), ("shadow", Kind::Bool), ("x", Kind::Num), ("y", Kind::Num), ("w", Kind::Num), ("h", Kind::Num),
    ("rot", Kind::Num), ("op", Kind::Num), ("hide", Kind::Bool), ("behind", Kind::Bool), ("lock", Kind::Bool), ("bg", Kind::Color), ("radius", Kind::Num),
    ("border", Kind::Num), ("borderColor", Kind::Color), ("text", Kind::Text), ("color", Kind::Color), ("font", Kind::Font),
    ("size", Kind::Num), ("weight", Kind::Num), ("spacing", Kind::Num), ("align", Kind::One(&["left", "center", "right"])),
    ("case", Kind::One(CASES)), ("img", Kind::Asset), ("fit", Kind::One(&["contain", "cover", "fill"])),
    ("label", Kind::Text),
];

/// `folder(data_dir)`: <data_dir>/hud-edits.
pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("hud-edits")
}

/// `_key(design)`.
pub fn key(design: &Value) -> Result<String> {
    let d = crate::store::py_str_or_empty(design);
    let d = d.trim().to_lowercase();
    if !key_re().is_match(&d) {
        return Err(Error::Value("Unknown HUD design".into()));
    }
    Ok(d)
}

fn key_s(design: &str) -> Result<String> {
    key(&json!(design))
}

/// `_path(data_dir, design)`.
pub fn path(data_dir: &Path, design: &str) -> Result<PathBuf> {
    Ok(folder(data_dir).join(format!("{}.json", key_s(design)?.replace(':', "~"))))
}

pub fn blank() -> Value {
    json!({"rev": 0, "rules": {}, "added": [], "fonts": [], "settings": {}})
}

fn read_json(p: &Path) -> Option<Value> {
    crate::store::read_json(p)
}

fn int_of(v: &Value) -> Result<i64> {
    if !truthy(v) {
        return Ok(0);
    }
    match v {
        Value::Number(n) => Ok(n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64)),
        Value::Bool(b) => Ok(*b as i64),
        Value::String(s) => s.trim().parse::<i64>().map_err(|_| Error::Value(format!("invalid literal for int() with base 10: {}", scc_gfximport::common::py_repr(s)))),
        other => Err(Error::Value(format!("int() argument must be a string, a bytes-like object or a real number, not '{}'", crate::store::py_type(other)))),
    }
}

/// `load(data_dir, design)`: the saved changes (blank until saved).
pub fn load(data_dir: &Path, design: &str) -> Result<Value> {
    // (a bad design key reads as unsaved: the Python catches its ValueError with the open's OSError)
    let Ok(p) = path(data_dir, design) else { return Ok(blank()) };
    let Some(doc) = read_json(&p) else { return Ok(blank()) };
    if !doc.is_object() {
        return Ok(blank());
    }
    let mut out = clean(&doc);
    out["rev"] = json!(int_of(doc.get("rev").unwrap_or(&Value::Null))?);
    out["saved"] = doc.get("saved").filter(|s| truthy(s)).cloned().unwrap_or(json!(0));
    Ok(out)
}

// --- cleaning (the values go into CSS, so only what's expected gets through) ---
fn value(kind: Kind, v: &Value) -> Option<Value> {
    match kind {
        Kind::One(opts) => v.as_str().filter(|s| opts.contains(s)).map(|_| v.clone()),
        Kind::Num => {
            let f = match v {
                Value::Number(n) => n.as_f64()?,
                _ => return None,
            };
            if f.is_nan() || f.abs() > 1e6 {
                return None;
            }
            Some(json!(scc_gfximport::common::round_n(f, 3)))
        }
        Kind::Bool => v.as_bool().map(Value::Bool),
        Kind::Color => v.as_str().map(crate::store::strip).filter(|s| color_re().is_match(s)).map(|s| json!(s)),
        Kind::Font => v.as_str().map(crate::store::strip).filter(|s| font_re().is_match(s)).map(|s| json!(s)),
        Kind::Asset => v.as_str().filter(|s| asset_re().is_match(s)).map(|_| v.clone()),
        Kind::Id => v.as_str().filter(|s| id_re().is_match(s)).map(|_| v.clone()),
        Kind::Text => v.as_str().map(|s| json!(crate::store::chars(s, 2000))),
    }
}

fn fields(spec: &[(&str, Kind)], d: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, kind) in spec {
        if let Some(v) = d.get(*k).and_then(|v| value(*kind, v)) {
            out.insert(k.to_string(), v);
        }
    }
    out
}

fn selector(s: &str) -> bool {
    let n = s.chars().count();
    n > 0 && n <= 600 && !selector_bad().is_match(s)
}

/// `clean(doc)`: only what's expected gets through.
pub fn clean(doc: &Value) -> Value {
    let mut rules = Map::new();
    if let Some(r) = doc.get("rules").and_then(Value::as_object) {
        for (sel, r) in r {
            if let Some(r) = r.as_object().filter(|_| selector(sel)) {
                let r = fields(RULE, r);
                if !r.is_empty() {
                    rules.insert(sel.clone(), Value::Object(r));
                }
            }
        }
    }
    let mut added = vec![];
    if let Some(a) = doc.get("added").and_then(Value::as_array) {
        for a in a {
            if let Some(a) = a.as_object() {
                let a = fields(ADDED, a);
                if a.get("id").map(truthy).unwrap_or(false) && a.get("type").map(truthy).unwrap_or(false) {
                    added.push(Value::Object(a));
                }
            }
        }
    }
    added.truncate(300);
    let mut fonts = vec![];
    if let Some(fs) = doc.get("fonts").and_then(Value::as_array) {
        for f in fs {
            if let Some(f) = f.as_object() {
                let fam = f.get("family").and_then(|v| value(Kind::Font, v));
                let file = f.get("file").and_then(|v| value(Kind::Asset, v));
                if let (Some(fam), Some(file)) = (fam.filter(truthy), file.filter(truthy)) {
                    fonts.push(json!({"family": fam, "file": file}));
                }
            }
        }
    }
    fonts.truncate(40);
    let mut settings = Map::new();
    if let Some(s) = doc.get("settings").and_then(Value::as_object) {
        for (k, v) in s {
            if !setting_key().is_match(k) {
                continue;
            }
            let ok = match v {
                Value::Bool(_) => true,
                Value::Number(n) => n.as_f64().map(|f| !f.is_nan() && f.abs() < 1e6).unwrap_or(false),
                Value::String(s) => setting_str().is_match(s),
                _ => false,
            };
            if ok && settings.len() < 200 {
                settings.insert(k.clone(), v.clone());
            }
        }
    }
    json!({"rules": rules, "added": added, "fonts": fonts, "settings": settings})
}

// --- saving ---
fn write(path: &Path, doc: &Value) -> Result<()> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, pyjson::dumps_indent(doc, 1))?;
    scc_core::safefile::replace(&tmp, path)?;
    Ok(())
}

fn history_dir(data_dir: &Path, design: &str) -> Result<PathBuf> {
    Ok(folder(data_dir).join("history").join(key_s(design)?.replace(':', "~")))
}

fn list_dir(p: &Path) -> std::io::Result<Vec<String>> {
    Ok(fs::read_dir(p)?.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
}

/// `save(data_dir, design, edits, base_rev)`: the saved document, or
/// Conflict when base_rev isn't the saved one.
pub fn save(data_dir: &Path, design: &str, edits: &Value, base_rev: Option<&Value>) -> Result<Value> {
    let _g = LOCK.lock();
    save_locked(data_dir, design, edits, base_rev)
}

fn save_locked(data_dir: &Path, design: &str, edits: &Value, base_rev: Option<&Value>) -> Result<Value> {
    let p = path(data_dir, design)?;
    let cur = load(data_dir, design)?;
    let cur_rev = cur["rev"].as_i64().unwrap_or(0);
    if let Some(b) = base_rev.filter(|b| !b.is_null()) {
        let b = match b {
            Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64),
            other => int_of(other)?,
        };
        if b != cur_rev {
            return Err(Error::Conflict(cur_rev));
        }
    }
    if cur_rev != 0 && p.exists() {
        // The version this Save replaces is kept (the last HISTORY of them).
        let hist = history_dir(data_dir, design)?;
        fs::create_dir_all(&hist)?;
        write(&hist.join(format!("{:06}.json", cur_rev)), &cur)?;
        let mut names = list_dir(&hist)?;
        names.sort();
        let n = names.len().saturating_sub(HISTORY);
        for old in &names[..n] {
            let _ = fs::remove_file(hist.join(old));
        }
    }
    let mut doc = clean(if edits.is_object() { edits } else { &Value::Null });
    doc["rev"] = json!(cur_rev + 1);
    doc["saved"] = json!(scc_core::util::now());
    write(&p, &doc)?;
    Ok(doc)
}

/// `history(data_dir, design)`: earlier versions, the latest first.
pub fn history(data_dir: &Path, design: &str) -> Result<Vec<Value>> {
    let hist = history_dir(data_dir, design)?;
    let mut names = list_dir(&hist).unwrap_or_default();
    names.sort();
    names.reverse();
    let mut out = vec![];
    for n in names {
        let Some(m) = history_name().captures(&n) else { continue };
        let Some(d) = read_json(&hist.join(&n)) else { continue };
        let len = |k: &str| match d.get(k) {
            Some(Value::Object(o)) => o.len(),
            Some(Value::Array(a)) => a.len(),
            _ => 0,
        };
        out.push(json!({"version": m[1].parse::<i64>().unwrap_or(0), "saved": d.get("saved").filter(|s| truthy(s)).cloned().unwrap_or(json!(0)),
                        "parts": len("rules"), "added": len("added")}));
    }
    Ok(out)
}

/// `restore(data_dir, design, version)`: an earlier version back (saved as a new one).
pub fn restore(data_dir: &Path, design: &str, version: &Value) -> Result<Value> {
    let v = match version {
        Value::Null => return Err(Error::Value("int() argument must be a string, a bytes-like object or a real number, not 'NoneType'".into())),
        Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64),
        Value::Bool(b) => *b as i64,
        other => int_of(other)?,
    };
    let p = history_dir(data_dir, design)?.join(format!("{:06}.json", v));
    let text = fs::read(&p).map_err(|e| Error::Value(format!("{}: {}", scc_shared::enginelink::py_oserror(&e), scc_gfximport::common::py_repr(&p.to_string_lossy()))))?;
    let text = String::from_utf8_lossy(&text).into_owned();
    let old = pyjson::loads(&text).map_err(|_| Error::Value(pyjson::loads_error(&text).unwrap_or_else(|| "bad JSON".into())))?;
    save(data_dir, design, &old, None)
}

/// `store_upload(data_dir, name, blob)`: saved as <sha1[:16]>.<ext>.
pub fn store_upload(data_dir: &Path, name: &str, blob: &[u8]) -> Result<String> {
    let (_, ext) = crate::store::split_name(name);
    let ext = ext.trim_start_matches('.').to_lowercase();
    if !UPLOAD_EXT.contains(&ext.as_str()) {
        return Err(Error::Value("Pictures (PNG, JPG, WebP, GIF, SVG), videos (WebM, MP4) or fonts (TTF, OTF, WOFF) only".into()));
    }
    if blob.is_empty() || blob.len() > MAX_UPLOAD {
        return Err(Error::Value("That file is empty or too big".into()));
    }
    use sha1::Digest;
    let digest = sha1::Sha1::digest(blob);
    let hex: String = digest.iter().map(|b| format!("{:02x}", b)).collect();
    let stored = format!("{}.{}", &hex[..16], ext);
    let out = folder(data_dir).join("assets").join(&stored);
    if !out.exists() {
        fs::create_dir_all(out.parent().unwrap())?;
        let tmp = out.with_file_name(format!("{}.tmp", stored));
        fs::write(&tmp, blob)?;
        scc_core::safefile::replace(&tmp, &out)?;
    }
    Ok(stored)
}

// --- copies of a built-in HUD ---
/// `copy_key(base, cid)`: "<base>.c<cid>".
pub fn copy_key(base: &str, cid: &str) -> Result<String> {
    key_s(&format!("{}.c{}", key_s(base)?, cid))
}

fn copies_file(data_dir: &Path) -> PathBuf {
    folder(data_dir).join("copies.json")
}

/// `list_copies(data_dir)`.
pub fn list_copies(data_dir: &Path) -> Vec<Value> {
    let Some(doc) = read_json(&copies_file(data_dir)) else { return vec![] };
    let mut out = vec![];
    if let Some(cs) = doc.get("copies").filter(|c| truthy(c)).and_then(Value::as_array) {
        for c in cs {
            let Some(o) = c.as_object() else { continue };
            let id = o.get("id").map(crate::store::py_str_or_empty).unwrap_or_default();
            let base = o.get("base").map(crate::store::py_str_or_empty).unwrap_or_default();
            if copy_id_re().is_match(&id) && key_re().is_match(&base) {
                let name = o.get("name").filter(|n| truthy(n)).map(pyjson::py_str).unwrap_or_else(|| "Copy".into());
                out.push(json!({"id": o["id"], "base": o["base"], "name": crate::store::chars(&name, 80),
                                "path": o.get("path").map(crate::store::py_str_or_empty).unwrap_or_default(),
                                "created": o.get("created").filter(|n| truthy(n)).cloned().unwrap_or(json!(0))}));
            }
        }
    }
    out
}

fn save_copies(data_dir: &Path, copies: &[Value]) -> Result<()> {
    write(&copies_file(data_dir), &json!({"copies": copies}))
}

fn clean_copy_name(name: &Value, fallback: &str) -> String {
    let n = crate::store::chars(crate::store::strip(&crate::store::squash(&crate::store::py_str_or_empty(name))), 80);
    if n.is_empty() {
        fallback.to_string()
    } else {
        n
    }
}

fn find(copies: &[Value], cid: &str) -> Result<usize> {
    copies.iter().position(|c| c["id"].as_str() == Some(cid)).ok_or_else(|| Error::Key("That copy isn't there any more".into()))
}

fn rand_hex4() -> String {
    let b: [u8; 4] = rand::random();
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

/// `make_copy(data_dir, base, path, name, start_from)`.
pub fn make_copy(data_dir: &Path, base: &Value, page: &Value, name: &Value, start_from: Option<&Value>) -> Result<Value> {
    let base = key(base)?;
    let page = crate::store::py_str_or_empty(page);
    if !path_re().is_match(&page) || page.contains("hudcopy=") {
        return Err(Error::Value("Unknown HUD page".into()));
    }
    let entry;
    let cid;
    {
        let _g = LOCK.lock();
        let mut copies = list_copies(data_dir);
        let mut c = rand_hex4();
        while copies.iter().any(|x| x["id"].as_str() == Some(c.as_str())) {
            c = rand_hex4();
        }
        entry = json!({"id": c, "base": base, "name": clean_copy_name(name, "Copy"), "path": page, "created": scc_core::util::now()});
        copies.push(entry.clone());
        save_copies(data_dir, &copies)?;
        cid = c;
    }
    let from = start_from.filter(|s| truthy(s)).map(pyjson::py_str).filter(|s| copy_id_re().is_match(s));
    let mut start = match from {
        Some(f) => load(data_dir, &copy_key(&base, &f)?)?,
        None => load(data_dir, &base)?,
    };
    if let Some(o) = start.as_object_mut() {
        o.shift_remove("rev");
        o.shift_remove("saved");
    }
    save(data_dir, &copy_key(&base, &cid)?, &start, None)?;
    Ok(entry)
}

/// `rename_copy(data_dir, cid, name)`.
pub fn rename_copy(data_dir: &Path, cid: &str, name: &Value) -> Result<Value> {
    let _g = LOCK.lock();
    let mut copies = list_copies(data_dir);
    let i = find(&copies, cid)?;
    let fb = copies[i]["name"].as_str().unwrap_or("").to_string();
    copies[i]["name"] = json!(clean_copy_name(name, &fb));
    save_copies(data_dir, &copies)?;
    Ok(copies[i].clone())
}

fn deleted_dir(data_dir: &Path) -> PathBuf {
    folder(data_dir).join("deleted")
}

fn live_file(data_dir: &Path) -> PathBuf {
    folder(data_dir).join("live.json")
}

fn ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// `delete_copy(data_dir, cid, confirm)`: its changes and versions kept in deleted/.
pub fn delete_copy(data_dir: &Path, cid: &str, confirm: &Value) -> Result<Value> {
    let _g = LOCK.lock();
    let copies = list_copies(data_dir);
    let c = copies[find(&copies, cid)?].clone();
    let name = c["name"].as_str().unwrap_or("").to_string();
    if crate::store::strip(&crate::store::py_str_or_empty(confirm)).to_lowercase() != crate::store::strip(&name).to_lowercase() {
        return Err(Error::Value(format!("Type {} to delete it", name)));
    }
    let k = copy_key(c["base"].as_str().unwrap_or(""), cid)?;
    let dest = deleted_dir(data_dir).join(format!("{}-{}", cid, ms()));
    fs::create_dir_all(&dest)?;
    let p = path(data_dir, &k)?;
    if p.exists() {
        scc_core::safefile::replace(&p, &dest.join("edits.json"))?;
    }
    let h = history_dir(data_dir, &k)?;
    if h.is_dir() {
        fs::rename(&h, dest.join("history"))?;
    }
    let mut meta = c.clone();
    meta["deleted"] = json!(scc_core::util::now());
    write(&dest.join("copy.json"), &meta)?;
    let rest: Vec<Value> = copies.into_iter().filter(|x| x["id"].as_str() != Some(cid)).collect();
    save_copies(data_dir, &rest)?;
    // (not live any more: its design goes back to the original)
    if let Some(mut live) = read_json(&live_file(data_dir)) {
        if let Some(o) = live.as_object_mut() {
            let active = match o.get("active") {
                Some(Value::Object(a)) => Some(a.iter().filter(|(_, v)| v.as_str() != Some(cid)).map(|(k, v)| (k.clone(), v.clone())).collect()),
                Some(a) if truthy(a) => None, // (Python: AttributeError, nothing written)
                _ => Some(Map::new()),
            };
            if let Some(active) = active {
                o.insert("active".into(), Value::Object(active));
                let _ = write(&live_file(data_dir), &live);
            }
        }
    }
    Ok(c)
}

/// `deleted_copies(data_dir)`: newest first.
pub fn deleted_copies(data_dir: &Path) -> Vec<Value> {
    let mut out = vec![];
    let Ok(names) = list_dir(&deleted_dir(data_dir)) else { return out };
    for tid in names {
        let Some(c) = read_json(&deleted_dir(data_dir).join(&tid).join("copy.json")) else { continue };
        if let Some(o) = c.as_object() {
            let g = |k: &str| o.get(k).cloned().unwrap_or(Value::Null);
            out.push(json!({"tid": tid, "id": g("id"), "base": g("base"), "name": g("name"),
                            "deleted": o.get("deleted").filter(|d| truthy(d)).cloned().unwrap_or(json!(0))}));
        }
    }
    out.sort_by(|a, b| {
        let k = |v: &Value| v["deleted"].as_f64().unwrap_or(0.0);
        k(b).partial_cmp(&k(a)).unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// `undelete_copy(data_dir, tid)`.
pub fn undelete_copy(data_dir: &Path, tid: &Value) -> Result<Value> {
    let tid = crate::store::py_str_or_empty(tid);
    if !deleted_tid_re().is_match(&tid) {
        return Err(Error::Key("That deleted copy isn't there".into()));
    }
    let src = deleted_dir(data_dir).join(&tid);
    let _g = LOCK.lock();
    let c = read_json(&src.join("copy.json")).ok_or_else(|| Error::Key("That deleted copy isn't there".into()))?;
    let mut copies = list_copies(data_dir);
    let cid = c.get("id").cloned().unwrap_or(Value::Null);
    if copies.iter().any(|x| x["id"] == cid) {
        return Err(Error::Value("That copy is back already".into()));
    }
    let base = c.get("base").map(crate::store::py_str_or_empty).unwrap_or_else(|| "None".into());
    let k = copy_key(&base, &crate::store::py_str_or_empty(&cid))?;
    if src.join("edits.json").exists() {
        fs::create_dir_all(folder(data_dir))?;
        scc_core::safefile::replace(&src.join("edits.json"), &path(data_dir, &k)?)?;
    }
    if src.join("history").is_dir() {
        let h = history_dir(data_dir, &k)?;
        fs::create_dir_all(h.parent().unwrap())?;
        fs::rename(src.join("history"), &h)?;
    }
    let entry = json!({"id": cid, "base": c.get("base").cloned().unwrap_or(Value::Null),
                       "name": c.get("name").filter(|n| truthy(n)).cloned().unwrap_or(json!("Copy")),
                       "path": c.get("path").filter(|n| truthy(n)).cloned().unwrap_or(json!("")),
                       "created": c.get("created").filter(|n| truthy(n)).cloned().unwrap_or(json!(0))});
    copies.push(entry.clone());
    save_copies(data_dir, &copies)?;
    let _ = fs::remove_dir_all(&src);
    Ok(entry)
}

/// `apply_copy(data_dir, cid)`: the copy's changes put on the original HUD.
pub fn apply_copy(data_dir: &Path, cid: &str) -> Result<Value> {
    let copies = list_copies(data_dir);
    let c = &copies[find(&copies, cid)?];
    let base = c["base"].as_str().unwrap_or("").to_string();
    let mut doc = load(data_dir, &copy_key(&base, cid)?)?;
    if let Some(o) = doc.as_object_mut() {
        o.shift_remove("rev");
        o.shift_remove("saved");
    }
    save(data_dir, &base, &doc, None)
}

fn s_or_empty(v: Option<&Value>) -> String {
    v.map(crate::store::py_str_or_empty).unwrap_or_default()
}

/// `copies_post(data_dir, body)`.
pub fn copies_post(data_dir: &Path, body: &Value) -> Result<Value> {
    let g = |k: &str| body.get(k).unwrap_or(&Value::Null);
    match g("action").as_str() {
        Some("make") => Ok(json!({"copy": make_copy(data_dir, g("base"), g("path"), g("name"), Some(g("from")))?})),
        Some("rename") => Ok(json!({"copy": rename_copy(data_dir, &s_or_empty(body.get("id")), g("name"))?})),
        Some("delete") => Ok(json!({"copy": delete_copy(data_dir, &s_or_empty(body.get("id")), g("confirm"))?})),
        Some("undelete") => Ok(json!({"copy": undelete_copy(data_dir, g("tid"))?})),
        Some("live") => set_live(data_dir, body),
        Some("apply") => {
            let doc = apply_copy(data_dir, &s_or_empty(body.get("id")))?;
            Ok(json!({"ok": true, "rev": doc["rev"]}))
        }
        _ => Err(Error::Value("Unknown action".into())),
    }
}

// --- the live HUD: a copy picked for a design, or a whole HUD Builder HUD ---
/// `get_live(data_dir)`: {"active": {design: copy id}, "custom": {...} | null}.
pub fn get_live(data_dir: &Path) -> Value {
    let doc = read_json(&live_file(data_dir)).filter(Value::is_object).unwrap_or(json!({}));
    let ids: HashSet<String> = list_copies(data_dir).iter().filter_map(|c| c["id"].as_str().map(str::to_string)).collect();
    let mut active = Map::new();
    if let Some(a) = doc.get("active").filter(|a| truthy(a)).and_then(Value::as_object) {
        for (k, v) in a {
            if key_re().is_match(k) && v.as_str().map(|s| ids.contains(s)).unwrap_or(false) {
                active.insert(k.clone(), v.clone());
            }
        }
    }
    let mut custom = doc.get("custom").filter(|c| c.is_object()).cloned();
    if let Some(c) = &custom {
        let src_ok = matches!(c.get("src").and_then(Value::as_str), Some("builder") | Some("embed"));
        let id_ok = hud_id_re().is_match(&s_or_empty(c.get("id")));
        let port_ok = matches!(c.get("port"), Some(Value::Number(n)) if n.is_i64() || n.is_u64()) || matches!(c.get("port"), Some(Value::Bool(_)));
        if !(src_ok && id_ok && port_ok) {
            custom = None;
        }
    }
    json!({"active": active, "custom": custom})
}

/// `set_live(data_dir, body)`.
pub fn set_live(data_dir: &Path, body: &Value) -> Result<Value> {
    let _g = LOCK.lock();
    let mut cur = get_live(data_dir);
    if let Some(c) = body.get("custom") {
        let mut out = Value::Null;
        if truthy(c) {
            let Some(o) = c.as_object() else {
                return Err(Error::Value(format!("'{}' object has no attribute 'get'", crate::store::py_type(c))));
            };
            let port = int_of(o.get("port").unwrap_or(&Value::Null))?;
            let nc = json!({"src": o.get("src").cloned().unwrap_or(Value::Null), "id": s_or_empty(o.get("id")),
                            "name": crate::store::chars(&s_or_empty(o.get("name")), 80), "port": port});
            let src_ok = matches!(nc["src"].as_str(), Some("builder") | Some("embed"));
            if !src_ok || !hud_id_re().is_match(nc["id"].as_str().unwrap_or("")) || !(0 < port && port < 65536) {
                return Err(Error::Value("Unknown HUD".into()));
            }
            out = nc;
        }
        cur["custom"] = out;
    }
    if body.get("base").is_some() {
        let base = key(&body["base"])?;
        let cid = s_or_empty(body.get("id"));
        if !cid.is_empty() {
            find(&list_copies(data_dir), &cid)?;
            cur["active"][base.as_str()] = json!(cid);
        } else if let Some(a) = cur["active"].as_object_mut() {
            a.shift_remove(&base);
        }
        cur["custom"] = Value::Null;
    }
    write(&live_file(data_dir), &cur)?;
    Ok(cur)
}

/// `live_edits(data_dir, design)`: (the changes on air, the key they're saved under).
pub fn live_edits(data_dir: &Path, design: &str) -> Result<(Value, String)> {
    let design = key_s(design)?;
    let live = get_live(data_dir);
    let k = match live["active"].get(&design).and_then(Value::as_str) {
        Some(cid) => copy_key(&design, cid)?,
        None => design,
    };
    Ok((load(data_dir, &k)?, k))
}

/// `custom_huds(data_dir, game)`: the HUD Builder HUDs for this game that can
/// go on /overlay (HUD Builder's, and this app's own Custom design's).
pub fn custom_huds(data_dir: &Path, game: &str) -> Vec<Value> {
    let mut out = vec![];
    let port = builder_port();
    if let Ok(st) = get_json(&format!("http://127.0.0.1:{}/api/state", port), 0.8) {
        if let Some(huds) = st.get("huds").filter(|h| truthy(h)).and_then(Value::as_array) {
            let mut got = vec![];
            let mut ok = true;
            for h in huds {
                if game.is_empty() || h.get("game").and_then(Value::as_str) == Some(game) {
                    let Some(id) = h.get("id") else {
                        ok = false;
                        break;
                    };
                    let name = h.get("name").filter(|n| truthy(n)).cloned().unwrap_or(id.clone());
                    got.push(json!({"src": "builder", "id": id, "name": name, "port": port}));
                }
            }
            // (Python: a KeyError part way through keeps the ones before it)
            let _ = ok;
            out.extend(got);
        }
    }
    let f = data_dir.join("hud-builder");
    let eport = read_json(&f.join("config.json")).and_then(|c| c.get("http_port").cloned()).map(|p| int_of(&p).unwrap_or(0)).unwrap_or(0);
    if eport != 0 {
        for h in crate::store::Store::new(f.join("huds")).list() {
            out.push(json!({"src": "embed", "id": h["id"], "name": h["name"], "port": eport}));
        }
    }
    out
}

/// What SCC Broadcast Engine says about the other parts: (port, status).
pub type PartsFn = Box<dyn Fn(&str) -> Option<(u16, String)> + Send + Sync>;
static PARTS: OnceLock<PartsFn> = OnceLock::new();

/// Lets the app say each part's port and status (`sccbe.parts.BY_KEY`); until
/// then a part is on its usual port and "off" (as in a part run on its own).
pub fn set_parts(f: PartsFn) {
    let _ = PARTS.set(f);
}

fn part_info(key: &str) -> Option<(u16, String)> {
    PARTS.get().and_then(|f| f(key))
}

fn builder_port() -> u16 {
    part_info("builder").map(|(p, _)| p).filter(|p| *p != 0).unwrap_or(8800)
}

fn host(req: &Req) -> String {
    let h = req.header("host").unwrap_or("").trim().to_string();
    if h.starts_with('[') {
        return format!("{}]", h.split(']').next().unwrap_or(""));
    }
    let h = h.split(':').next().unwrap_or("").to_string();
    if host_re().is_match(&h) {
        h
    } else {
        "127.0.0.1".into()
    }
}

const PICKS: [&str; 9] = ["design", "profile", "layout", "look", "hudcopy", "hudedit", "still", "anim", "rwin"];

fn reply(body: &Value, status: u16) -> Resp {
    Resp::json_status(body, status)
}

fn reply_bytes(body: Vec<u8>, ctype: &str, cache: bool) -> Resp {
    Resp::new(200)
        .header("Content-Type", ctype)
        .header("Cache-Control", if cache { "max-age=31536000, immutable" } else { "no-store" })
        .header("Access-Control-Allow-Origin", "*")
        .body(body)
}

// --- recolours shipped with the app for one person's copy ---
fn presets_file(data_dir: &Path) -> PathBuf {
    folder(data_dir).join("presets.json")
}

/// `PRESET_DIR`: web/hudedit-presets in HUD Builder's resources.
pub fn preset_dir() -> PathBuf {
    crate::config::web_dir().join("hudedit-presets")
}

/// `apply_presets(data_dir, preset_dir)`: the shipped presets that haven't run
/// on this data folder's copies yet; [(preset id, copy id)] applied now.
pub fn apply_presets(data_dir: &Path, preset_dir_: Option<&Path>) -> Result<Vec<(String, String)>> {
    let pd = preset_dir_.map(Path::to_path_buf).unwrap_or_else(preset_dir);
    let Ok(mut names) = list_dir(&pd) else { return Ok(vec![]) };
    names.sort();
    let mut done: Map<String, Value> = read_json(&presets_file(data_dir))
        .and_then(|d| d.get("applied").filter(|a| truthy(a)).and_then(Value::as_object).cloned())
        .unwrap_or_default();
    let copies = list_copies(data_dir);
    let mut out = vec![];
    for name in names {
        let Some(pre) = read_json(&pd.join(&name).join("preset.json")) else { continue };
        let pid = pre.get("id").filter(|v| truthy(v)).map(pyjson::py_str).unwrap_or_else(|| name.clone());
        let base = key_s(&pre.get("base").filter(|v| truthy(v)).map(pyjson::py_str).unwrap_or_default())?;
        let want = pre.get("copy_name").filter(|v| truthy(v)).map(pyjson::py_str).unwrap_or_default().to_lowercase();
        if want.is_empty() {
            continue;
        }
        let empty = Map::new();
        let rules_pre = pre.get("rules").filter(|v| truthy(v)).and_then(Value::as_object).unwrap_or(&empty);
        for c in &copies {
            let cid = c["id"].as_str().unwrap_or("").to_string();
            let already = done.get(&pid).and_then(Value::as_array).map(|a| a.iter().any(|x| x.as_str() == Some(cid.as_str()))).unwrap_or(false);
            if c["base"].as_str() != Some(base.as_str()) || !c["name"].as_str().unwrap_or("").to_lowercase().contains(&want) || already {
                continue;
            }
            let mut stored: Map<String, Value> = Map::new();
            for r in rules_pre.values() {
                if let Some(pic) = r.get("img").filter(|p| truthy(p)) {
                    let pic_s = pyjson::py_str(pic);
                    if !stored.contains_key(&pic_s) {
                        let file = pd.join(&name).join(crate::store::split_name(&pic_s).0 + &crate::store::split_name(&pic_s).1);
                        let data = fs::read(&file)?;
                        stored.insert(pic_s.clone(), json!(store_upload(data_dir, &pic_s, &data)?));
                    }
                }
            }
            let k = copy_key(&base, &cid)?;
            let cur = load(data_dir, &k)?;
            let mut rules = cur["rules"].as_object().cloned().unwrap_or_default();
            for (sel, r) in rules_pre {
                let mut r = r.as_object().cloned().unwrap_or_default();
                if let Some(img) = r.get("img").filter(|p| truthy(p)) {
                    let s = pyjson::py_str(img);
                    r.insert("img".into(), stored[&s].clone());
                }
                let mut merged = rules.get(sel).and_then(Value::as_object).cloned().unwrap_or_default();
                for (kk, vv) in r {
                    merged.insert(kk, vv);
                }
                rules.insert(sel.clone(), Value::Object(merged));
            }
            let mut doc = cur.clone();
            doc["rules"] = Value::Object(rules);
            save(data_dir, &k, &doc, Some(&cur["rev"]))?;
            let e = done.entry(pid.clone()).or_insert(json!([]));
            if let Some(a) = e.as_array_mut() {
                a.push(json!(cid));
            }
            out.push((pid.clone(), cid));
        }
    }
    if !out.is_empty() {
        let _g = LOCK.lock();
        write(&presets_file(data_dir), &json!({"applied": done}))?;
    }
    Ok(out)
}

static PRESETS_DONE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Content type of an uploaded asset (`mimetypes.guess_type`, .woff2 as font/woff2).
fn asset_type(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    scc_core::http::mime_for_ext(&ext)
}

/// `handle(req, method, path, data_dir)`: answers /hudedit.js, /hudedit/...
/// and /overlay (when a HUD Builder HUD is picked as live). None: not one of
/// these (the HUD app goes on with its own routes).
pub fn handle(req: &Req, data_dir: &Path) -> Option<Resp> {
    {
        let mut done = PRESETS_DONE.lock();
        if !done.iter().any(|d| d == data_dir) {
            done.push(data_dir.to_path_buf());
            drop(done);
            // (a shipped recolour must never stop the HUD)
            let _ = apply_presets(data_dir, None);
        }
    }
    let method = req.method.as_str();
    let p = req.path.as_str();
    if p == "/overlay" && method == "GET" {
        let live = get_live(data_dir);
        let q = req.qs();
        if let Some(c) = live["custom"].as_object() {
            if !PICKS.iter().any(|k| q.contains_key(*k)) {
                let loc = format!("http://{}:{}/hud/{}", host(req), pyjson::py_str(&c["port"]), pyjson::py_str(&c["id"]));
                return Some(Resp::new(302).header("Location", loc).header("Cache-Control", "no-store"));
            }
        }
        return None;
    }
    if p != "/hudedit.js" && !p.starts_with("/hudedit/") {
        return None;
    }
    Some(match answer(req, data_dir) {
        Ok(r) => r,
        Err(Error::Key(m)) => reply(&json!({"error": key_text(&m)}), 404),
        Err(Error::Conflict(rev)) => reply(&json!({"error": format!("saved since (version {})", rev)}), 400),
        Err(Error::Value(m)) => reply(&json!({"error": if m.is_empty() { "ValueError".to_string() } else { m }}), 400),
    })
}

fn q1(req: &Req, k: &str) -> String {
    req.q(k).unwrap_or_default()
}

fn web_script(name: &str) -> Result<Resp> {
    let p = crate::config::web_dir().join(name);
    let data = fs::read(&p).map_err(|e| Error::Value(format!("{}: {}", scc_shared::enginelink::py_oserror(&e), scc_gfximport::common::py_repr(&p.to_string_lossy()))))?;
    Ok(reply_bytes(data, "text/javascript; charset=utf-8", false))
}

fn answer(req: &Req, data_dir: &Path) -> Result<Resp> {
    let p = req.path.as_str();
    if req.method == "GET" {
        match p {
            "/hudedit.js" => return web_script("hudedit.js"),
            "/hudedit/picker.js" => return web_script("hudpicker.js"),
            "/hudedit/ping" => return Ok(reply(&json!({"ok": true}), 200)),
            "/hudedit/edits" => {
                let design = q1(req, "design");
                let (mut doc, same_key) = if q1(req, "live") == "1" {
                    let (mut doc, served) = live_edits(data_dir, &design)?;
                    doc["served"] = json!(served);
                    let same = q1(req, "served") == served;
                    (doc, same)
                } else {
                    (load(data_dir, &design)?, true)
                };
                let seen = q1(req, "rev");
                if same_key && !seen.is_empty() && seen.chars().all(|c| c.is_ascii_digit()) && seen.parse::<i64>().ok() == doc["rev"].as_i64() {
                    return Ok(reply(&json!({"rev": doc["rev"], "same": true}), 200));
                }
                let _ = &mut doc;
                return Ok(reply(&doc, 200));
            }
            "/hudedit/live" => {
                let game = q1(req, "game");
                let mut out = get_live(data_dir);
                out["copies"] = Value::Array(list_copies(data_dir));
                out["customs"] = Value::Array(if game.is_empty() { vec![] } else { custom_huds(data_dir, &game) });
                return Ok(reply(&out, 200));
            }
            "/hudedit/copies" => {
                let mut deleted = deleted_copies(data_dir);
                deleted.truncate(30);
                return Ok(reply(&json!({"copies": list_copies(data_dir), "deleted": deleted}), 200));
            }
            "/hudedit/history" => return Ok(reply(&json!({"versions": history(data_dir, &q1(req, "design"))?}), 200)),
            _ => {}
        }
        if let Some(name) = p.strip_prefix("/hudedit/asset/").filter(|n| !n.is_empty()) {
            let name = scc_core::util::unquote(name);
            if asset_re().is_match(&name) {
                let full = folder(data_dir).join("assets").join(&name);
                if full.is_file() {
                    let data = fs::read(&full)?;
                    return Ok(reply_bytes(data, asset_type(&name), true));
                }
            }
        }
        return Ok(reply(&json!({"error": "not found"}), 404));
    }
    if req.method != "POST" {
        return Ok(reply(&json!({"error": "not allowed"}), 405));
    }
    if !req.is_local() {
        return Ok(reply(&json!({"error": "HUDs can only be edited on the PC they run on"}), 403));
    }
    if req.body.len() > MAX_UPLOAD {
        return Ok(reply(&json!({"error": "That file is too big"}), 413));
    }
    if p == "/hudedit/upload" {
        return Ok(reply(&json!({"name": store_upload(data_dir, &q1(req, "name"), &req.body)?}), 200));
    }
    let body = if req.body.is_empty() {
        json!({})
    } else {
        let text = String::from_utf8_lossy(&req.body).into_owned();
        pyjson::loads(&text).map_err(|_| Error::Value(pyjson::loads_error(&text).unwrap_or_else(|| "Expecting value".into())))?
    };
    if !body.is_object() {
        return Err(Error::Value("Bad request".into()));
    }
    let g = |k: &str| body.get(k).unwrap_or(&Value::Null);
    match p {
        "/hudedit/save" => {
            let design = key(g("design"))?;
            match save(data_dir, &design, g("edits"), body.get("base_rev")) {
                Err(Error::Conflict(rev)) => Ok(reply(
                    &json!({"error": "These changes were saved somewhere else meanwhile.", "rev": rev, "conflict": true}),
                    409,
                )),
                Err(e) => Err(e),
                Ok(doc) => Ok(reply(&json!({"ok": true, "rev": doc["rev"], "saved": doc["saved"]}), 200)),
            }
        }
        "/hudedit/copies" => Ok(reply(&copies_post(data_dir, &body)?, 200)),
        "/hudedit/restore" => {
            let design = key(g("design"))?;
            let mut doc = restore(data_dir, &design, g("version"))?;
            doc["ok"] = json!(true);
            Ok(reply(&doc, 200))
        }
        _ => Ok(reply(&json!({"error": "not found"}), 404)),
    }
}

// --- what can be edited (HUD Builder's Game HUDs page) ---
/// (part key, game, title, default port).
pub const GAMES: [(&str, &str, &str, u16); 7] = [
    ("lol", "lol", "League of Legends", 8777),
    ("val", "valorant", "VALORANT", 8778),
    ("cod", "cod", "Call of Duty", 8780),
    ("rl", "rl", "Rocket League", 8781),
    ("smash", "smash", "Smash Ultimate", 8784),
    ("ow", "overwatch", "Overwatch", 8785),
    ("r6", "r6", "Rainbow Six Siege", 8786),
];

/// (game, design key, name, page to open (on the HUD's port), what it is).
pub const DESIGNS: [(&str, &str, &str, &str, &str); 21] = [
    ("valorant", "val-scc2027", "SCC 2027", "/overlay?design=scc2027", "In-game HUD"),
    ("valorant", "val-scc2027", "SCC 2027 scoreboard", "/scoreboard?design=scc2027", "Buy-phase board (same design as the HUD)"),
    ("valorant", "val-default2026-hud", "Default 2026", "/overlay?design=default2026", "In-game HUD"),
    ("valorant", "val-default2026-board", "Default 2026 scoreboard", "/scoreboard?design=default2026", "Buy-phase board"),
    ("valorant", "val-agent-select", "Agent select", "/agent-select?look=default", "Board"),
    ("valorant", "val-agent-select-champions", "Agent select (Champions)", "/agent-select?look=champions", "Board"),
    ("valorant", "val-mapbans", "Map bans", "/map-bans?bo=3", "Board"),
    ("cod", "cod-overlay", "CDL / codcaster HUD", "/overlay", "In-game HUD"),
    ("cod", "cod-mapbans", "Map picks & bans", "/map-bans", "Board"),
    ("rl", "rl-newgerrit", "NEW GERRIT", "/overlay-newgerrit", "In-game HUD"),
    ("rl", "rl-gerrit2026", "Gerrit 2026", "/overlay-gerrit2026", "In-game HUD"),
    ("rl", "rl-classic", "Classic", "/overlay-classic", "In-game HUD"),
    ("smash", "smash-scoreboard", "Crews scoreboard", "/scoreboard", "Overlay"),
    ("overwatch", "ow-overlay", "Overwatch HUD", "/overlay", "In-game HUD (all three styles)"),
    ("overwatch", "ow-mapbans", "Map bans", "/map-bans?bg=0", "Board"),
    ("r6", "r6-topbar", "R6 HUD (Figma top bar)", "/overlay", "In-game HUD"),
    ("r6", "r6-mapbans", "Map bans", "/map-bans", "Board"),
    ("r6", "r6-summary", "Series summary", "/series-summary", "Board"),
    ("lol", "lol-draft-scc27", "Draft SCC 2027 (fearless)", "/draft?layout=scc27", "Champ select"),
    ("lol", "lol-draft-europe", "Draft Europe", "/draft?layout=europe", "Champ select"),
    ("lol", "lol-draft-lec", "Draft LEC", "/draft?layout=lec", "Champ select"),
];

fn lol_profiles() -> Vec<(String, String)> {
    vec![("scc-2026".into(), "SCC 2026".into()), ("scc-2026-static".into(), "SCC 2026 - Static".into())]
}

/// `_ports()`: {part key: (port, status)}.
fn ports() -> Vec<(&'static str, u16, String)> {
    GAMES
        .iter()
        .map(|(k, _, _, port)| match part_info(k) {
            Some((p, st)) => (*k, if p != 0 { p } else { *port }, st),
            None => (*k, *port, if PARTS.get().is_some() { String::new() } else { "off".to_string() }),
        })
        .collect()
}

fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        ureq::Agent::config_builder().proxy(None).http_status_as_error(false).user_agent("Python-urllib/3.13").build().new_agent()
    })
}

/// `_get(url, timeout)`: the JSON reply (an error status is an error).
pub fn get_json(url: &str, timeout: f64) -> std::result::Result<Value, String> {
    let resp = agent().get(url).config().timeout_global(Some(Duration::from_secs_f64(timeout))).build().call().map_err(|e| e.to_string())?;
    let code = resp.status().as_u16();
    let body = resp.into_body().with_config().limit(64 << 20).read_to_vec().map_err(|e| e.to_string())?;
    if !(200..300).contains(&code) {
        return Err(format!("HTTP Error {}", code));
    }
    pyjson::loads(&String::from_utf8_lossy(&body)).map_err(|e| e.to_string())
}

/// `_post(url, body, timeout)`.
fn post_json(url: &str, body: &Value, timeout: f64) -> Result<Value> {
    let resp = agent()
        .post(url)
        .config()
        .timeout_global(Some(Duration::from_secs_f64(timeout)))
        .build()
        .header("Content-Type", "application/json")
        .send(pyjson::dumps(body))
        .map_err(|_| Error::Value("That game HUD isn't running. Turn it on to change its copies".into()))?;
    let code = resp.status().as_u16();
    let data = resp.into_body().with_config().limit(64 << 20).read_to_vec().unwrap_or_default();
    let text = String::from_utf8_lossy(&data).into_owned();
    if !(200..300).contains(&code) {
        let msg = pyjson::loads(&text).ok().and_then(|v| v.get("error").filter(|e| truthy(e)).map(pyjson::py_str));
        return Err(Error::Value(msg.unwrap_or_else(|| format!("The HUD answered {}", code))));
    }
    pyjson::loads(&text).map_err(|_| Error::Value(pyjson::loads_error(&text).unwrap_or_else(|| "Expecting value".into())))
}

/// `copies_action(body)`: make / rename / delete / bring back / put on air a
/// copy, in the game HUD app that has it (body["part"]).
pub fn copies_action(body: &Value) -> Result<Value> {
    let part = s_or_empty(body.get("part"));
    let ps = ports();
    let Some((_, port, _)) = ps.iter().find(|(k, _, _)| *k == part) else {
        return Err(Error::Value("Unknown game HUD".into()));
    };
    let mut rest = body.as_object().cloned().unwrap_or_default();
    rest.shift_remove("part");
    post_json(&format!("http://127.0.0.1:{}/hudedit/copies", port), &Value::Object(rest), 5.0)
}

fn with_copy(path: &str, cid: &str) -> String {
    format!("{}{}hudcopy={}", path, if path.contains('?') { "&" } else { "?" }, cid)
}

/// `catalog(only_game)`: every HUD design that can be edited, and whether its
/// HUD is running (each game HUD asked at once).
pub fn catalog(only_game: Option<&str>) -> Vec<Value> {
    let ps = ports();
    let games: Vec<_> = GAMES.iter().filter(|g| only_game.map(|o| o.is_empty() || g.1 == o).unwrap_or(true)).collect();
    let results: Mutex<Vec<(String, bool, Option<Value>)>> = Mutex::new(vec![]);
    std::thread::scope(|s| {
        let mut hs = vec![];
        for (key, game, _, _) in &games {
            let port = ps.iter().find(|(k, _, _)| k == key).map(|x| x.1).unwrap_or(0);
            let results = &results;
            hs.push(s.spawn(move || {
                let alive = get_json(&format!("http://127.0.0.1:{}/hudedit/ping", port), 0.8).map(|v| truthy(v.get("ok").unwrap_or(&Value::Null))).unwrap_or(false);
                let mut copies = None;
                if alive {
                    copies = Some(match get_json(&format!("http://127.0.0.1:{}/hudedit/copies", port), 0.8) {
                        Ok(mut c) => {
                            match get_json(&format!("http://127.0.0.1:{}/hudedit/live?game={}", port, game), 2.5) {
                                Ok(l) => {
                                    if c.is_object() {
                                        c["live"] = l;
                                    }
                                }
                                Err(_) => {}
                            }
                            c
                        }
                        Err(_) => json!({}),
                    });
                }
                results.lock().push((key.to_string(), alive, copies));
            }));
        }
        for h in hs {
            let _ = h.join();
        }
    });
    let results = results.into_inner();
    let alive = |k: &str| results.iter().any(|(kk, a, _)| kk == k && *a);
    let copies_of = |k: &str| results.iter().find(|(kk, _, _)| kk == k).and_then(|(_, _, c)| c.clone()).unwrap_or(json!({}));
    let mut profiles = lol_profiles();
    if alive("lol") {
        let port = ps.iter().find(|(k, _, _)| *k == "lol").map(|x| x.1).unwrap_or(8777);
        if let Ok(Value::Array(got)) = get_json(&format!("http://127.0.0.1:{}/api/profiles", port), 0.8) {
            if !got.is_empty() {
                profiles = got
                    .iter()
                    .filter(|p| p.get("id").map(truthy).unwrap_or(false))
                    .map(|p| {
                        let id = pyjson::py_str(&p["id"]);
                        let name = p.get("name").filter(|n| truthy(n)).map(pyjson::py_str).unwrap_or_else(|| id.clone());
                        (id, name)
                    })
                    .collect();
            }
        }
    }
    let mut out = vec![];
    for (key, game, title, _) in games {
        let (_, port, status) = ps.iter().find(|(k, _, _)| k == key).cloned().unwrap();
        let mut rows: Vec<Value> = vec![];
        if *game == "lol" {
            for (id, name) in &profiles {
                rows.push(json!({"key": format!("lol-overlay:{}", id), "name": name, "path": format!("/overlay?profile={}", id), "what": "In-game HUD profile"}));
            }
        }
        for (g, k, n, p, what) in DESIGNS {
            if g == *game {
                rows.push(json!({"key": k, "name": n, "path": p, "what": what}));
            }
        }
        let got = copies_of(key);
        for c in got.get("copies").and_then(Value::as_array).cloned().unwrap_or_default() {
            let base = s_or_empty(c.get("base"));
            let cpath = s_or_empty(c.get("path"));
            let cid = s_or_empty(c.get("id"));
            let of = rows
                .iter()
                .position(|r| r["key"].as_str() == Some(base.as_str()) && r["path"].as_str() == Some(cpath.as_str()))
                .or_else(|| rows.iter().position(|r| r["key"].as_str() == Some(base.as_str())));
            let Ok(ck) = copy_key(&base, &cid) else { continue };
            let of_name = of.map(|i| pyjson::py_str(&rows[i]["name"])).unwrap_or_else(|| base.clone());
            let row = json!({"key": ck, "name": c.get("name").cloned().unwrap_or(Value::Null), "path": with_copy(&cpath, &cid),
                             "what": format!("Copy of {}", of_name), "copy": {"id": c.get("id").cloned().unwrap_or(Value::Null), "base": c.get("base").cloned().unwrap_or(Value::Null), "path": c.get("path").cloned().unwrap_or(Value::Null)}});
            let mut at = of.map(|i| i + 1).unwrap_or(rows.len());
            while at < rows.len() && rows[at].get("copy").map(truthy).unwrap_or(false) {
                at += 1;
            }
            rows.insert(at, row);
        }
        let live = got.get("live").filter(|l| truthy(l)).cloned().unwrap_or(json!({}));
        let empty = Map::new();
        let active = live.get("active").filter(|a| truthy(a)).and_then(Value::as_object).unwrap_or(&empty);
        let has_custom = live.get("custom").map(truthy).unwrap_or(false);
        for r in rows.iter_mut() {
            let is_copy = r.get("copy").map(truthy).unwrap_or(false);
            let base = if is_copy { s_or_empty(r["copy"].get("base")) } else { s_or_empty(r.get("key")) };
            let on = active.get(&base);
            let lv = !has_custom
                && if is_copy { on.map(|o| *o == r["copy"]["id"]).unwrap_or(r["copy"]["id"].is_null()) } else { !on.map(truthy).unwrap_or(false) };
            r["live"] = json!(lv);
        }
        let live_o = live.as_object().map(|o| !o.is_empty()).unwrap_or(false);
        out.push(json!({"part": key, "game": game, "title": title, "port": port, "running": alive(key),
                        "status": status, "designs": rows, "deleted": got.get("deleted").filter(|d| truthy(d)).cloned().unwrap_or(json!([])),
                        "live": live.get("custom").cloned().unwrap_or(Value::Null), "customs": live.get("customs").filter(|d| truthy(d)).cloned().unwrap_or(json!([])),
                        "has_live": live_o}));
    }
    out
}

#[cfg(test)]
mod tests;
