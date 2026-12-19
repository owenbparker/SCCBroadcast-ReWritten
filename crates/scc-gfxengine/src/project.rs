//! Port of apps/gfxengine/gfxengine/project.py: the workspace: every graphic
//! (composition), the transitions, the data sources, and the asset files
//! they use.
//!
//! ```text
//! workspace/project.json   compositions, transitions, data sources
//! workspace/assets/...     images, video, fonts, Lottie files (served as assets/...)
//! ```
//!
//! The project is kept as a JSON value, so every field (the Composer's, ones
//! this version doesn't know) is saved back as it was read.

use crate::error::{key, val, R};
use crate::py::{self, g, list};
use parking_lot::{Condvar, Mutex, ReentrantMutex, ReentrantMutexGuard};
use regex::Regex;
use scc_core::pyjson;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

pub const TRANSITION_TYPES: [&str; 6] = ["cut", "fade", "dip", "wipe", "animate", "stinger"];

pub fn default_transitions() -> Value {
    json!([
        {"id": "cut", "name": "Cut", "type": "cut", "enabled": true},
        {"id": "fade", "name": "Fade", "type": "fade", "dur": 500, "enabled": true},
        {"id": "animate", "name": "Animate", "type": "animate", "enabled": true},
        {"id": "dip", "name": "Dip to black", "type": "dip", "dur": 800, "color": "#000000", "enabled": false},
        {"id": "wipe", "name": "Wipe", "type": "wipe", "dur": 600, "direction": "left", "enabled": false},
    ])
}

pub fn anim_none() -> Value {
    json!({"type": "fade", "dur": 300, "delay": 0})
}

