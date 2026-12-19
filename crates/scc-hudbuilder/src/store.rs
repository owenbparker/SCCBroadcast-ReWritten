//! Port of apps/hudbuilder/hudbuilder/store.py: the HUDs, one folder each in
//! huds/, with its design and its pictures.
//!
//! ```text
//! huds/<id>/hud.json    {"id", "name", "game", "rev", "updated", "layers", "vars", "values", "shown"}
//! huds/<id>/assets/     its pictures, videos and fonts
//! huds-deleted/<id>-<ms>/   a deleted HUD (its folder as it was, plus deleted.json)
//! ```
//!
//! A design saved from the editor never overwrites the values: the control
//! panel may have changed them while the editor had the HUD open.

use crate::fontnames;
use parking_lot::{Condvar, Mutex, ReentrantMutex};
use regex::Regex;
use scc_core::pyjson::{self, truthy};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// `GAMES` (key, title), in the Python dict's order.
pub const GAMES: [(&str, &str); 7] = [
    ("other", "Other game"),
    ("lol", "League of Legends"),
    ("valorant", "VALORANT"),
    ("cod", "Call of Duty"),
    ("rl", "Rocket League"),
    ("smash", "Super Smash Bros. Ultimate"),
    ("overwatch", "Overwatch 2"),
];
pub const KINDS: [&str; 6] = ["text", "number", "toggle", "color", "image", "choice"];
pub const FONT_TYPES: [&str; 4] = [".ttf", ".otf", ".woff", ".woff2"];
pub const ASSET_TYPES: [&str; 13] =
    [".png", ".jpg", ".jpeg", ".webp", ".gif", ".svg", ".webm", ".mp4", ".json", ".ttf", ".otf", ".woff", ".woff2"];
pub const MAX_ASSET: usize = 200 << 20;