/// `prefix + secrets.token_hex(4)`.
pub fn new_id(prefix: &str) -> String {
    let b: [u8; 4] = rand::random();
    format!("{}{}", prefix, hex::encode(b))
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

/// Layer groups: a group of one, or one holding every layer, is no group;
/// and a group's layers sit together in the stack (where its top one is).
/// keep_order: a group with other layers between its own is no group
/// instead (an import: what's drawn over what mustn't change).
pub fn tidy_groups(layers: &mut Vec<Value>, keep_order: bool) {
    let mut count: HashMap<String, usize> = HashMap::new();
    let mut first: HashMap<String, usize> = HashMap::new();
    let mut last: HashMap<String, usize> = HashMap::new();
    for (i, l) in layers.iter().enumerate() {
        let gid = group_of(l);
        if !gid.is_empty() {
            *count.entry(gid.clone()).or_default() += 1;
            first.entry(gid.clone()).or_insert(i);
            last.insert(gid, i);
        }
    }
    let n = layers.len();
    for l in layers.iter_mut() {
        let gid = group_of(l);
        if !gid.is_empty() {
            let c = count[&gid];
            if c < 2 || c == n || (keep_order && last[&gid] - first[&gid] + 1 != c) {
                if let Some(o) = l.as_object_mut() {
                    o.remove("group");
                    o.remove("groupName");
                }
            }
        }
    }
    let mut top: HashMap<String, usize> = HashMap::new();
    for (i, l) in layers.iter().enumerate() {
        let gid = group_of(l);
        if !gid.is_empty() {
            top.insert(gid, i);
        }
    }
    let mut out = Vec::with_capacity(n);
    for (i, l) in layers.iter().enumerate() {
        let gid = group_of(l);
        if gid.is_empty() {
            out.push(l.clone());
        } else if top[&gid] == i {
            out.extend(layers.iter().filter(|m| group_of(m) == gid).cloned());
        }
    }
    *layers = out;
}

/// A layer's group id (`l.get("group")`, truthy), as a key.
fn group_of(l: &Value) -> String {
    let v = g(l, "group");
    if py::truthy(v) {
        pyjson::dumps(v)
    } else {
        String::new()
    }
}

pub const CASTER_GAP: f64 = 20.0;

/// Python's `str.isupper()`.
fn is_upper(s: &str) -> bool {
    let mut cased = false;
    for c in s.chars() {
        if c.is_lowercase() {
            return false;
        }
        if c.is_uppercase() {
            cased = true;
        }
    }
    cased
}

/// "Name Plate Solo" -> "Name Plate Duo" / "Name Plate Trio".
pub fn caster_name(name: &str, n: usize) -> String {
    static SOLO: OnceLock<Regex> = OnceLock::new();
    let solo = re(&SOLO, r"(?i)\b(solo|single|1x|1 caster|one caster)\b");
    if let Some(m) = solo.captures(name) {
        let whole = m.get(0).unwrap();
        let word = m.get(1).unwrap().as_str();
        let mut new = match word.to_lowercase().as_str() {
            "solo" => match n {
                2 => "Duo".to_string(),
                3 => "Trio".to_string(),
                _ => format!("{}x", n),
            },
            "single" | "1 caster" | "one caster" => format!("{} casters", n),
            _ => format!("{}x", n),
        };
        if is_upper(word) {
            new = new.to_uppercase();
        }
        return format!("{}{}{}", &name[..whole.start()], new, &name[whole.end()..]);
    }
    format!("{} ({} casters)", name, n)
}

/// Caster k's own name for a field of caster 1's plate.
pub fn caster_field(field: &str, k: usize) -> String {
    static ONE: OnceLock<Regex> = OnceLock::new();
    if k == 1 || field.is_empty() {
        return field.to_string();
    }
    let one = re(&ONE, r"\b1\b");
    if one.is_match(field) {
        return one.replacen(field, 1, k.to_string().as_str()).into_owned();
    }
    format!("{} {}", field, k)
}

fn caster_tokens(text: &Value, k: usize) -> Value {
    static TOK: OnceLock<Regex> = OnceLock::new();
    static C1: OnceLock<Regex> = OnceLock::new();
    let Some(s) = text.as_str() else { return text.clone() };
    if k == 1 || !s.contains("{{") {
        return text.clone();
    }
    let tok = re(&TOK, r"\{\{[^{}]*\}\}");
    let c1 = re(&C1, r"(?i)\b(caster ?)1\b");
    let out = tok.replace_all(s, |m: &regex::Captures| {
        c1.replace_all(&m[0], |c: &regex::Captures| format!("{}{}", &c[1], k)).into_owned()
    });
    Value::String(out.into_owned())
}

fn fnum(l: &Value, k: &str) -> f64 {
    py::pyfloat(g(l, k)).unwrap_or(0.0)
}

/// (left, top, right, bottom) of a layer as drawn (a turned layer by its turned corners).
pub fn extent(l: &Value) -> (f64, f64, f64, f64) {
    let (x, y, w, h) = (fnum(l, "x"), fnum(l, "y"), fnum(l, "w"), fnum(l, "h"));
    let rot = if py::truthy(g(l, "rotation")) { fnum(l, "rotation") } else { 0.0 };
    let turn = rot.rem_euclid(360.0);
    if turn == 0.0 {
        return (x, y, x + w, y + h);
    }
    let a = turn.to_radians();
    let hw = ((w * a.cos()).abs() + (h * a.sin()).abs()) / 2.0;
    let hh = ((w * a.sin()).abs() + (h * a.cos()).abs()) / 2.0;
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    (cx - hw, cy - hh, cx + hw, cy + hh)
}

fn visible(l: &Value) -> bool {
    py::truthy(l.get("visible").unwrap_or(&Value::Bool(true)))
}

/// A number plus an int or float, the way Python adds them (int + int stays an int).
fn add_num(a: &Value, dx: &Value) -> Value {
    match (a.as_i64(), dx.as_i64()) {
        (Some(x), Some(d)) if a.is_i64() || a.is_u64() => json!(x + d),
        _ => py::num_f(py::pyfloat(a).unwrap_or(0.0) + dx.as_f64().unwrap_or(0.0)),
    }
}

/// A copy of a one-caster graphic with n plates side by side (see the Python).
pub fn caster_version(comp: &Value, n: usize, gap: f64) -> R<Value> {
    static C1N: OnceLock<Regex> = OnceLock::new();
    static C1S: OnceLock<Regex> = OnceLock::new();
    let mut comp = comp.clone();
    let layers: Vec<Value> = list(g(&comp, "layers")).to_vec();
    let mut shown: Vec<&Value> = layers.iter().filter(|l| visible(l)).collect();
    if shown.is_empty() {
        shown = layers.iter().collect();
    }
    if shown.is_empty() {
        return Err(val("This graphic has no layers"));
    }
    let left = shown.iter().map(|l| extent(l).0).fold(f64::INFINITY, f64::min);
    let right = shown.iter().map(|l| extent(l).2).fold(f64::NEG_INFINITY, f64::max);
    let plate = right - left;
    let step = plate + gap;
    let row = plate * n as f64 + gap * (n as f64 - 1.0);
    let width = if py::truthy(g(&comp, "width")) { py::pyfloat(g(&comp, "width")).unwrap_or(1920.0) } else { 1920.0 };
    let mut start = (left + right) / 2.0 - row / 2.0;
    let mut margin = 0f64.max(left.min(width - right));
    if row > width - 2.0 * margin {
        margin = if row <= width { 0.0 } else { (width - row) / 2.0 };
    }
    start = margin.max(start.min(width - margin - row));
    let own_groups = layers.iter().any(|l| py::truthy(g(l, "group")));
    let c1n = re(&C1N, r"(?i)\bcaster ?1\b");
    let c1s = re(&C1S, r"(?i)\b(caster ?)1\b");
    let mut out = vec![];
    for k in 1..=n {
        let dxf = py::round0(start - left) as f64 + (k as f64 - 1.0) * step;
        // (round(start - left) is an int; + 0 * step a float unless k == 1... Python: int + float = float)
        let dx: Value = if k == 1 {
            json!(py::round0(start - left))
        } else if dxf.fract() == 0.0 {
            json!(dxf as i64)
        } else {
            py::num_f(py::round_n(dxf, 2))
        };
        let mut regroup: HashMap<String, String> = HashMap::new();
        let gid = new_id("g");
        for l in &layers {
            let mut c = l.clone();
            let o = c.as_object_mut().unwrap();
            o.insert("id".into(), json!(new_id("l")));
            o.insert("x".into(), add_num(l.get("x").unwrap_or(&json!(0)), &dx));
            if let Some(Value::Array(origin)) = o.get("origin").cloned() {
                if origin.len() == 2 {
                    o.insert("origin".into(), json!([add_num(&origin[0], &dx), origin[1]]));
                }
            }
            if py::truthy(o.get("field").unwrap_or(&Value::Null)) {
                let f = py::pystr(&o["field"]);
                o.insert("field".into(), json!(caster_field(&f, k)));
            }
            for key in ["text", "src", "fill"] {
                if let Some(v) = o.get(key).cloned() {
                    o.insert(key.into(), caster_tokens(&v, k));
                }
            }
            let name = o.get("name").map(py::or_str).unwrap_or_default();
            if k > 1 && c1n.is_match(&name) {
                let nn = c1s.replace_all(&name, |m: &regex::Captures| format!("{}{}", &m[1], k)).into_owned();
                o.insert("name".into(), json!(nn));
            }
            if own_groups {
                if py::truthy(o.get("group").unwrap_or(&Value::Null)) {
                    let gk = pyjson::dumps(&o["group"]);
                    let ng = regroup.entry(gk).or_insert_with(|| new_id("g")).clone();
                    o.insert("group".into(), json!(ng));
                    let gname = { let v = g(l, "groupName"); if py::truthy(v) { py::pystr(v) } else { "Group".into() } };
                    o.insert("groupName".into(), json!(format!("{} ({})", gname, k)));
                }
            } else {
                o.insert("group".into(), json!(gid));
                o.insert("groupName".into(), json!(format!("Caster {}", k)));
            }
            out.push(c);
        }
    }
    tidy_groups(&mut out, false);
    let name = { let v = g(&comp, "name"); if py::truthy(v) { py::pystr(v) } else { "Graphic".into() } };
    let o = comp.as_object_mut().ok_or_else(|| val("Bad graphic"))?;
    o.insert("layers".into(), Value::Array(out));
    o.insert("id".into(), json!(new_id("c")));
    o.insert("name".into(), json!(caster_name(&name, n)));
    Ok(comp)
}

// --- copying one graphic's animations onto another ----------------------

fn plate_box(layers: &[&Value]) -> (f64, f64, f64, f64) {
    let mut shown: Vec<&Value> = layers.iter().copied().filter(|l| visible(l)).collect();
    if shown.is_empty() {
        shown = layers.to_vec();
    }
    let e: Vec<_> = shown.iter().map(|l| extent(l)).collect();
    let left = e.iter().map(|x| x.0).fold(f64::INFINITY, f64::min);
    let top = e.iter().map(|x| x.1).fold(f64::INFINITY, f64::min);
    let right = e.iter().map(|x| x.2).fold(f64::NEG_INFINITY, f64::max);
    let bottom = e.iter().map(|x| x.3).fold(f64::NEG_INFINITY, f64::max);
    (left, top, 1f64.max(right - left), 1f64.max(bottom - top))
}

/// Each layer's job, by index: "name", "text", "line", "picture" or "box".
fn anim_roles(layers: &[&Value]) -> Vec<&'static str> {
    static PIC: OnceLock<Regex> = OnceLock::new();
    let pic = re(&PIC, r"(?i)logo|photo|headshot|avatar|picture|pfp");
    let mut texts: Vec<(usize, f64)> = layers
        .iter()
        .enumerate()
        .filter(|(_, l)| g(l, "type") == "text")
        .map(|(i, l)| {
            let size = if py::truthy(g(l, "size")) { fnum(l, "size") } else { 0.0 };
            (i, -size * if visible(l) { 1.0 } else { 0.5 })
        })
        .collect();
    // (sorted: stable, by key)
    texts.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let name_i = texts.first().map(|t| t.0);
    layers
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let w = if py::truthy(g(l, "w")) { fnum(l, "w") } else { 0.0 };
            let h = if py::truthy(g(l, "h")) { fnum(l, "h") } else { 0.0 };
            let t = g(l, "type").as_str().unwrap_or("");
            if t == "text" {
                if Some(i) == name_i {
                    "name"
                } else {
                    "text"
                }
            } else if w.min(h) <= 6.0 {
                "line"
            } else if ["image", "video", "lottie"].contains(&t)
                && (py::truthy(g(l, "field")) || pic.is_match(&py::or_str(g(l, "name"))))
            {
                "picture"
            } else {
                "box"
            }
        })
        .collect()
}

fn role_fallback(role: &str) -> &'static [&'static str] {
    match role {
        "name" => &["text"],
        "text" => &["name"],
        "line" => &["box"],
        "picture" => &["box"],
        _ => &["picture", "line"],
    }
}

/// target's layers animate like source's (see the Python). Returns how many
/// layers took an animation.
pub fn copy_animations(target: &mut Value, source: &Value) -> usize {
    let src: Vec<&Value> = list(g(source, "layers")).iter().filter(|l| g(l, "anim").is_object()).collect();
    let dst_len = list(g(target, "layers")).len();
    if src.is_empty() || dst_len == 0 {
        return 0;
    }
    let dst_vals: Vec<Value> = list(g(target, "layers")).to_vec();
    let dst: Vec<&Value> = dst_vals.iter().collect();
    let (sbox, dbox) = (plate_box(&src), plate_box(&dst));
    let (srole, drole) = (anim_roles(&src), anim_roles(&dst));
    let spot = |l: &Value, b: (f64, f64, f64, f64)| {
        let (x, y, w, h) = b;
        ((fnum(l, "x") + fnum(l, "w") / 2.0 - x) / w, (fnum(l, "y") + fnum(l, "h") / 2.0 - y) / h)
    };
    let shape = |l: &Value| {
        let w = if py::truthy(g(l, "w")) { fnum(l, "w") } else { 1.0 };
        let h = if py::truthy(g(l, "h")) { fnum(l, "h") } else { 1.0 };
        (1f64.max(w) / 1f64.max(h)).ln()
    };
    let mut src_shown: Vec<usize> = (0..src.len()).filter(|&i| visible(src[i])).collect();
    if src_shown.is_empty() {
        src_shown = (0..src.len()).collect();
    }
    let mut anims = vec![];
    for (di, l) in dst.iter().enumerate() {
        let role = drole[di];
        let mut pool: Vec<usize> = vec![];
        for r in std::iter::once(role).chain(role_fallback(role).iter().copied()) {
            pool = src_shown.iter().copied().filter(|&s| srole[s] == r).collect();
            if !pool.is_empty() {
                break;
            }
        }
        if pool.is_empty() {
            pool = src_shown.clone();
        }
        let (cx, cy) = spot(l, dbox);
        let score = |s: usize| {
            let (sx, sy) = spot(src[s], sbox);
            (sx - cx).hypot(sy - cy) + 0.15 * 3f64.min((shape(src[s]) - shape(l)).abs())
        };
        let mut best = pool[0];
        let mut best_score = score(best);
        for &s in &pool[1..] {
            let sc = score(s);
            if sc < best_score {
                best = s;
                best_score = sc;
            }
        }
        anims.push(src[best]["anim"].clone());
    }
    let layers = target["layers"].as_array_mut().unwrap();
    let done = anims.len();
    for (l, a) in layers.iter_mut().zip(anims) {
        if let Some(o) = l.as_object_mut() {
            o.insert("anim".into(), a);
        }
    }
    done
}