/// The errors the Python raises, as the server answers them.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// `KeyError(msg)`: 404 {"error": msg}.
    Key(String),
    /// `ValueError` / `TypeError` / `OSError`: 400 {"error": msg}.
    Value(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Key(m) | Error::Value(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Value(scc_shared::enginelink::py_oserror(&e))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn games_json() -> Value {
    let mut m = Map::new();
    for (k, v) in GAMES {
        m.insert(k.into(), json!(v));
    }
    Value::Object(m)
}

pub fn is_game(g: &str) -> bool {
    GAMES.iter().any(|(k, _)| *k == g)
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

fn id_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^[a-z0-9]{6,40}$")
}

/// `new_id(prefix)`: prefix + 10 random hex digits.
pub fn new_id(prefix: &str) -> String {
    let n: u64 = rand::random();
    format!("{}{:010x}", prefix, n & 0xff_ffff_ffff)
}

/// Python `str[:n]` by characters.
pub fn chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Python `str.strip()` (Unicode whitespace).
pub fn strip(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// Python `re.sub(r"\s+", " ", s)`.
pub fn squash(s: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\s+").replace_all(s, " ").into_owned()
}

/// `clean_name(name, fallback)`.
pub fn clean_name(name: &Value, fallback: &str) -> String {
    let name = chars(strip(&squash(&py_str_or_empty(name))), 80);
    if name.is_empty() {
        fallback.to_string()
    } else {
        name
    }
}

/// Python `str(x or "")`.
pub fn py_str_or_empty(v: &Value) -> String {
    if truthy(v) {
        pyjson::py_str(v)
    } else {
        String::new()
    }
}

/// `clean_var(v)`.
pub fn clean_var(v: &Value) -> Result<Value> {
    let g = |k: &str| v.get(k).unwrap_or(&Value::Null);
    let kind = match g("kind").as_str() {
        Some(k) if KINDS.contains(&k) => k,
        _ => "text",
    };
    static NAME: OnceLock<Regex> = OnceLock::new();
    let name = chars(strip(&re(&NAME, r"[{}!|]").replace_all(&py_str_or_empty(g("name")), "")), 60);
    if name.is_empty() {
        return Err(Error::Value("A variable needs a name".into()));
    }
    let value = if g("value").is_null() { String::new() } else { pyjson::py_str(g("value")) };
    let mut out = Map::new();
    out.insert("name".into(), json!(name));
    out.insert("kind".into(), json!(kind));
    out.insert("value".into(), json!(value));
    if kind == "number" {
        out.insert("step".into(), if truthy(g("step")) { g("step").clone() } else { json!(1) });
        for k in ["min", "max"] {
            let x = g(k);
            if !(x.is_null() || x.as_str() == Some("")) {
                out.insert(k.into(), x.clone());
            }
        }
    }
    if kind == "choice" {
        let opts: Vec<Value> = match g("options") {
            o if truthy(o) => iter_py(o).map(|o| pyjson::py_str(&o)).filter(|s| !strip(s).is_empty()).take(50).map(Value::from).collect(),
            _ => vec![],
        };
        out.insert("options".into(), Value::Array(opts));
    }
    if truthy(g("group")) {
        out.insert("group".into(), json!(chars(&pyjson::py_str(g("group")), 40)));
    }
    Ok(Value::Object(out))
}

/// Iterating a JSON value the way Python iterates it (a list's items, a
/// dict's keys, a string's characters).
fn iter_py(v: &Value) -> Box<dyn Iterator<Item = Value> + '_> {
    match v {
        Value::Array(a) => Box::new(a.iter().cloned()),
        Value::Object(o) => Box::new(o.keys().map(|k| Value::from(k.clone()))),
        Value::String(s) => Box::new(s.chars().map(|c| Value::from(c.to_string()))),
        _ => Box::new(std::iter::empty()),
    }
}

/// `tables(hud)`: {"HUD": rows} for {{HUD!name}}.
pub fn tables(hud: &Value) -> Map<String, Value> {
    let empty = Map::new();
    let values = hud.get("values").and_then(Value::as_object).unwrap_or(&empty);
    let mut rows = vec![json!(["Variable", "Value"])];
    for v in hud.get("vars").and_then(Value::as_array).map(|a| a.as_slice()).unwrap_or(&[]) {
        let name = v.get("name").and_then(Value::as_str).unwrap_or("");
        let mut val = match values.get(name) {
            Some(x) => x.clone(),
            None => v.get("value").cloned().unwrap_or(json!("")),
        };
        if v.get("kind").and_then(Value::as_str) == Some("toggle") {
            let s = pyjson::py_str(&val).to_lowercase();
            val = json!(if ["1", "true", "yes", "on"].contains(&s.as_str()) { "1" } else { "" });
        }
        rows.push(json!([name, pyjson::py_str(&val)]));
    }
    let mut m = Map::new();
    m.insert("HUD".into(), Value::Array(rows));
    m
}

fn len_of(v: Option<&Value>) -> usize {
    match v {
        Some(Value::Array(a)) => a.len(),
        Some(Value::Object(o)) => o.len(),
        Some(Value::String(s)) => s.chars().count(),
        _ => 0,
    }
}

/// `summary(hud)`.
pub fn summary(hud: &Value) -> Value {
    json!({"id": hud["id"], "name": hud["name"], "game": hud.get("game").cloned().unwrap_or(json!("other")),
           "rev": hud.get("rev").cloned().unwrap_or(json!(0)), "updated": hud.get("updated").cloned().unwrap_or(json!(0)),
           "layers": len_of(hud.get("layers")), "vars": len_of(hud.get("vars"))})
}

fn now() -> f64 {
    scc_core::util::now()
}

fn ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn ext_of(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    // os.path.splitext: a leading dot isn't an extension
    let trimmed = base.trim_start_matches('.');
    match trimmed.rfind('.') {
        Some(i) => trimmed[i..].to_string(),
        None => String::new(),
    }
}

/// `os.path.splitext(os.path.basename(name))`.
pub fn split_name(name: &str) -> (String, String) {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name).to_string();
    let ext = ext_of(&base);
    (base[..base.len() - ext.len()].to_string(), ext)
}

fn asset_name_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"[^A-Za-z0-9 _.-]+")
}

/// The HUDs.
pub struct Store {
    pub folder: PathBuf,
    /// Deleted HUDs are moved here, next to huds/, never removed.
    pub trash: PathBuf,
    lock: ReentrantMutex<()>,
    cache: Mutex<HashMap<String, Value>>,
    /// Goes up on every change (the live pages follow it).
    version: Mutex<u64>,
    cond: Condvar,
}

impl Store {
    pub fn new(folder: impl Into<PathBuf>) -> Store {
        let folder = folder.into();
        let _ = fs::create_dir_all(&folder);
        let abs = std::path::absolute(&folder).unwrap_or(folder.clone());
        let trash = abs.parent().map(|p| p.join("huds-deleted")).unwrap_or_else(|| PathBuf::from("huds-deleted"));
        Store { folder, trash, lock: ReentrantMutex::new(()), cache: Mutex::new(HashMap::new()), version: Mutex::new(0), cond: Condvar::new() }
    }