pub fn blank_project() -> Value {
    json!({"name": "My graphics", "compositions": [], "transitions": default_transitions(),
           "default_transition": "fade", "sources": []})
}

/// `blank_layer(kind, **extra)`.
pub fn blank_layer(kind: &str, extra: &[(&str, Value)]) -> Value {
    let mut layer = json!({"id": new_id("l"), "name": py::title(kind), "type": kind, "x": 760, "y": 440, "w": 400, "h": 200,
        "opacity": 1, "rotation": 0, "visible": true, "blend": "normal", "field": "",
        "anim": {"in": anim_none(), "out": anim_none()}});
    let o = layer.as_object_mut().unwrap();
    let more = match kind {
        "text" => json!({"text": "Text", "font": "Inter", "size": 72, "color": "#ffffff", "align": "left",
            "valign": "top", "tracking": 0, "caps": false, "lineHeight": 1.15, "fit": "shrink",
            "weight": 700, "italic": false, "scroll": 0, "h": 90}),
        "rect" => json!({"fill": "#0b6b3a", "radius": 0, "stroke": "#f5c518", "strokeWidth": 0}),
        "image" | "video" | "lottie" => json!({"src": "", "fit": "contain", "loop": true}),
        _ => json!({}),
    };
    for (k, v) in more.as_object().unwrap() {
        o.insert(k.clone(), v.clone());
    }
    for (k, v) in extra {
        o.insert(k.to_string(), v.clone());
    }
    layer
}

fn tlogo_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)\{\{\s*Global!Tournament logo(\s+wide)?\s*\}\}")
}

/// Which tournament logo a graphic shows: "wide", "square", or None.
pub fn tournament_logo_kind(comp: &Value) -> Option<&'static str> {
    let mut kinds = HashSet::new();
    for l in list(g(comp, "layers")) {
        let src = match g(l, "src") {
            Value::Null => String::new(),
            v => py::pystr(v),
        };
        for c in tlogo_re().captures_iter(&src) {
            kinds.insert(if c.get(1).is_some() { "wide" } else { "square" });
        }
    }
    if kinds.is_empty() {
        None
    } else if kinds.len() == 1 && kinds.contains("wide") {
        Some("wide")
    } else {
        Some("square")
    }
}

/// Every tournament logo in the graphic becomes the wide one or the 1:1 one. True if it changed.
pub fn set_tournament_logo(comp: &mut Value, wide: bool) -> bool {
    let tag = if wide { "{{Global!Tournament logo wide}}" } else { "{{Global!Tournament logo}}" };
    let mut changed = false;
    if let Some(layers) = comp.get_mut("layers").and_then(Value::as_array_mut) {
        for l in layers {
            if let Some(src) = l.get("src").and_then(Value::as_str).map(str::to_string) {
                if tlogo_re().is_match(&src) {
                    let new = tlogo_re().replace_all(&src, regex::NoExpand(tag)).into_owned();
                    if new != src {
                        l["src"] = json!(new);
                        changed = true;
                    }
                }
            }
        }
    }
    changed
}

pub fn blank_comp(name: &str) -> Value {
    json!({"id": new_id("c"), "name": name, "layer": 0, "layers": []})
}

type Listener = Arc<dyn Fn() + Send + Sync>;

/// `Workspace`: one workspace's project.json, saved 0.4 s after the last
/// change (dragging a layer changes it many times a second).
pub struct Workspace {
    pub folder: PathBuf,
    pub assets_dir: PathBuf,
    pub path: PathBuf,
    /// The Python `ws.lock` (an RLock): held across a read-change-write of
    /// the project by the engine. The data itself is behind `data`.
    pub lock: ReentrantMutex<()>,
    data: Mutex<Value>,
    rev: AtomicU64,
    snap: Mutex<(u64, Arc<Value>)>,
    listeners: Mutex<Vec<Listener>>,
    save_at: Mutex<Option<Instant>>,
    save_cv: Condvar,
    closed: std::sync::atomic::AtomicBool,
}

impl Workspace {
    /// Opens (or makes) the workspace in folder. starter: copied in when
    /// there's no project.json yet.
    pub fn open(folder: &Path, starter: Option<&Path>) -> Arc<Workspace> {
        let assets_dir = folder.join("assets");
        let path = folder.join("project.json");
        let _ = std::fs::create_dir_all(&assets_dir);
        if let Some(st) = starter {
            if !path.exists() && st.join("project.json").is_file() {
                let _ = crate::util::copy_tree(st, folder);
                crate::log().info("Created the workspace from the example graphics");
            }
        }
        let mut data = blank_project();
        let log = crate::log();
        let check = |d: &Value| d.get("compositions").map(Value::is_array).unwrap_or(true);
        let saved = scc_core::safefile::read_json_with(
            &path,
            Some(json!({})),
            &scc_core::safefile::ReadOpts {
                keep_copy: true,
                check: Some(&check),
                what: Some("The workspace's project.json"),
                log: Some(&log),
                ..Default::default()
            },
        )
        .unwrap_or_else(|| json!({}));
        if let (Some(d), Some(s)) = (data.as_object_mut(), saved.as_object()) {
            for (k, v) in s {
                d.insert(k.clone(), v.clone());
            }
        }
        let ws = Arc::new(Workspace {
            folder: folder.to_path_buf(),
            assets_dir,
            path,
            lock: ReentrantMutex::new(()),
            data: Mutex::new(data),
            rev: AtomicU64::new(0),
            snap: Mutex::new((u64::MAX, Arc::new(Value::Null))),
            listeners: Mutex::new(vec![]),
            save_at: Mutex::new(None),
            save_cv: Condvar::new(),
            closed: std::sync::atomic::AtomicBool::new(false),
        });
        let weak = Arc::downgrade(&ws);
        std::thread::Builder::new().name("gfx-ws-save".into()).spawn(move || saver(weak)).ok();
        ws
    }

    pub fn rev(&self) -> u64 {
        self.rev.load(Ordering::SeqCst)
    }

    pub fn on_change(&self, f: impl Fn() + Send + Sync + 'static) {
        self.listeners.lock().push(Arc::new(f));
    }