    // --- reading ---
    /// `path(hud_id, *rest)`.
    pub fn path(&self, hud_id: &str, rest: &[&str]) -> Result<PathBuf> {
        if !id_re().is_match(hud_id) {
            return Err(Error::Key("no such HUD".into()));
        }
        let mut p = self.folder.join(hud_id);
        for r in rest {
            p.push(r);
        }
        Ok(p)
    }

    /// `list()`: every HUD's summary, the last changed first.
    pub fn list(&self) -> Vec<Value> {
        let mut names: Vec<String> = fs::read_dir(&self.folder)
            .map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        names.sort();
        let mut out: Vec<Value> = names.iter().filter_map(|n| self.get(n).ok()).map(|h| summary(&h)).collect();
        out.sort_by(|a, b| {
            let (x, y) = (a["updated"].as_f64().unwrap_or(0.0), b["updated"].as_f64().unwrap_or(0.0));
            y.partial_cmp(&x).unwrap_or(std::cmp::Ordering::Equal)
        });
        out
    }

    /// `get(hud_id)`: a copy of the HUD (KeyError "no such HUD").
    pub fn get(&self, hud_id: &str) -> Result<Value> {
        let _g = self.lock.lock();
        if let Some(h) = self.cache.lock().get(hud_id) {
            return Ok(h.clone());
        }
        let p = self.path(hud_id, &["hud.json"])?;
        if !p.is_file() {
            return Err(Error::Key("no such HUD".into()));
        }
        let text = fs::read(&p)?;
        let text = String::from_utf8(text).map_err(|e| Error::Value(e.to_string()))?;
        let mut hud = pyjson::loads(&text).map_err(|_| Error::Value(pyjson::loads_error(&text).unwrap_or_else(|| "bad JSON".into())))?;
        let Some(o) = hud.as_object_mut() else {
            // (Python: item assignment on a non-dict: TypeError)
            return Err(Error::Value("'list' object does not support item assignment".into()));
        };
        o.insert("id".into(), json!(hud_id));
        o.entry("layers").or_insert(json!([]));
        o.entry("vars").or_insert(json!([]));
        o.entry("values").or_insert(json!({}));
        o.entry("shown").or_insert(json!(true));
        self.cache.lock().insert(hud_id.to_string(), hud.clone());
        Ok(hud)
    }

    // --- writing ---
    fn write(&self, mut hud: Value) -> Result<Value> {
        let rev = hud.get("rev").map(|r| if truthy(r) { r.as_i64().or_else(|| r.as_f64().map(|f| f as i64)).unwrap_or(0) } else { 0 }).unwrap_or(0);
        hud["updated"] = json!(now());
        hud["rev"] = json!(rev + 1);
        let id = hud["id"].as_str().unwrap_or("").to_string();
        let folder = self.path(&id, &[])?;
        fs::create_dir_all(folder.join("assets"))?;
        let tmp = folder.join("hud.json.tmp");
        fs::write(&tmp, pyjson::dumps_indent(&hud, 1))?;
        scc_core::safefile::replace(&tmp, &folder.join("hud.json"))?;
        self.cache.lock().insert(id, hud.clone());
        self.changed();
        Ok(hud)
    }

    /// `changed()`: wakes the live pages.
    pub fn changed(&self) {
        let mut v = self.version.lock();
        *v += 1;
        self.cond.notify_all();
    }

    pub fn version(&self) -> u64 {
        *self.version.lock()
    }

    /// `wait(version, timeout)`: the version, once it isn't `version` (or after `timeout`).
    pub fn wait(&self, version: u64, timeout: Duration) -> u64 {
        let mut v = self.version.lock();
        if *v == version {
            self.cond.wait_for(&mut v, timeout);
        }
        *v
    }

    /// `create(name, game, template)`.
    pub fn create(&self, name: &Value, game: &str, template: Option<&Value>) -> Result<Value> {
        let game = if is_game(game) { game } else { "other" };
        let mut hud = json!({"id": new_id("h"), "name": clean_name(name, "New HUD"), "game": game, "rev": 0,
                             "layers": [], "vars": [], "values": {}});
        if let Some(t) = template.filter(|t| truthy(t)) {
            hud["layers"] = match t.get("layers") {
                Some(l) if truthy(l) => l.clone(),
                _ => json!([]),
            };
            let mut vars = vec![];
            if let Some(vs) = t.get("vars").filter(|v| truthy(v)) {
                for v in iter_py(vs) {
                    vars.push(clean_var(&v)?);
                }
            }
            hud["vars"] = Value::Array(vars);
        }
        let _g = self.lock.lock();
        self.write(hud)
    }

    /// `save_design(hud_id, body)`: the editor's save (name, game, layers,
    /// variables; not the values).
    pub fn save_design(&self, hud_id: &str, body: &Value) -> Result<Value> {
        let _g = self.lock.lock();
        let mut hud = self.get(hud_id)?;
        let empty = Map::new();
        let b = body.as_object().unwrap_or(&empty);
        if let Some(n) = b.get("name") {
            let fb = hud["name"].as_str().unwrap_or("").to_string();
            hud["name"] = json!(clean_name(n, &fb));
        }
        if let Some(g) = b.get("game").and_then(Value::as_str).filter(|g| is_game(g)) {
            hud["game"] = json!(g);
        }
        if let Some(l) = b.get("layers") {
            if !l.is_array() {
                return Err(Error::Value("layers must be a list".into()));
            }
            hud["layers"] = l.clone();
        }
        if let Some(vs) = b.get("vars") {
            let mut seen = HashSet::new();
            let mut out = vec![];
            if truthy(vs) {
                for v in iter_py(vs) {
                    if !v.is_object() {
                        return Err(Error::Value(format!("'{}' object has no attribute 'get'", py_type(&v))));
                    }
                    let v = clean_var(&v)?;
                    let n = v["name"].as_str().unwrap_or("").to_string();
                    if !seen.insert(n.to_lowercase()) {
                        return Err(Error::Value(format!("Two variables are called {}", n)));
                    }
                    out.push(v);
                }
            }
            let values: Map<String, Value> = hud["values"]
                .as_object()
                .map(|o| o.iter().filter(|(k, _)| seen.contains(&k.to_lowercase())).map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            hud["values"] = Value::Object(values);
            hud["vars"] = Value::Array(out);
        }
        self.write(hud)
    }

    /// `set_values(hud_id, values)`: the control panel.
    pub fn set_values(&self, hud_id: &str, values: &Value) -> Result<Value> {
        let _g = self.lock.lock();
        let mut hud = self.get(hud_id)?;
        let names: HashMap<String, String> = hud["vars"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v["name"].as_str()).map(|n| (n.to_lowercase(), n.to_string())).collect())
            .unwrap_or_default();
        if truthy(values) {
            let Some(o) = values.as_object() else {
                return Err(Error::Value(format!("'{}' object has no attribute 'items'", py_type(values))));
            };
            for (k, val) in o {
                let Some(name) = names.get(&k.to_lowercase()) else {
                    return Err(Error::Value(format!("This HUD has no variable called {}", k)));
                };
                let s = if val.is_null() { String::new() } else { pyjson::py_str(val) };
                if !hud["values"].is_object() {
                    hud["values"] = json!({});
                }
                hud["values"][name.as_str()] = json!(s);
            }
        }
        self.write(hud)
    }

    /// `set_shown(hud_id, shown)`.
    pub fn set_shown(&self, hud_id: &str, shown: &Value) -> Result<Value> {
        let _g = self.lock.lock();
        let mut hud = self.get(hud_id)?;
        hud["shown"] = json!(truthy(shown));
        self.write(hud)
    }

    pub fn reset_values(&self, hud_id: &str) -> Result<Value> {
        let _g = self.lock.lock();
        let mut hud = self.get(hud_id)?;
        hud["values"] = json!({});
        self.write(hud)
    }

    /// `unique_name(name)`: name, or "name 2", "name 3"... when another HUD has it.
    pub fn unique_name(&self, name: &str) -> String {
        let taken: HashSet<String> = self.list().iter().map(|h| h["name"].as_str().unwrap_or("").to_lowercase()).collect();
        let mut out = clean_name(&json!(name), "New HUD");
        let mut n = 2;
        while taken.contains(&out.to_lowercase()) {
            out = clean_name(&json!(format!("{} {}", name, n)), "New HUD");
            n += 1;
        }
        out
    }