    /// Holds the workspace lock (Python `with ws.lock:`).
    pub fn hold(&self) -> ReentrantMutexGuard<'_, ()> {
        self.lock.lock()
    }

    // --- reading -------------------------------------------------------

    /// `get()`: a copy of the whole project.
    pub fn get(&self) -> Value {
        self.data.lock().clone()
    }

    /// The same copy until the project changes: read it, never change it.
    pub fn snapshot(&self) -> Arc<Value> {
        let rev = self.rev();
        let mut s = self.snap.lock();
        if s.0 != rev {
            let d = self.data.lock();
            // (read the rev again under the data lock: a change between is caught next time)
            let rev = self.rev();
            *s = (rev, Arc::new(d.clone()));
        }
        s.1.clone()
    }

    /// Reads the project in place.
    pub fn with<T>(&self, f: impl FnOnce(&Value) -> T) -> T {
        f(&self.data.lock())
    }

    /// Changes the project in place (call [`changed`](Self::changed) after, as the Python does).
    pub fn with_mut<T>(&self, f: impl FnOnce(&mut Value) -> T) -> T {
        f(&mut self.data.lock())
    }

    pub fn name(&self) -> String {
        self.with(|d| py::str_or_blank(g(d, "name")))
    }

    pub fn comp(&self, cid: &str) -> Option<Value> {
        self.with(|d| list(g(d, "compositions")).iter().find(|c| g(c, "id") == cid).cloned())
    }

    pub fn transition(&self, tid: &str) -> Option<Value> {
        self.with(|d| list(g(d, "transitions")).iter().find(|t| g(t, "id") == tid).cloned())
    }

    // --- changing ------------------------------------------------------

    /// After changing the data: the rev moves on, a save is due in 0.4 s, the listeners hear.
    pub fn changed(&self) {
        self.rev.fetch_add(1, Ordering::SeqCst);
        *self.save_at.lock() = Some(Instant::now() + Duration::from_millis(400));
        self.save_cv.notify_all();
        let ls: Vec<Listener> = self.listeners.lock().clone();
        for f in ls {
            f();
        }
    }

    /// Saves now (and not again later).
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        *self.save_at.lock() = None;
        self.save_cv.notify_all();
        let _ = self.save();
    }

    pub fn save(&self) -> std::io::Result<()> {
        let text = {
            let d = self.data.lock();
            pyjson::dumps_indent(&*d, 1)
        };
        scc_core::safefile::write_text(&self.path, &text, true)
    }

    fn comps_mut<T>(&self, f: impl FnOnce(&mut Vec<Value>) -> T) -> T {
        let mut d = self.data.lock();
        if !d["compositions"].is_array() {
            d["compositions"] = json!([]);
        }
        f(d["compositions"].as_array_mut().unwrap())
    }

    pub fn add_comp(&self, comp: Option<Value>, after: Option<&str>) -> Value {
        let mut comp = comp.filter(py::truthy).unwrap_or_else(|| blank_comp("New graphic"));
        if !comp.is_object() {
            comp = blank_comp("New graphic");
        }
        if comp.get("id").is_none() {
            comp["id"] = json!(new_id("c"));
        }
        let _l = self.hold();
        let comp = self.comps_mut(|comps| {
            if comps.iter().any(|c| g(c, "id") == &comp["id"]) {
                comp["id"] = json!(new_id("c"));
            }
            let idx = comps
                .iter()
                .position(|c| after.is_some() && g(c, "id").as_str() == after)
                .map(|i| i + 1)
                .unwrap_or(comps.len());
            comps.insert(idx, comp.clone());
            comp
        });
        self.changed();
        comp
    }

    pub fn put_comp(&self, comp: Value) -> R<Value> {
        let _l = self.hold();
        let id = comp.get("id").cloned();
        let done = self.comps_mut(|comps| {
            for c in comps.iter_mut() {
                if Some(&c["id"]) == id.as_ref() || (id.is_none() && c.get("id").is_none()) {
                    *c = comp.clone();
                    return true;
                }
            }
            false
        });
        if done {
            self.changed();
            Ok(comp)
        } else {
            Err(key("No such graphic"))
        }
    }

    pub fn set_tournament_logo(&self, cid: &str, wide: bool) -> R<Value> {
        let _l = self.hold();
        let (found, changed) = self.comps_mut(|comps| match comps.iter_mut().find(|c| g(c, "id") == cid) {
            Some(c) => {
                let ch = set_tournament_logo(c, wide);
                (Some(c.clone()), ch)
            }
            None => (None, false),
        });
        let comp = found.ok_or_else(|| key("No such graphic"))?;
        if changed {
            self.changed();
        }
        Ok(comp)
    }

    pub fn duplicate_comp(&self, cid: &str) -> R<Value> {
        let mut comp = self.comp(cid).ok_or_else(|| key("No such graphic"))?;
        comp["id"] = json!(new_id("c"));
        let name = py::pystr(&comp["name"]);
        comp["name"] = json!(format!("{} copy", name));
        if let Some(layers) = comp.get_mut("layers").and_then(Value::as_array_mut) {
            for l in layers {
                l["id"] = json!(new_id("l"));
            }
        }
        Ok(self.add_comp(Some(comp), Some(cid)))
    }

    /// The 2 and 3 caster versions of a one-caster graphic (new graphics next to it).
    pub fn caster_versions(&self, cid: &str, counts: &[usize], gap: f64) -> R<Vec<Value>> {
        let comp = self.comp(cid).ok_or_else(|| key("No such graphic"))?;
        let mut names: HashSet<String> =
            self.with(|d| list(g(d, "compositions")).iter().map(|c| py::pystr(&c["name"]).to_lowercase()).collect());
        let mut made: Vec<Value> = vec![];
        let mut after = cid.to_string();
        for &n in counts {
            let mut c = caster_version(&comp, n, gap)?;
            while names.contains(&py::pystr(&c["name"]).to_lowercase()) {
                let nn = format!("{} copy", py::pystr(&c["name"]));
                c["name"] = json!(nn);
            }
            names.insert(py::pystr(&c["name"]).to_lowercase());
            let added = self.add_comp(Some(c), Some(&after));
            after = py::pystr(&added["id"]);
            made.push(added);
        }
        Ok(made)
    }

    pub fn copy_animations(&self, cid: &str, from_id: &str) -> R<Value> {
        let (mut comp, source) = match (self.comp(cid), self.comp(from_id)) {
            (Some(a), Some(b)) => (a, b),
            _ => return Err(key("No such graphic")),
        };
        if copy_animations(&mut comp, &source) == 0 {
            return Err(val(format!("{} has no animated layers to copy", py::pystr(&source["name"]))));
        }
        comp["animFrom"] = source["name"].clone();
        self.put_comp(comp)
    }

    pub fn delete_comp(&self, cid: &str) {
        let _l = self.hold();
        self.comps_mut(|comps| comps.retain(|c| g(c, "id") != cid));
        self.changed();
    }

    pub fn order_comps(&self, ids: &[Value]) {
        let _l = self.hold();
        self.comps_mut(|comps| {
            let mut rest: Vec<Option<Value>> = comps.drain(..).map(Some).collect();
            let mut ordered = vec![];
            for i in ids {
                if let Some(pos) = rest.iter().position(|c| c.as_ref().map(|c| &c["id"] == i).unwrap_or(false)) {
                    ordered.push(rest[pos].take().unwrap());
                }
            }
            ordered.extend(rest.into_iter().flatten());
            *comps = ordered;
        });
        self.changed();
    }

    pub fn set_transitions(&self, transitions: &Value, default: Option<&Value>) -> R<()> {
        let items = transitions.as_array().ok_or_else(|| val("'transitions' must be a list"))?;
        let mut clean = vec![];
        for t in items {
            let ty = g(t, "type");
            if !ty.as_str().map(|s| TRANSITION_TYPES.contains(&s)).unwrap_or(false) {
                let shown = match ty {
                    Value::Null => "None".to_string(),
                    Value::String(s) => crate::error::py_repr(s),
                    other => pyjson::py_str(other),
                };
                return Err(val(format!("Unknown transition type {}", shown)));
            }
            let mut t = t.clone();
            let o = t.as_object_mut().unwrap();
            if !o.contains_key("id") {
                o.insert("id".into(), json!(new_id("t")));
            }
            if !o.contains_key("name") {
                o.insert("name".into(), json!(py::title(ty.as_str().unwrap())));
            }
            clean.push(t);
        }
        if !clean.is_empty() && !clean.iter().any(|t| py::truthy(t.get("enabled").unwrap_or(&Value::Bool(true)))) {
            clean[0]["enabled"] = json!(true);
        }
        let _l = self.hold();
        {
            let mut d = self.data.lock();
            d["transitions"] = Value::Array(clean.clone());
            if let Some(dv) = default {
                if !dv.is_null() {
                    d["default_transition"] = dv.clone();
                }
            }
            let dt = d.get("default_transition").cloned().unwrap_or(Value::Null);
            if !clean.iter().any(|t| t["id"] == dt) && !clean.is_empty() {
                d["default_transition"] = clean[0]["id"].clone();
            }
        }
        self.changed();
        Ok(())
    }

    pub fn set_global(&self, gl: Value, tournaments: Option<Value>) {
        let _l = self.hold();
        {
            let mut d = self.data.lock();
            d["global"] = gl;
            if let Some(t) = tournaments {
                d["tournaments"] = t;
            }
        }
        self.changed();
    }

    pub fn set_field(&self, k: &str, v: Value) {
        let _l = self.hold();
        self.data.lock()[k] = v;
        self.changed();
    }

    pub fn set_picture(&self, name: &str) {
        self.set_field("picture", json!(name));
    }

    pub fn set_sources(&self, sources: Value) {
        self.set_field("sources", sources);
    }

    pub fn rename(&self, name: &Value) {
        let n = py::cut(&py::pystr(name), 80);
        self.set_field("name", json!(n));
    }

    /// How long after a stinger TAKE the new graphics start their intro animations (ms).
    pub fn set_stinger_delay(&self, ms: &Value) -> R<()> {
        let f = if py::truthy(ms) { py::pyfloat(ms) } else { Some(0.0) };
        let ms = match f {
            Some(f) if f.is_finite() => f.trunc() as i64,
            _ => return Err(val("The delay must be a number of milliseconds")),
        };
        self.set_field("stinger_anim_delay", json!(ms.clamp(0, 60000)));
        Ok(())
    }

    // --- assets --------------------------------------------------------

    /// workspace/assets/... on disk for "assets/...", or None.
    pub fn asset_path(&self, rel: &str) -> Option<PathBuf> {
        asset_path_in(&self.folder, rel)
    }

    /// A free "assets/<sub>/<name>" (adds -2, -3 ... if taken) and its path on disk.
    pub fn unique_asset(&self, name: &str, sub: &str) -> (String, PathBuf) {
        unique_asset_in(&self.assets_dir, name, sub)
    }

    /// Files were added or changed: tell the pages.
    pub fn touch_assets(&self) {
        let _l = self.hold();
        self.changed();
    }

    pub fn delete_asset(&self, rel: &str) -> R<()> {
        let path = self.asset_path(rel).filter(|p| p.exists()).ok_or_else(|| key("No such file"))?;
        if path.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
        self.touch_assets();
        Ok(())
    }

    /// Every "assets/..." the project refers to.
    pub fn used_assets(&self) -> HashSet<String> {
        fn walk(v: &Value, out: &mut HashSet<String>) {
            match v {
                Value::Object(m) => m.values().for_each(|x| walk(x, out)),
                Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                Value::String(s) if s.starts_with("assets/") => {
                    out.insert(s.clone());
                }
                _ => {}
            }
        }
        let mut out = HashSet::new();
        self.with(|d| walk(d, &mut out));
        out
    }
}