    /// `delete(hud_id, keep)`: kept (keep=true) in huds-deleted/ to bring back.
    pub fn delete(&self, hud_id: &str, keep: bool) -> Result<()> {
        let _g = self.lock.lock();
        let folder = self.path(hud_id, &[])?;
        let hud = self.get(hud_id).ok();
        self.cache.lock().remove(hud_id);
        if folder.is_dir() {
            if keep {
                fs::create_dir_all(&self.trash)?;
                let tid = format!("{}-{}", hud_id, ms());
                move_path(&folder, &self.trash.join(&tid))?;
                let h = hud.unwrap_or(json!({}));
                let name = h.get("name").filter(|v| truthy(v)).cloned().unwrap_or(json!(hud_id));
                let game = h.get("game").filter(|v| truthy(v)).cloned().unwrap_or(json!("other"));
                let meta = json!({"id": hud_id, "name": name, "game": game, "deleted": now()});
                fs::write(self.trash.join(&tid).join("deleted.json"), pyjson::dumps(&meta))?;
            } else {
                fs::remove_dir_all(&folder)?;
            }
        }
        self.changed();
        Ok(())
    }

    /// `deleted()`: [{"tid", "id", "name", "game", "deleted", ...}], newest first.
    pub fn deleted(&self) -> Vec<Value> {
        let mut out = vec![];
        let Ok(d) = fs::read_dir(&self.trash) else { return out };
        for e in d.filter_map(|e| e.ok()) {
            let tid = e.file_name().to_string_lossy().into_owned();
            let Some(meta) = read_json(&self.trash.join(&tid).join("deleted.json")) else { continue };
            if let Value::Object(mut m) = meta {
                m.insert("tid".into(), json!(tid));
                out.push(Value::Object(m));
            }
        }
        out.sort_by(|a, b| {
            let k = |v: &Value| v.get("deleted").filter(|x| truthy(x)).and_then(Value::as_f64).unwrap_or(0.0);
            k(b).partial_cmp(&k(a)).unwrap_or(std::cmp::Ordering::Equal)
        });
        out
    }

    /// `undelete(tid)`: a deleted HUD back (a new id if its old one is taken).
    pub fn undelete(&self, tid: &str) -> Result<Value> {
        let _g = self.lock.lock();
        static TID: OnceLock<Regex> = OnceLock::new();
        if !re(&TID, r"^[a-z0-9]{6,40}-\d{10,16}$").is_match(tid) {
            return Err(Error::Key("no such deleted HUD".into()));
        }
        let src = self.trash.join(tid);
        if !src.join("hud.json").is_file() {
            return Err(Error::Key("no such deleted HUD".into()));
        }
        let mut hud_id = tid.rsplit_once('-').map(|(a, _)| a).unwrap_or(tid).to_string();
        if self.folder.join(&hud_id).exists() {
            hud_id = new_id("h");
        }
        let _ = fs::remove_file(src.join("deleted.json"));
        move_path(&src, &self.folder.join(&hud_id))?;
        let mut hud = self.get(&hud_id)?;
        let name = hud["name"].as_str().map(str::to_string).unwrap_or_else(|| pyjson::py_str(&hud["name"]));
        hud["name"] = json!(self.unique_name(&name));
        self.write(hud)
    }

    /// `duplicate(hud_id, name)`: an editable copy ("<name> copy"), pictures included.
    pub fn duplicate(&self, hud_id: &str, name: Option<&Value>) -> Result<Value> {
        let _g = self.lock.lock();
        let hud = self.get(hud_id)?;
        let want = match name.filter(|n| truthy(n)) {
            Some(n) => pyjson::py_str(n),
            None => format!("{} copy", hud["name"].as_str().unwrap_or("")),
        };
        let mut new = hud.clone();
        let nid = new_id("h");
        new["id"] = json!(nid);
        new["name"] = json!(self.unique_name(&want));
        new["rev"] = json!(0);
        let src = self.path(hud_id, &["assets"])?;
        if src.is_dir() {
            copy_tree(&src, &self.folder.join(&nid).join("assets"))?;
        }
        self.write(new)
    }