/// The saver thread: waits for a due save, then saves (until the workspace closes or goes).
fn saver(weak: Weak<Workspace>) {
    loop {
        let Some(ws) = weak.upgrade() else { return };
        if ws.closed.load(Ordering::SeqCst) {
            return;
        }
        let mut due = ws.save_at.lock();
        match *due {
            None => {
                ws.save_cv.wait_for(&mut due, Duration::from_secs(2));
            }
            Some(at) => {
                let now = Instant::now();
                if now >= at {
                    *due = None;
                    drop(due);
                    if !ws.closed.load(Ordering::SeqCst) {
                        if let Err(e) = ws.save() {
                            crate::log().log_once("ws-save", format!("Couldn't save the workspace: {}", e), "error", 60.0);
                        }
                    }
                } else {
                    ws.save_cv.wait_for(&mut due, at - now);
                }
            }
        }
    }
}

/// `os.path.normpath(os.path.join(folder, rel))` inside folder/assets.
pub fn asset_path_in(folder: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    if !rel.starts_with("assets/") {
        return None;
    }
    let p = scc_core::paths::safe_join_any(folder, &rel)?;
    // (must be under assets/, not assets itself)
    let assets = folder.join("assets");
    if p.starts_with(&assets) && p != assets {
        Some(p)
    } else {
        None
    }
}