    /// `add_asset(hud_id, filename, blob, sub)`: saved in its assets (in the
    /// folder `sub`), named after the file ("name 2.png" for a different file
    /// with the same name; the same file is kept once). A font is named by
    /// its PostScript name.
    pub fn add_asset(&self, hud_id: &str, filename: &str, blob: &[u8], sub: &str) -> Result<String> {
        self.get(hud_id)?;
        let filename = if filename.is_empty() { "picture.png" } else { filename };
        let (mut stem, ext) = split_name(filename);
        let ext = ext.to_lowercase();
        if !ASSET_TYPES.contains(&ext.as_str()) {
            return Err(Error::Value("Send a picture (PNG, JPG, WebP, GIF, SVG), a video (WebM, MP4), a Lottie .json or a font".into()));
        }
        if blob.len() > MAX_ASSET {
            return Err(Error::Value("That file is too big (200 MB at most)".into()));
        }
        if FONT_TYPES.contains(&ext.as_str()) {
            if let Some(ps) = fontnames::names(blob).get("postscript").filter(|s| !s.is_empty()) {
                stem = ps.clone();
            }
        }
        let mut stem = strip(&asset_name_re().replace_all(&stem, "")).to_string();
        if stem.is_empty() {
            stem = "file".into();
        }
        let sub: Vec<String> = sub
            .split('/')
            .map(|x| asset_name_re().replace_all(x, "").trim_matches(|c| c == ' ' || c == '.').to_string())
            .filter(|p| !p.is_empty())
            .collect();
        let sub = sub.join("/");
        let mut folder = self.path(hud_id, &["assets"])?;
        if !sub.is_empty() {
            folder.push(&sub);
        }
        fs::create_dir_all(&folder)?;
        let prefix = if sub.is_empty() { "assets/".to_string() } else { format!("assets/{}/", sub) };
        let mut name = format!("{}{}", stem, ext);
        let mut n = 1;
        while folder.join(&name).exists() {
            if fs::read(folder.join(&name)).map(|b| b == blob).unwrap_or(false) {
                return Ok(prefix + &name);
            }
            n += 1;
            name = format!("{} {}{}", stem, n, ext);
        }
        fs::write(folder.join(&name), blob)?;
        Ok(prefix + &name)
    }

    /// `assets(hud_id)`: "assets/<rel>" of every file, sorted.
    pub fn assets(&self, hud_id: &str) -> Result<Vec<String>> {
        let folder = self.path(hud_id, &["assets"])?;
        let mut out = vec![];
        walk(&folder, "", &mut out);
        out.sort();
        Ok(out.into_iter().map(|r| format!("assets/{}", r)).collect())
    }

    /// `unique_folder(hud_id, name)`: a new folder name in the assets for an
    /// imported design's files.
    pub fn unique_folder(&self, hud_id: &str, name: &str) -> Result<String> {
        let cleaned = asset_name_re().replace_all(name, "");
        let mut base = chars(cleaned.trim_matches(|c| c == ' ' || c == '.'), 60);
        if base.is_empty() {
            base = "Import".into();
        }
        let (mut out, mut n) = (base.clone(), 2);
        while self.path(hud_id, &["assets", &out])?.exists() {
            out = format!("{} {}", base, n);
            n += 1;
        }
        Ok(out)
    }

    /// `asset_file(hud_id, rel)`: path of one of its assets (None if it climbs
    /// out or isn't there).
    pub fn asset_file(&self, hud_id: &str, rel: &str) -> Result<Option<PathBuf>> {
        let base = self.path(hud_id, &["assets"])?;
        Ok(norm_join(&base, rel).filter(|p| p.is_file()))
    }
}

/// `os.path.normpath(os.path.join(base, rel))` when it's inside base (not base itself).
pub fn norm_join(base: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    if rel.starts_with('/') || (rel.len() > 1 && rel.as_bytes()[1] == b':') {
        return None;
    }
    let mut parts: Vec<&str> = vec![];
    for p in rel.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            x => parts.push(x),
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut out = base.to_path_buf();
    for p in parts {
        out.push(p);
    }
    Some(out)
}

pub fn py_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

pub fn read_json(p: &Path) -> Option<Value> {
    let b = fs::read(p).ok()?;
    let t = String::from_utf8(b).ok()?;
    pyjson::loads(&t).ok()
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
    let Ok(d) = fs::read_dir(dir) else { return };
    for e in d.filter_map(|e| e.ok()) {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() { name.clone() } else { format!("{}/{}", rel, name) };
        let p = e.path();
        if p.is_dir() {
            walk(&p, &r, out);
        } else {
            out.push(r);
        }
    }
}

/// `shutil.move`.
pub fn move_path(from: &Path, to: &Path) -> std::io::Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    if from.is_dir() {
        copy_tree(from, to)?;
        fs::remove_dir_all(from)
    } else {
        fs::copy(from, to)?;
        fs::remove_file(from)
    }
}

/// `shutil.copytree(src, dst, dirs_exist_ok=True)`.
pub fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        let p = e.path();
        let d = dst.join(e.file_name());
        if p.is_dir() {
            copy_tree(&p, &d)?;
        } else {
            fs::copy(&p, &d)?;
        }
    }
    Ok(())
}