/// `Workspace.unique_asset` for an assets folder.
pub fn unique_asset_in(assets_dir: &Path, name: &str, sub: &str) -> (String, PathBuf) {
    let file = py::basename(&name.replace('\\', "/")).to_string();
    let (base, ext) = py::splitext(&file);
    let base: String = base.chars().map(|ch| if ch.is_alphanumeric() || " -_.()".contains(ch) { ch } else { '_' }).collect();
    let base = base.trim();
    let base = if base.is_empty() { "file".to_string() } else { base.to_string() };
    let ext = ext.to_lowercase();
    let folder = if sub.is_empty() { assets_dir.to_path_buf() } else { assets_dir.join(sub) };
    let _ = std::fs::create_dir_all(&folder);
    let mut n = 1;
    let mut candidate = format!("{}{}", base, ext);
    while folder.join(&candidate).exists() {
        n += 1;
        candidate = format!("{}-{}{}", base, n, ext);
    }
    let sub_s = sub.replace(std::path::MAIN_SEPARATOR, "/");
    let rel: Vec<&str> = ["assets", sub_s.as_str(), candidate.as_str()].into_iter().filter(|p| !p.is_empty()).collect();
    (rel.join("/"), folder.join(&candidate))
}

#[allow(dead_code)]
fn _unused(_: Map<String, Value>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caster_names_and_fields() {
        assert_eq!(caster_name("Name Plate Solo", 2), "Name Plate Duo");
        assert_eq!(caster_name("NAME PLATE SOLO", 3), "NAME PLATE TRIO");
        assert_eq!(caster_name("Caster 1x", 2), "Caster 2x");
        assert_eq!(caster_name("Plate", 2), "Plate (2 casters)");
        assert_eq!(caster_field("Caster 1 handle", 2), "Caster 2 handle");
        assert_eq!(caster_field("Name", 3), "Name 3");
        assert_eq!(caster_tokens(&json!("{{Global!Caster 1}} x caster 1"), 2), json!("{{Global!Caster 2}} x caster 1"));
    }

    #[test]
    fn caster_versions_side_by_side() {
        let comp = json!({"id": "c1", "name": "Name Plate Solo", "layers": [
            {"id": "a", "name": "Box", "type": "rect", "x": 100, "y": 900, "w": 400, "h": 100},
            {"id": "b", "name": "Caster 1 name", "type": "text", "x": 120, "y": 910, "w": 300, "h": 50, "field": "Caster 1", "text": "{{Global!Caster 1}}"}]});
        let c = caster_version(&comp, 2, CASTER_GAP).unwrap();
        let l = c["layers"].as_array().unwrap();
        assert_eq!(l.len(), 4);
        assert_eq!(c["name"], "Name Plate Duo");
        assert_eq!(l[0]["x"], json!(100));
        assert_eq!(l[2]["x"], json!(520));
        assert_eq!(l[3]["field"], "Caster 2");
        assert_eq!(l[3]["text"], "{{Global!Caster 2}}");
        assert_eq!(l[3]["name"], "Caster 2 name");
        assert_eq!(l[2]["groupName"], "Caster 2");
    }

    #[test]
    fn groups_tidied() {
        let mut layers = vec![json!({"id": 1, "group": "g"}), json!({"id": 2}), json!({"id": 3, "group": "g"}), json!({"id": 4, "group": "h"})];
        tidy_groups(&mut layers, false);
        let ids: Vec<i64> = layers.iter().map(|l| l["id"].as_i64().unwrap()).collect();
        assert_eq!(ids, vec![2, 1, 3, 4]);
        assert!(layers[3].get("group").is_none());
        let mut layers = vec![json!({"id": 1, "group": "g"}), json!({"id": 2}), json!({"id": 3, "group": "g"})];
        tidy_groups(&mut layers, true);
        assert!(layers.iter().all(|l| l.get("group").is_none()));
    }

    #[test]
    fn tournament_logos() {
        let mut c = json!({"layers": [{"src": "{{Global!Tournament logo}}"}, {"src": "x"}]});
        assert_eq!(tournament_logo_kind(&c), Some("square"));
        assert!(set_tournament_logo(&mut c, true));
        assert_eq!(c["layers"][0]["src"], "{{Global!Tournament logo wide}}");
        assert_eq!(tournament_logo_kind(&c), Some("wide"));
        assert!(!set_tournament_logo(&mut c, true));
    }

    #[test]
    fn unique_assets() {
        let d = tempfile::tempdir().unwrap();
        let (rel, p) = unique_asset_in(d.path(), "My Logo!.PNG", "logos");
        assert_eq!(rel, "assets/logos/My Logo_.png");
        std::fs::write(&p, b"x").unwrap();
        let (rel, _) = unique_asset_in(d.path(), "My Logo!.PNG", "logos");
        assert_eq!(rel, "assets/logos/My Logo_-2.png");
        assert_eq!(asset_path_in(Path::new("/w"), "assets/a.png"), Some(PathBuf::from("/w/assets/a.png")));
        assert_eq!(asset_path_in(Path::new("/w"), "assets/../x"), None);
        assert_eq!(asset_path_in(Path::new("/w"), "x/a.png"), None);
    }

    #[test]
    fn workspace_saves_everything() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("project.json"), r#"{"name": "X", "compositions": [], "mystery": {"a": [1, 2.5]}}"#).unwrap();
        let ws = Workspace::open(d.path(), None);
        ws.add_comp(Some(blank_comp("A")), None);
        ws.close();
        let back: Value = serde_json::from_str(&std::fs::read_to_string(d.path().join("project.json")).unwrap()).unwrap();
        assert_eq!(back["mystery"], json!({"a": [1, 2.5]}));
        assert_eq!(back["compositions"][0]["name"], "A");
        assert_eq!(back["default_transition"], "fade");
    }
}
