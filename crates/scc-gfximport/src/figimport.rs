//! Port of apps/gfxengine/gfxengine/figimport.py: Figma files (.fig, from
//! Figma's File > Save local copy) as graphics.
//!
//! Each frame on a page becomes a graphic (a 16:9 frame fills the screen; a
//! smaller one keeps its size, in the middle). In it:
//!
//! ```text
//!     text            text layers (font, size, colour, spacing, alignment, line
//!                     breaks where Figma wrapped), sat on Figma's baseline,
//!                     and fields that can be changed from Control
//!     rectangles      plain one-colour boxes stay boxes (colour editable);
//!                     anything else is drawn exactly as an SVG
//!     pictures        saved cut to their box (crop, fit, rounded corners)
//!     vector shapes   SVG pictures; a group made only of shapes is one picture
//!     masks, frames that clip
//!                     the layers under them are cut to the mask's shape
//!                     (layer.mask, an SVG of the shape)
//! ```
//!
//! The frame's own background is kept as a hidden layer, so the graphic is
//! see-through. What can't be drawn (background blur, inner shadows, a
//! group's own shadow) is left out, and the import says so.
//!
//! The geometry helpers (`matrix`, `mul`, `place`, `path` ...) are public:
//! HUD Builder's figimport uses the same file reading.

use crate::common::{self, field_name, fv, round_i, round_n, unique_file};
use crate::figkiwi::{self, KVal};
use crate::project::{anim_pair, blank_comp, new_id, tidy_groups, Workspace};
use crate::{ImportError, Result};
use base64::Engine;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

pub const CONTAINERS: [&str; 7] = ["FRAME", "GROUP", "SECTION", "SYMBOL", "INSTANCE", "COMPONENT", "COMPONENT_SET"];
pub const VECTORS: [&str; 6] = ["VECTOR", "STAR", "LINE", "REGULAR_POLYGON", "BOOLEAN_OPERATION", "POLYGON"];
pub const SHAPES: [&str; 3] = ["RECTANGLE", "ROUNDED_RECTANGLE", "ELLIPSE"];
pub const FRAMES: [&str; 4] = ["FRAME", "SYMBOL", "COMPONENT", "INSTANCE"];
pub const WEIGHTS: [(&str, i64); 13] = [
    ("thin", 100),
    ("hairline", 100),
    ("extralight", 200),
    ("ultralight", 200),
    ("light", 300),
    ("medium", 500),
    ("semibold", 600),
    ("demibold", 600),
    ("extrabold", 800),
    ("ultrabold", 800),
    ("bold", 700),
    ("black", 900),
    ("heavy", 900),
];
const SCREEN_W: f64 = 1920.0;
const SCREEN_H: f64 = 1080.0;

/// `BLENDS`: Figma blend mode -> CSS.
pub fn blend(mode: Option<&str>) -> Option<&'static str> {
    Some(match mode? {
        "MULTIPLY" => "multiply",
        "SCREEN" => "screen",
        "OVERLAY" => "overlay",
        "DARKEN" => "darken",
        "LIGHTEN" => "lighten",
        "COLOR_DODGE" => "color-dodge",
        "COLOR_BURN" => "color-burn",
        "HARD_LIGHT" => "hard-light",
        "SOFT_LIGHT" => "soft-light",
        "DIFFERENCE" => "difference",
        "EXCLUSION" => "exclusion",
        "HUE" => "hue",
        "SATURATION" => "saturation",
        "COLOR" => "color",
        "LUMINOSITY" => "luminosity",
        "LINEAR_DODGE" => "plus-lighter",
        _ => return None,
    })
}

fn generic() -> &'static regex::Regex {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        regex::Regex::new(
            r"(?i)^(rectangle|ellipse|line|vector|group|frame|image|polygon|star|union|subtract|intersect|exclude|slide|mask|layer|shape|path|component|instance|section|arrow|bg|background|copy)\b|^\d+\n?$",
        )
        .unwrap()
    })
}

// --- kiwi values, as the Python reads them (dict.get with defaults) ---
/// `d.get(k)`, None for a missing key or a non-dict.
pub fn get<'k>(n: &'k KVal, k: &str) -> Option<&'k KVal> {
    n.get(k)
}

/// `d.get(k, default)` of a number.
pub fn f(n: &KVal, k: &str, d: f64) -> f64 {
    match n.get(k) {
        Some(v) => v.num().unwrap_or(d),
        None => d,
    }
}

/// `d.get(k) or 0` of a number.
pub fn f0(n: &KVal, k: &str) -> f64 {
    n.get(k).and_then(|v| v.num()).unwrap_or(0.0)
}

/// `d.get(k)` as a string ("" when missing).
pub fn s<'k>(n: &'k KVal, k: &str) -> &'k str {
    n.get(k).and_then(|v| v.as_str()).unwrap_or("")
}

/// `d.get(k, default)` truthiness.
pub fn b(n: &KVal, k: &str, d: bool) -> bool {
    match n.get(k) {
        Some(v) => v.truthy(),
        None => d,
    }
}

static EMPTY: KVal = KVal::Map(Vec::new());

/// `d.get(k) or {}`.
pub fn m<'k>(n: &'k KVal, k: &str) -> &'k KVal {
    match n.get(k) {
        Some(v) if v.truthy() => v,
        _ => &EMPTY,
    }
}

/// `d.get(k) or []`.
pub fn l<'k>(n: &'k KVal, k: &str) -> &'k [KVal] {
    n.get(k).map(|v| v.as_list()).unwrap_or(&[])
}

/// A kiwi number as JSON (int stays int).
pub fn kjson(v: &KVal) -> Value {
    match v {
        KVal::Int(i) => (*i).into(),
        KVal::Bool(b) => (*b as i64).into(),
        KVal::Float(x) => fv(*x),
        KVal::Str(s) => s.clone().into(),
        _ => Value::Null,
    }
}

fn with_key(n: &KVal, k: &str, v: Option<KVal>) -> KVal {
    let mut c = n.clone();
    if let KVal::Map(items) = &mut c {
        match v {
            Some(v) => match items.iter_mut().find(|(kk, _)| kk == k) {
                Some(slot) => slot.1 = v,
                None => items.push((k.to_string(), v)),
            },
            None => items.retain(|(kk, _)| kk != k),
        }
    }
    c
}

// --- reading the file ---
/// `(sessionID, localID)` of a GUID.
pub type Gid = (Option<i64>, Option<i64>);

/// `_gid(guid)`.
pub fn gid(guid: Option<&KVal>) -> Gid {
    let g = guid.unwrap_or(&EMPTY);
    let n = |k: &str| match g.get(k) {
        Some(KVal::Int(i)) => Some(*i),
        _ => None,
    };
    (n("sessionID"), n("localID"))
}

/// `read(blob)`: (message, {image hash hex: bytes}).
pub fn read(blob: &[u8]) -> std::result::Result<(KVal, HashMap<String, Vec<u8>>), ImportError> {
    let mut images = HashMap::new();
    let canvas: Vec<u8>;
    if blob.starts_with(b"PK") {
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(blob)).map_err(|_| ImportError::Value("That Figma file is damaged".into()))?;
        let names: Vec<String> = (0..z.len()).filter_map(|i| z.name_for_index(i).map(|s| s.to_string())).collect();
        let Some(cname) = names.iter().find(|n| n.to_lowercase().ends_with(".fig")).cloned() else {
            return Err(ImportError::Value("That zip has no Figma design in it (canvas.fig)".into()));
        };
        let mut read_one = |n: &str| -> std::result::Result<Vec<u8>, ImportError> {
            let mut out = vec![];
            z.by_name(n).map_err(|e| ImportError::Other(e.to_string()))?.read_to_end(&mut out).map_err(|e| ImportError::Other(e.to_string()))?;
            Ok(out)
        };
        for n in &names {
            if let Some(rest) = n.strip_prefix("images/") {
                if !n.ends_with('/') {
                    images.insert(rest.to_lowercase(), read_one(n)?);
                }
            }
        }
        canvas = read_one(&cname)?;
    } else {
        canvas = blob.to_vec();
    }
    let msg = figkiwi::read_fig(&canvas).map_err(|e| ImportError::Value(e.0))?;
    Ok((msg, images))
}

/// `_tree(nodes)`: {parent id: [children, in drawing order (bottom first)]}.
pub fn tree(nodes: &[KVal]) -> HashMap<Gid, Vec<&KVal>> {
    let mut kids: HashMap<Gid, Vec<&KVal>> = HashMap::new();
    for n in nodes {
        if let Some(p) = n.get("parentIndex").filter(|p| p.truthy()) {
            kids.entry(gid(p.get("guid"))).or_default().push(n);
        }
    }
    for lst in kids.values_mut() {
        lst.sort_by(|a, b| pos(a).cmp(pos(b)));
    }
    kids
}

fn pos(n: &KVal) -> &str {
    n.get("parentIndex").and_then(|p| p.get("position")).and_then(|v| v.as_str()).unwrap_or("")
}

// --- geometry ---
/// An affine matrix (x' = m0 x + m1 y + m2, y' = m3 x + m4 y + m5).
pub type Mat = [f64; 6];
pub const IDENTITY: Mat = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

/// `_matrix(t)`.
pub fn matrix(t: Option<&KVal>) -> Mat {
    let t = t.unwrap_or(&EMPTY);
    [f(t, "m00", 1.0), f(t, "m01", 0.0), f(t, "m02", 0.0), f(t, "m10", 0.0), f(t, "m11", 1.0), f(t, "m12", 0.0)]
}

/// `_mul(a, b)`.
pub fn mul(a: &Mat, b: &Mat) -> Mat {
    [
        a[0] * b[0] + a[1] * b[3],
        a[0] * b[1] + a[1] * b[4],
        a[0] * b[2] + a[1] * b[5] + a[2],
        a[3] * b[0] + a[4] * b[3],
        a[3] * b[1] + a[4] * b[4],
        a[3] * b[2] + a[4] * b[5] + a[5],
    ]
}

/// `_inv(m)`.
pub fn inv(m: &Mat) -> Option<Mat> {
    let det = m[0] * m[4] - m[1] * m[3];
    if det.abs() < 1e-12 {
        return None;
    }
    Some([m[4] / det, -m[1] / det, (m[1] * m[5] - m[4] * m[2]) / det, -m[3] / det, m[0] / det, (m[3] * m[2] - m[0] * m[5]) / det])
}

/// `_apply(m, x, y)`.
pub fn apply(m: &Mat, x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[1] * y + m[2], m[3] * x + m[4] * y + m[5])
}

/// `_n(v)`: 3 decimals, trailing zeros cut.
pub fn n(v: f64) -> String {
    if v.is_nan() {
        return "0".into();
    }
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// `_svgm(m)`.
pub fn svgm(m: &Mat) -> String {
    format!("matrix({} {} {} {} {} {})", n(m[0]), n(m[3]), n(m[1]), n(m[4]), n(m[2]), n(m[5]))
}

fn or1(v: f64) -> f64 {
    if v == 0.0 {
        1.0
    } else {
        v
    }
}

/// `_scales(m)`.
pub fn scales(m: &Mat) -> (f64, f64) {
    (or1(m[0].hypot(m[3])), or1(m[1].hypot(m[4])))
}

/// Python `round(angle, 2) if abs(angle) > 0.01 else 0`.
fn rotation(angle: f64) -> Value {
    if angle.abs() > 0.01 {
        fv(round_n(angle, 2))
    } else {
        0.into()
    }
}

/// `_place(m, w, h)`: the layer's box (x, y, w, h, rotation) and whether it's mirrored.
pub fn place(m: &Mat, w: f64, h: f64) -> (Map<String, Value>, bool) {
    let (sx, sy) = scales(m);
    let flip = m[0] * m[4] - m[1] * m[3] < 0.0;
    let sg = if flip { -1.0 } else { 1.0 };
    let angle = (sg * m[3]).atan2(sg * m[0]).to_degrees();
    let (cx, cy) = apply(m, w / 2.0, h / 2.0);
    let (w, h) = (w * sx, h * sy);
    let mut p = Map::new();
    p.insert("x".into(), fv(round_n(cx - w / 2.0, 2)));
    p.insert("y".into(), fv(round_n(cy - h / 2.0, 2)));
    p.insert("w".into(), fv(round_n(w, 2)));
    p.insert("h".into(), fv(round_n(h, 2)));
    p.insert("rotation".into(), rotation(angle));
    (p, flip)
}

/// Reads Figma's path commands (0 close, 1 move, 2 line, 3 quad, 4 cubic;
/// float32 points): [(letter, points)].
pub fn path_cmds(blob: &[u8]) -> Vec<(char, Vec<f64>)> {
    let mut out = vec![];
    let (mut o, len) = (0usize, blob.len());
    while o < len {
        let cmd = blob[o];
        o += 1;
        if cmd == 0 {
            out.push(('Z', vec![]));
            continue;
        }
        let count = match cmd {
            1 | 2 => 1,
            3 => 2,
            4 => 3,
            _ => break,
        };
        if o + 8 * count > len {
            break;
        }
        let pts: Vec<f64> = (0..2 * count).map(|i| f32::from_le_bytes(blob[o + 4 * i..o + 4 * i + 4].try_into().unwrap()) as f64).collect();
        o += 8 * count;
        out.push((['?', 'M', 'L', 'Q', 'C'][cmd as usize], pts));
    }
    out
}

/// `_path(blob)`: SVG path data.
pub fn path(blob: &[u8]) -> String {
    path_cmds(blob)
        .into_iter()
        .map(|(c, pts)| {
            if c == 'Z' {
                "Z".to_string()
            } else {
                format!("{c}{}", pts.iter().map(|v| n(*v)).collect::<Vec<_>>().join(" "))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `_radii(node)`: [top left, top right, bottom right, bottom left].
pub fn radii(node: &KVal) -> [f64; 4] {
    if b(node, "rectangleCornerRadiiIndependent", false) {
        let g = |k: &str| f0(node, &format!("rectangle{k}CornerRadius"));
        return [g("TopLeft"), g("TopRight"), g("BottomRight"), g("BottomLeft")];
    }
    let r = f0(node, "cornerRadius");
    [r; 4]
}

/// `_rect_path(w, h, r, ellipse)`.
pub fn rect_path(w: f64, h: f64, r: [f64; 4], ellipse: bool) -> String {
    if ellipse {
        let (a, bb, k) = (w / 2.0, h / 2.0, 0.5523);
        let (cx, cy) = (a, bb);
        return format!(
            "M{} {}C{} {} {} {} {} {}C{} {} {} {} {} {}C{} {} {} {} {} {}C{} {} {} {} {} {}Z",
            n(cx + a),
            n(cy),
            n(cx + a),
            n(cy + bb * k),
            n(cx + a * k),
            n(cy + bb),
            n(cx),
            n(cy + bb),
            n(cx - a * k),
            n(cy + bb),
            n(cx - a),
            n(cy + bb * k),
            n(cx - a),
            n(cy),
            n(cx - a),
            n(cy - bb * k),
            n(cx - a * k),
            n(cy - bb),
            n(cx),
            n(cy - bb),
            n(cx + a * k),
            n(cy - bb),
            n(cx + a),
            n(cy - bb * k),
            n(cx + a),
            n(cy)
        );
    }
    let lim = w.min(h) / 2.0;
    let c = |v: f64| 0f64.max(lim.min(v));
    let (tl, tr, br, bl) = (c(r[0]), c(r[1]), c(r[2]), c(r[3]));
    let mut s = format!("M{} 0H{}", n(tl), n(w - tr));
    if tr != 0.0 {
        s += &format!("A{} {} 0 0 1 {} {}", n(tr), n(tr), n(w), n(tr));
    }
    s += &format!("V{}", n(h - br));
    if br != 0.0 {
        s += &format!("A{} {} 0 0 1 {} {}", n(br), n(br), n(w - br), n(h));
    }
    s += &format!("H{}", n(bl));
    if bl != 0.0 {
        s += &format!("A{} {} 0 0 1 0 {}", n(bl), n(bl), n(h - bl));
    }
    s += &format!("V{}", n(tl));
    if tl != 0.0 {
        s += &format!("A{} {} 0 0 1 {} 0", n(tl), n(tl), n(tl));
    }
    s + "Z"
}

// --- paint ---
fn byte(v: f64) -> i64 {
    (v * 255.0).round_ties_even().clamp(0.0, 255.0) as i64
}

/// `_hex(color, opacity)`.
pub fn hex(color: Option<&KVal>, opacity: f64) -> String {
    let c = match color {
        Some(c) if c.truthy() => c,
        _ => &EMPTY,
    };
    let a = (f(c, "a", 1.0) * opacity).clamp(0.0, 1.0);
    let rgb = format!("{:02x}{:02x}{:02x}", byte(f(c, "r", 0.0)), byte(f(c, "g", 0.0)), byte(f(c, "b", 0.0)));
    if a >= 0.999 {
        format!("#{rgb}")
    } else {
        format!("#{rgb}{:02x}", (a * 255.0).round_ties_even() as i64)
    }
}

/// `_rgb(color)`.
pub fn rgb(color: Option<&KVal>) -> String {
    let c = match color {
        Some(c) if c.truthy() => c,
        _ => &EMPTY,
    };
    format!("#{:02x}{:02x}{:02x}", byte(f(c, "r", 0.0)), byte(f(c, "g", 0.0)), byte(f(c, "b", 0.0)))
}

/// `_visible(paints)`.
pub fn visible(paints: Option<&KVal>) -> Vec<&KVal> {
    paints.map(|p| p.as_list()).unwrap_or(&[]).iter().filter(|p| b(p, "visible", true) && f(p, "opacity", 1.0) > 0.0).collect()
}

/// `_effects(node)`.
pub fn effects(node: &KVal) -> Vec<&KVal> {
    l(node, "effects").iter().filter(|e| b(e, "visible", true)).collect()
}

fn sorted_stops(p: &KVal) -> Vec<&KVal> {
    let mut stops: Vec<&KVal> = l(p, "stops").iter().collect();
    stops.sort_by(|a, b| f(a, "position", 0.0).partial_cmp(&f(b, "position", 0.0)).unwrap_or(std::cmp::Ordering::Equal));
    stops
}

fn num_re() -> &'static regex::Regex {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"-?[0-9]+(?:\.[0-9]+)?(?:e-?[0-9]+)?").unwrap())
}

fn arc_re() -> &'static regex::Regex {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"A[^A-Za-z]*").unwrap())
}

/// `_path_pts(d, m, out)`: rough bounds of path data under m.
pub fn path_pts(d: &str, m: &Mat, out: &mut Vec<(f64, f64)>) {
    let plain = arc_re().replace_all(d, " ");
    let nums: Vec<f64> = num_re().find_iter(&plain).filter_map(|x| x.as_str().parse().ok()).collect();
    let mut i = 0;
    while i + 1 < nums.len() {
        out.push(apply(m, nums[i], nums[i + 1]));
        i += 2;
    }
    for arc in arc_re().find_iter(d) {
        let v: Vec<f64> = num_re().find_iter(&arc.as_str()[1..]).filter_map(|x| x.as_str().parse().ok()).collect();
        if v.len() >= 7 {
            out.push(apply(m, v[5], v[6]));
        }
    }
}

// --- the importer ---
struct Clip<'a> {
    geo: Vec<(String, &'static str)>,
    m: Mat,
    bx: (f64, f64, f64, f64),
    plain: bool,
    node: Option<&'a KVal>,
    parent_m: Mat,
}

/// One SVG picture being drawn (`_Svg`).
struct Svg {
    defs: Vec<String>,
    body: Vec<String>,
    pts: Vec<(f64, f64)>,
    pad: f64,
    n: usize,
    prefix: String,
}

impl Svg {
    fn new(prefix: &str) -> Svg {
        Svg { defs: vec![], body: vec![], pts: vec![], pad: 0.0, n: 0, prefix: prefix.into() }
    }

    fn id(&mut self, kind: &str) -> String {
        self.n += 1;
        format!("{}{kind}{}", self.prefix, self.n)
    }

    fn bounds(&self) -> Option<(f64, f64, f64, f64)> {
        if self.pts.is_empty() {
            return None;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for &(x, y) in &self.pts {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let p = self.pad;
        Some((x0 - p, y0 - p, x1 + p, y1 + p))
    }

    fn text(&self, b: (f64, f64, f64, f64)) -> String {
        let (x0, y0, x1, y1) = b;
        let (w, h) = ((x1 - x0).max(1.0), (y1 - y0).max(1.0));
        let mut s = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}" viewBox="{} {} {} {}">"#, n(w), n(h), n(x0), n(y0), n(w), n(h));
        if !self.defs.is_empty() {
            s += "<defs>";
            s += &self.defs.concat();
            s += "</defs>";
        }
        s += &self.body.concat();
        s + "</svg>"
    }
}

struct Job<'a> {
    ws: &'a dyn Workspace,
    name: String,
    images: &'a HashMap<String, Vec<u8>>,
    blobs: Vec<&'a [u8]>,
    nodes: &'a [KVal],
    by_id: HashMap<Gid, &'a KVal>,
    kids: HashMap<Gid, Vec<&'a KVal>>,
    missing_images: usize,
    left_out: BTreeMap<String, usize>,
    fonts: BTreeSet<String>,
    rel: String,
    folder: PathBuf,
    used: HashSet<String>,
    top: *const KVal,
}

fn ty(node: &KVal) -> &str {
    s(node, "type")
}

fn layer_num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
        None => String::new(),
    }
}

/// Python `str.strip()[:n]`.
fn strip_take(s: &str, k: usize) -> String {
    common::take_chars(common::strip(s), k)
}

/// The text's numbers that Python keeps as ints in some cases (tracking).
enum PyNum {
    I(i64),
    F(f64),
}

impl<'a> Job<'a> {
    fn children(&self, node: &KVal) -> Vec<&'a KVal> {
        let mut kids = self.kids.get(&gid(node.get("guid"))).cloned().unwrap_or_default();
        if kids.is_empty() && ty(node) == "INSTANCE" {
            let sym_id = gid(m(node, "symbolData").get("symbolID"));
            if let Some(sym) = self.by_id.get(&sym_id) {
                kids = self.kids.get(&gid(sym.get("guid"))).cloned().unwrap_or_default();
            }
        }
        kids
    }

    fn image_bytes(&mut self, paint: &KVal) -> Option<&'a [u8]> {
        let data = match m(paint, "image").get("hash") {
            Some(KVal::Bytes(h)) => {
                let hexs: String = h.iter().map(|b| format!("{b:02x}")).collect();
                self.images.get(&hexs).map(|v| v.as_slice()).filter(|d| !d.is_empty())
            }
            _ => None,
        };
        if data.is_none() {
            self.missing_images += 1;
        }
        data
    }

    fn geometry(&self, node: &KVal, w: f64, h: f64) -> Vec<(String, &'static str)> {
        let mut out = vec![];
        for g in l(node, "fillGeometry") {
            if let Some(KVal::Int(i)) = g.get("commandsBlob") {
                if *i >= 0 && (*i as usize) < self.blobs.len() {
                    let d = path(self.blobs[*i as usize]);
                    if !d.is_empty() {
                        let rule = if matches!(s(g, "windingRule"), "ODD" | "EVENODD") { "evenodd" } else { "nonzero" };
                        out.push((d, rule));
                    }
                }
            }
        }
        let t = ty(node);
        if out.is_empty() && w > 0.0 && h > 0.0 && (SHAPES.contains(&t) || CONTAINERS.contains(&t)) {
            out.push((rect_path(w, h, radii(node), t == "ELLIPSE"), "nonzero"));
        }
        out
    }

    fn stroke_geometry(&self, node: &KVal) -> Vec<(String, &'static str)> {
        let mut out = vec![];
        for g in l(node, "strokeGeometry") {
            if let Some(KVal::Int(i)) = g.get("commandsBlob") {
                if *i >= 0 && (*i as usize) < self.blobs.len() {
                    let d = path(self.blobs[*i as usize]);
                    if !d.is_empty() {
                        out.push((d, "nonzero"));
                    }
                }
            }
        }
        out
    }

    fn note(&mut self, what: &str) {
        *self.left_out.entry(what.to_string()).or_insert(0) += 1;
    }

    fn shapes_only(&self, node: &KVal, depth: usize) -> bool {
        for c in self.children(node) {
            let t = ty(c);
            if b(c, "mask", false) || !b(c, "visible", true) || t == "TEXT" {
                return false;
            }
            if visible(c.get("fillPaints")).iter().any(|p| s(p, "type") == "IMAGE") {
                return false;
            }
            if CONTAINERS.contains(&t) {
                if depth > 12 || !self.shapes_only(c, depth + 1) {
                    return false;
                }
            } else if !VECTORS.contains(&t) && !SHAPES.contains(&t) {
                return false;
            }
        }
        true
    }

    fn count_shapes(&self, node: &KVal) -> usize {
        let mut k = 0;
        for c in self.children(node) {
            k += 1 + if CONTAINERS.contains(&ty(c)) { self.count_shapes(c) } else { 0 };
        }
        k
    }

    // --- _Svg's drawing (it needs the file's parts) ---
    fn paint(&mut self, svg: &mut Svg, p: &KVal, w: f64, h: f64) -> Option<(String, f64)> {
        let kind = s(p, "type");
        let op = f(p, "opacity", 1.0);
        if kind == "SOLID" {
            let c = m(p, "color");
            return Some((rgb(Some(c)), f(c, "a", 1.0) * op));
        }
        if kind.starts_with("GRADIENT") {
            let stops = sorted_stops(p);
            if stops.is_empty() {
                return None;
            }
            let gid = svg.id("g");
            let iv = inv(&matrix(p.get("transform"))).unwrap_or(IDENTITY);
            let gt = svgm(&mul(&[w, 0.0, 0.0, 0.0, h, 0.0], &iv));
            let st: String = stops
                .iter()
                .map(|s| {
                    format!(
                        r#"<stop offset="{}" stop-color="{}" stop-opacity="{}"/>"#,
                        n(f(s, "position", 0.0)),
                        rgb(s.get("color")),
                        n(f(m(s, "color"), "a", 1.0))
                    )
                })
                .collect();
            if kind == "GRADIENT_LINEAR" {
                svg.defs.push(format!(r#"<linearGradient id="{gid}" gradientUnits="userSpaceOnUse" x1="0" y1="0.5" x2="1" y2="0.5" gradientTransform="{gt}">{st}</linearGradient>"#));
            } else {
                svg.defs.push(format!(r#"<radialGradient id="{gid}" gradientUnits="userSpaceOnUse" cx="0.5" cy="0.5" r="0.5" gradientTransform="{gt}">{st}</radialGradient>"#));
            }
            return Some((format!("url(#{gid})"), op));
        }
        if kind == "IMAGE" {
            let data = self.image_bytes(p)?;
            let pid = svg.id("p");
            let mime = if data.starts_with(b"\xff\xd8\xff") { "image/jpeg" } else { "image/png" };
            let uri = format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data));
            let fit = match s(p, "imageScaleMode") {
                "FIT" => "xMidYMid meet",
                "STRETCH" => "none",
                _ => "xMidYMid slice",
            };
            svg.defs.push(format!(
                r#"<pattern id="{pid}" patternUnits="userSpaceOnUse" width="{}" height="{}"><image href="{uri}" width="{}" height="{}" preserveAspectRatio="{fit}"/></pattern>"#,
                n(w),
                n(h),
                n(w),
                n(h)
            ));
            return Some((format!("url(#{pid})"), op));
        }
        None
    }

    fn filter(&mut self, svg: &mut Svg, effects: &[&KVal], mm: &Mat) -> Option<String> {
        let mut parts: Vec<String> = vec![];
        let mut merge: Vec<String> = vec![];
        let k = scales(mm).0;
        let mut blur = 0.0;
        for e in effects {
            let t = s(e, "type");
            if t == "DROP_SHADOW" {
                let r = f0(e, "radius") * k;
                let off = m(e, "offset");
                let (dx, dy) = (f0(off, "x") * k, f0(off, "y") * k);
                let c = m(e, "color");
                let i = merge.len();
                parts.push(format!(
                    r#"<feGaussianBlur in="SourceAlpha" stdDeviation="{}"/><feOffset dx="{}" dy="{}" result="o{i}"/><feFlood flood-color="{}" flood-opacity="{}"/><feComposite in2="o{i}" operator="in" result="s{i}"/>"#,
                    n(r / 2.0),
                    n(dx),
                    n(dy),
                    rgb(Some(c)),
                    n(f(c, "a", 1.0))
                ));
                merge.push(format!("s{i}"));
                svg.pad = svg.pad.max(r * 1.5 + dx.abs() + dy.abs() + (f0(e, "spread") * k).abs());
            } else if t == "FOREGROUND_BLUR" || t == "LAYER_BLUR" {
                blur = f0(e, "radius") * k;
                svg.pad = svg.pad.max(blur * 1.5);
            }
        }
        if parts.is_empty() && blur == 0.0 {
            return None;
        }
        let fid = svg.id("f");
        let mut src = "SourceGraphic";
        if blur != 0.0 {
            parts.push(format!(r#"<feGaussianBlur in="SourceGraphic" stdDeviation="{}" result="b"/>"#, n(blur / 2.0)));
            src = "b";
        }
        let nodes: String = merge.iter().map(|s| format!(r#"<feMergeNode in="{s}"/>"#)).collect::<String>() + &format!(r#"<feMergeNode in="{src}"/>"#);
        svg.defs.push(format!(
            r#"<filter id="{fid}" filterUnits="userSpaceOnUse" x="-100000" y="-100000" width="200000" height="200000" color-interpolation-filters="sRGB">{}<feMerge>{nodes}</feMerge></filter>"#,
            parts.concat()
        ));
        Some(fid)
    }

    #[allow(clippy::too_many_arguments)]
    fn shape(&mut self, svg: &mut Svg, node: &KVal, mm: &Mat, fills: bool, strokes: bool, fx: bool, skip_images: bool) -> bool {
        let size = m(node, "size");
        let (w, h) = (f0(size, "x"), f0(size, "y"));
        let geo = self.geometry(node, w, h);
        let mut out: Vec<String> = vec![];
        if fills {
            for p in visible(node.get("fillPaints")) {
                if skip_images && s(p, "type") == "IMAGE" {
                    continue;
                }
                let Some(paint) = self.paint(svg, p, w, h) else { continue };
                for (d, rule) in &geo {
                    path_pts(d, mm, &mut svg.pts);
                    out.push(format!(r#"<path d="{d}" fill="{}" fill-opacity="{}" fill-rule="{rule}"/>"#, paint.0, n(paint.1)));
                }
            }
        }
        if strokes && f0(node, "strokeWeight") > 0.0 {
            let sgeo = self.stroke_geometry(node);
            for p in visible(node.get("strokePaints")) {
                let Some(paint) = self.paint(svg, p, w, h) else { continue };
                for (d, rule) in &sgeo {
                    path_pts(d, mm, &mut svg.pts);
                    out.push(format!(r#"<path d="{d}" fill="{}" fill-opacity="{}" fill-rule="{rule}"/>"#, paint.0, n(paint.1)));
                }
            }
        }
        if out.is_empty() {
            return false;
        }
        let mut body = format!(r#"<g transform="{}">"#, svgm(mm)) + &out.concat() + "</g>";
        let fid = if fx { self.filter(svg, &effects(node), mm) } else { None };
        if let Some(fid) = fid {
            body = format!(r#"<g filter="url(#{fid})">{body}</g>"#);
        }
        svg.body.push(body);
        true
    }

    fn svg_tree(&mut self, svg: &mut Svg, node: &KVal, m0: &Mat) {
        if !b(node, "visible", true) || b(node, "internalOnly", false) {
            return;
        }
        let mm = mul(m0, &matrix(node.get("transform")));
        let t = ty(node);
        let op = f(node, "opacity", 1.0);
        let start = svg.body.len();
        self.shape(svg, node, &mm, true, true, true, false);
        let kids = if CONTAINERS.contains(&t) { self.children(node) } else { vec![] };
        if !kids.is_empty() {
            let mut clip = String::new();
            if FRAMES.contains(&t) && !b(node, "frameMaskDisabled", false) {
                let cid = svg.id("c");
                let size = m(node, "size");
                let geo = self.geometry(node, f0(size, "x"), f0(size, "y"));
                let mut d = format!(r#"<clipPath id="{cid}">"#);
                for (p, rule) in &geo {
                    d += &format!(r#"<path transform="{}" d="{p}" clip-rule="{rule}"/>"#, svgm(&mm));
                }
                d += "</clipPath>";
                svg.defs.push(d);
                clip = format!(r#" clip-path="url(#{cid})""#);
            }
            let inner = svg.body.len();
            for child in kids {
                self.svg_tree(svg, child, &mm);
            }
            let drawn: Vec<String> = svg.body.drain(inner..).collect();
            if !drawn.is_empty() {
                svg.body.push(format!("<g{clip}>") + &drawn.concat() + "</g>");
            }
        }
        let group: Vec<String> = svg.body.drain(start..).collect();
        if !group.is_empty() {
            let style = match blend(node.get("blendMode").and_then(|v| v.as_str())) {
                Some(bl) => format!(r#" style="mix-blend-mode:{bl}""#),
                None => String::new(),
            };
            if op < 1.0 || !style.is_empty() {
                svg.body.push(format!(r#"<g opacity="{}"{style}>"#, n(op)) + &group.concat() + "</g>");
            } else {
                svg.body.push(group.concat());
            }
        }
    }

    // --- layers ---
    fn layer(&self, node: &KVal, place: Map<String, Value>, opacity: f64, kind: &str, extra: Vec<(&str, Value)>) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("id".into(), new_id("l").into());
        let name = match node.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            Some(nm) => nm.to_string(),
            None => capitalize(kind),
        };
        out.insert("name".into(), name.into());
        out.insert("type".into(), kind.into());
        out.insert("opacity".into(), fv(round_n(opacity.min(1.0).max(0.0), 3)));
        out.insert("visible".into(), true.into());
        out.insert("blend".into(), blend(node.get("blendMode").and_then(|v| v.as_str())).unwrap_or("normal").into());
        out.insert("field".into(), "".into());
        out.insert("anim".into(), anim_pair());
        for (k, v) in place {
            out.insert(k, v);
        }
        for (k, v) in extra {
            out.insert(k.into(), v);
        }
        out
    }

    fn save(&mut self, stem: &str, ext: &str, data: &[u8]) -> std::result::Result<String, String> {
        let fname = unique_file(stem, &mut self.used, Some(60)) + ext;
        std::fs::write(self.folder.join(&fname), data).map_err(|e| e.to_string())?;
        Ok(format!("{}/{fname}", self.rel))
    }

    fn node_name<'k>(node: &'k KVal, default: &'k str) -> &'k str {
        match node.get("name").and_then(|v| v.as_str()) {
            Some(nm) if !nm.is_empty() => nm,
            _ => default,
        }
    }

    fn svg_layer(&mut self, node: &KVal, svg: &Svg, opacity: f64, name: Option<&str>) -> std::result::Result<Option<Map<String, Value>>, String> {
        let Some(bx) = svg.bounds() else { return Ok(None) };
        if bx.2 - bx.0 < 0.01 && bx.3 - bx.1 < 0.01 {
            return Ok(None);
        }
        let stem = name.filter(|s| !s.is_empty()).unwrap_or_else(|| Self::node_name(node, "shape")).to_string();
        let src = self.save(&stem, ".svg", svg.text(bx).as_bytes())?;
        // round(max(w, 1), 2): Python's max keeps the int 1 when the width is under 1
        let size = |d: f64| if d >= 1.0 { fv(round_n(d, 2)) } else { 1.into() };
        let mut p = Map::new();
        p.insert("x".into(), fv(round_n(bx.0, 2)));
        p.insert("y".into(), fv(round_n(bx.1, 2)));
        p.insert("w".into(), size(bx.2 - bx.0));
        p.insert("h".into(), size(bx.3 - bx.1));
        p.insert("rotation".into(), 0.into());
        Ok(Some(self.layer(node, p, opacity, "image", vec![("src", src.into()), ("fit", "fill".into()), ("loop", true.into())])))
    }

    fn is_top(&self, node: &KVal) -> bool {
        std::ptr::eq(node, self.top)
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(&mut self, node: &KVal, m0: &Mat, opacity: f64, vis_in: bool, clips: &[Rc<Clip<'a>>], out: &mut Vec<Map<String, Value>>) {
        let t = ty(node).to_string();
        if b(node, "internalOnly", false) || t == "CANVAS" || t == "DOCUMENT" {
            return;
        }
        let vis = vis_in && b(node, "visible", true);
        let op = opacity * f(node, "opacity", 1.0);
        let mm = mul(m0, &matrix(node.get("transform")));
        let size = m(node, "size");
        let (w, h) = (f0(size, "x"), f0(size, "y"));
        let start = out.len();
        for e in effects(node) {
            match s(e, "type") {
                "BACKGROUND_BLUR" => self.note("background blur"),
                "INNER_SHADOW" => self.note("inner shadow"),
                "DROP_SHADOW" if t == "GROUP" || t == "SECTION" => self.note("shadow on a group"),
                _ => {}
            }
        }
        let tried: std::result::Result<bool, String> = (|| {
            if t == "TEXT" {
                self.text(node, &mm, w, h, op, out);
            } else if VECTORS.contains(&t.as_str()) {
                if node.get("fillGeometry").map_or(true, |g| !g.truthy()) && node.get("strokeGeometry").map_or(true, |g| !g.truthy()) && t == "BOOLEAN_OPERATION" {
                    for c in self.children(node) {
                        self.walk(c, &mm, op, vis, clips, out);
                    }
                } else {
                    let mut svg = Svg::new("");
                    self.shape(&mut svg, node, &mm, true, true, true, false);
                    if let Some(layer) = self.svg_layer(node, &svg, op, None)? {
                        out.push(layer);
                    }
                }
            } else if SHAPES.contains(&t.as_str()) || CONTAINERS.contains(&t.as_str()) {
                if CONTAINERS.contains(&t.as_str()) && !self.is_top(node) && self.count_shapes(node) >= 2 && self.shapes_only(node, 0) {
                    // A logo or icon made of shapes: one picture.
                    let mut svg = Svg::new("");
                    let flat = with_key(&with_key(&with_key(node, "transform", None), "opacity", Some(KVal::Float(1.0))), "blendMode", None);
                    self.svg_tree(&mut svg, &flat, &mm);
                    if let Some(layer) = self.svg_layer(node, &svg, op, None)? {
                        out.push(layer);
                    }
                    self.finish(out, start, vis, clips)?;
                    return Ok(true);
                }
                self.boxed(node, &mm, w, h, op, out)?;
            }
            Ok(false)
        })();
        match tried {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => {
                common::log(format!("{}: left out {} ({e})", self.name, py_repr_opt(node.get("name"))), "warn");
                self.note("layer that couldn't be read");
            }
        }
        if CONTAINERS.contains(&t.as_str()) {
            let mut inner: Vec<Rc<Clip<'a>>> = clips.to_vec();
            if FRAMES.contains(&t.as_str()) && !b(node, "frameMaskDisabled", false) && w > 0.0 && h > 0.0 && !self.is_top(node) {
                inner.push(Rc::new(self.clip_of(node, &mm, w, h, None)));
            }
            let mut here = inner;
            for child in self.children(node) {
                if b(child, "mask", false) {
                    // (a mask cuts the layers above it in the same group)
                    if b(child, "visible", true) {
                        let cm = mul(&mm, &matrix(child.get("transform")));
                        let cs = m(child, "size");
                        let mut clip = self.clip_of(child, &cm, f0(cs, "x"), f0(cs, "y"), Some(child));
                        clip.parent_m = mm;
                        if visible(child.get("fillPaints")).iter().any(|p| s(p, "type") != "SOLID" || f(m(p, "color"), "a", 1.0) < 1.0 || f(p, "opacity", 1.0) < 1.0)
                            || f(child, "opacity", 1.0) < 1.0
                        {
                            clip.plain = false;
                        }
                        here.push(Rc::new(clip));
                    }
                    continue;
                }
                self.walk(child, &mm, op, vis, &here, out);
            }
            if !self.is_top(node) {
                // (a Figma group or frame: its layers are a Composer group, the innermost one they're in)
                let g = new_id("g");
                let gname = strip_take(Self::node_name(node, "Group"), 80);
                let gname = if gname.is_empty() { "Group".to_string() } else { gname };
                for layer in out[start..].iter_mut() {
                    if !layer.get("group").map(scc_core::pyjson::truthy).unwrap_or(false) {
                        layer.insert("group".into(), g.clone().into());
                        layer.insert("groupName".into(), gname.clone().into());
                    }
                }
            }
        }
        if let Err(e) = self.finish(out, start, vis, clips) {
            common::log(format!("{}: {e}", self.name), "warn");
        }
    }

    fn finish(&mut self, out: &mut [Map<String, Value>], start: usize, vis: bool, clips: &[Rc<Clip<'a>>]) -> std::result::Result<(), String> {
        for layer in out[start..].iter_mut() {
            if !vis {
                layer.insert("visible".into(), false.into());
            }
            if !clips.is_empty() && !layer.get("_clipped").map(scc_core::pyjson::truthy).unwrap_or(false) {
                self.cut(layer, clips)?;
                layer.insert("_clipped".into(), true.into());
            }
        }
        Ok(())
    }

    fn clip_of(&self, node: &KVal, mm: &Mat, w: f64, h: f64, keep: Option<&'a KVal>) -> Clip<'a> {
        let geo = self.geometry(node, w, h);
        let mut pts = vec![];
        for (d, _) in &geo {
            path_pts(d, mm, &mut pts);
        }
        let bx = if pts.is_empty() {
            (0.0, 0.0, 0.0, 0.0)
        } else {
            let mut b = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
            for &(x, y) in &pts {
                b.0 = b.0.min(x);
                b.1 = b.1.min(y);
                b.2 = b.2.max(x);
                b.3 = b.3.max(y);
            }
            b
        };
        let t = ty(node);
        let plain = (CONTAINERS.contains(&t) || t == "RECTANGLE" || t == "ROUNDED_RECTANGLE") && radii(node).iter().all(|r| *r == 0.0) && mm[1].abs() < 1e-6 && mm[3].abs() < 1e-6;
        Clip { geo, m: *mm, bx, plain, node: keep, parent_m: IDENTITY }
    }

    fn cut(&mut self, layer: &mut Map<String, Value>, clips: &[Rc<Clip<'a>>]) -> std::result::Result<(), String> {
        let (x0, y0) = (layer_num(&layer["x"]), layer_num(&layer["y"]));
        let (w, h) = (layer_num(&layer["w"]), layer_num(&layer["h"]));
        let (x1, y1) = (x0 + w, y0 + h);
        let rotated = layer.get("rotation").map(scc_core::pyjson::truthy).unwrap_or(false);
        let need: Vec<&Rc<Clip>> = clips
            .iter()
            .filter(|c| !(c.plain && !rotated && x0 >= c.bx.0 - 0.5 && y0 >= c.bx.1 - 0.5 && x1 <= c.bx.2 + 0.5 && y1 <= c.bx.3 + 0.5))
            .collect();
        if need.is_empty() {
            return Ok(());
        }
        let (mut defs, mut open, mut close) = (Vec::<String>::new(), String::new(), String::new());
        for (i, c) in need.iter().enumerate() {
            if let Some(cnode) = c.node {
                // A mask layer: what shows is where it's drawn (its alpha).
                let mut drawn = Svg::new(&format!("k{i}_"));
                self.svg_tree(&mut drawn, cnode, &c.parent_m);
                if !drawn.body.is_empty() {
                    defs.extend(drawn.defs);
                    defs.push(format!(
                        r#"<mask id="k{i}" style="mask-type:alpha" maskUnits="userSpaceOnUse" x="-100000" y="-100000" width="200000" height="200000">{}</mask>"#,
                        drawn.body.concat()
                    ));
                    open += &format!(r#"<g mask="url(#k{i})">"#);
                    close += "</g>";
                    continue;
                }
            }
            let mut d = format!(r#"<clipPath id="k{i}">"#);
            for (p, rule) in &c.geo {
                d += &format!(r#"<path transform="{}" d="{p}" clip-rule="{rule}"/>"#, svgm(&c.m));
            }
            d += "</clipPath>";
            defs.push(d);
            open += &format!(r#"<g clip-path="url(#k{i})">"#);
            close += "</g>";
        }
        let rot = layer.get("rotation").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let turn = if rotated { format!(r#"<g transform="rotate({} {} {})">"#, n(-rot), n(x0 + w / 2.0), n(y0 + h / 2.0)) } else { String::new() };
        let body = format!(r##"{open}<rect x="{}" y="{}" width="{}" height="{}" fill="#fff"/>{close}"##, n(x0 - w), n(y0 - h), n(w * 3.0), n(h * 3.0));
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}" viewBox="{} {} {} {}" preserveAspectRatio="none"><defs>{}</defs>{turn}{body}{}</svg>"#,
            n(w),
            n(h),
            n(x0),
            n(y0),
            n(w),
            n(h),
            defs.concat(),
            if rotated { "</g>" } else { "" }
        );
        let lname = layer.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("layer").to_string();
        let src = self.save(&format!("{lname} mask"), ".svg", svg.as_bytes())?;
        layer.insert("mask".into(), src.into());
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn boxed(&mut self, node: &KVal, mm: &Mat, w: f64, h: f64, op: f64, out: &mut Vec<Map<String, Value>>) -> std::result::Result<(), String> {
        if w <= 0.0 || h <= 0.0 {
            return Ok(());
        }
        let fills = visible(node.get("fillPaints"));
        let strokes = if f0(node, "strokeWeight") > 0.0 { visible(node.get("strokePaints")) } else { vec![] };
        let fxs: Vec<&KVal> = effects(node).into_iter().filter(|e| matches!(s(e, "type"), "DROP_SHADOW" | "FOREGROUND_BLUR" | "LAYER_BLUR")).collect();
        if fills.is_empty() && strokes.is_empty() {
            return Ok(());
        }
        let (pl, flip) = place(mm, w, h);
        let ellipse = ty(node) == "ELLIPSE";
        let rad = radii(node);
        let top_bg = self.is_top(node);
        let (sx, sy2) = scales(mm);
        let mut borders: Vec<f64> = vec![];
        for side in ["Top", "Right", "Bottom", "Left"] {
            if let Some(v) = node.get(&format!("border{side}Weight")) {
                let x = v.num().unwrap_or(f64::NAN);
                if !borders.contains(&x) {
                    borders.push(x);
                }
            }
        }
        let same_radii = rad.iter().all(|r| *r == rad[0]);
        let plain = !ellipse
            && same_radii
            && fxs.is_empty()
            && fills.len() == 1
            && s(fills[0], "type") == "SOLID"
            && (strokes.is_empty()
                || (strokes.len() == 1
                    && s(strokes[0], "type") == "SOLID"
                    && node.get("strokeAlign").map(|v| v.as_str() == Some("INSIDE")).unwrap_or(true)
                    && borders.len() <= 1
                    && !b(node, "borderStrokeWeightsIndependent", false)))
            && (sx - sy2).abs() < 1e-3
            && !flip
            && !node.get("arcData").map(|a| b(a, "innerRadius", false)).unwrap_or(false);
        let mut made: Vec<Map<String, Value>> = vec![];
        if plain {
            let mut extra: Vec<(&str, Value)> = vec![
                ("fill", hex(fills[0].get("color"), f(fills[0], "opacity", 1.0)).into()),
                ("radius", fv(round_n(rad[0] * sx, 2))),
                ("stroke", "#ffffff".into()),
                ("strokeWidth", 0.into()),
            ];
            if !strokes.is_empty() {
                extra[2].1 = hex(strokes[0].get("color"), f(strokes[0], "opacity", 1.0)).into();
                extra[3].1 = fv(round_n(f0(node, "strokeWeight") * sx, 2));
            }
            made.push(self.layer(node, pl.clone(), op, "rect", extra));
        } else {
            let images: Vec<&KVal> = fills.iter().copied().filter(|p| s(p, "type") == "IMAGE").collect();
            if !images.is_empty() {
                // Under the picture: its shadow and other fills; over it: the outline.
                let mut under = Svg::new("");
                if fills.iter().any(|p| s(p, "type") != "IMAGE") || !fxs.is_empty() {
                    self.shape(&mut under, node, mm, true, false, true, true);
                    if under.body.is_empty() && !fxs.is_empty() {
                        let black = KVal::List(vec![KVal::Map(vec![
                            ("type".into(), KVal::Str("SOLID".into())),
                            (
                                "color".into(),
                                KVal::Map(vec![("r".into(), KVal::Int(0)), ("g".into(), KVal::Int(0)), ("b".into(), KVal::Int(0)), ("a".into(), KVal::Int(1))]),
                            ),
                        ])]);
                        let solid = with_key(node, "fillPaints", Some(black));
                        self.shape(&mut under, &solid, mm, true, false, true, false);
                    }
                    if let Some(layer) = self.svg_layer(node, &under, op, None)? {
                        made.push(layer);
                    }
                }
                for p in images {
                    if let Some(src) = self.picture(node, p, w, h, &pl, flip, ellipse, &rad)? {
                        made.push(self.layer(node, pl.clone(), op, "image", vec![("src", src.into()), ("fit", "fill".into()), ("loop", true.into())]));
                    }
                }
                if !strokes.is_empty() {
                    let mut over = Svg::new("");
                    self.shape(&mut over, node, mm, false, true, false, false);
                    let oname = format!("{} outline", Self::node_name(node, "shape"));
                    if let Some(mut layer) = self.svg_layer(node, &over, op, Some(&oname))? {
                        let nm = layer["name"].as_str().unwrap_or("").to_string() + " outline";
                        layer.insert("name".into(), nm.into());
                        made.push(layer);
                    }
                }
            } else {
                let mut svg = Svg::new("");
                self.shape(&mut svg, node, mm, true, true, true, false);
                if let Some(layer) = self.svg_layer(node, &svg, op, None)? {
                    made.push(layer);
                }
            }
        }
        if top_bg {
            let bg = format!("{} background", Self::node_name(node, "Frame"));
            for layer in made.iter_mut() {
                layer.insert("name".into(), bg.clone().into());
                layer.insert("visible".into(), false.into());
                layer.insert("field".into(), "".into());
                layer.insert("_bg".into(), true.into());
            }
        } else if CONTAINERS.contains(&ty(node)) {
            let bg = format!("{} background", Self::node_name(node, "Frame"));
            for layer in made.iter_mut() {
                if !layer["name"].as_str().unwrap_or("").ends_with(" outline") {
                    layer.insert("name".into(), bg.clone().into());
                }
            }
        }
        out.extend(made);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn picture(&mut self, node: &KVal, paint: &KVal, w: f64, _h: f64, pl: &Map<String, Value>, flip: bool, ellipse: bool, rad: &[f64; 4]) -> std::result::Result<Option<String>, String> {
        let Some(data) = self.image_bytes(paint) else { return Ok(None) };
        let img = crate::pil::open_rgba(data)?;
        let (lw, lh) = (layer_num(&pl["w"]), layer_num(&pl["h"]));
        let k = 1f64.max(2f64.min(if lw != 0.0 { img.w as f64 / lw } else { 1.0 }));
        let ow = 1.max(round_i(lw * k)) as usize;
        let oh = 1.max(round_i(lh * k)) as usize;
        let mode = match paint.get("imageScaleMode") {
            Some(v) => v.as_str().unwrap_or(""),
            None => "FILL",
        };
        let rot = (f0(paint, "rotation") / 90.0).round_ties_even() as i64;
        let rot = rot.rem_euclid(4) as u32;
        let img = if rot != 0 { img.rotate_cw(rot) } else { img };
        let mut canvas;
        if mode == "FIT" {
            canvas = crate::pil::Rgba::new(ow, oh);
            let sc = (ow as f64 / img.w as f64).min(oh as f64 / img.h as f64);
            let fit = img.resize(1.max(round_i(img.w as f64 * sc)) as usize, 1.max(round_i(img.h as f64 * sc)) as usize, None)?;
            canvas.paste(&fit, (ow as i64 - fit.w as i64).div_euclid(2), (oh as i64 - fit.h as i64).div_euclid(2));
        } else if mode == "TILE" {
            canvas = crate::pil::Rgba::new(ow, oh);
            let scale = match paint.get("scale").and_then(|v| v.num()) {
                Some(x) if x != 0.0 => x,
                _ => 1.0,
            };
            let sc = scale * k * if w != 0.0 { lw / w } else { 1.0 };
            let tile = img.resize(1.max(round_i(img.w as f64 * sc)) as usize, 1.max(round_i(img.h as f64 * sc)) as usize, None)?;
            let mut ty_ = 0;
            while ty_ < oh {
                let mut tx = 0;
                while tx < ow {
                    canvas.paste(&tile, tx as i64, ty_ as i64);
                    tx += tile.w;
                }
                ty_ += tile.h;
            }
        } else if mode == "STRETCH" || mode == "CROP" {
            let t = matrix(paint.get("transform"));
            let (iw, ih) = (img.w as f64, img.h as f64);
            let (owf, ohf) = (ow as f64, oh as f64);
            canvas = img.transform_affine_bicubic(ow, oh, [iw * t[0] / owf, iw * t[1] / ohf, iw * t[2], ih * t[3] / owf, ih * t[4] / ohf, ih * t[5]]);
        } else {
            canvas = img.fit(ow, oh)?;
        }
        if flip {
            canvas = canvas.mirror();
        }
        let op = f(paint, "opacity", 1.0);
        if op < 1.0 {
            canvas.scale_alpha(op);
        }
        if ellipse || rad.iter().any(|r| *r != 0.0) {
            let mut mask = crate::pil::Mask::new(ow, oh);
            if ellipse {
                mask.ellipse(0.0, 0.0, ow as f64 - 1.0, oh as f64 - 1.0);
            } else {
                let maxr = rad.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                mask.rounded_rectangle(0.0, 0.0, ow as f64 - 1.0, oh as f64 - 1.0, maxr * k * if w != 0.0 { lw / w } else { 1.0 })?;
            }
            canvas.cut_alpha(&mask);
        }
        let png = canvas.png();
        Ok(Some(self.save(Self::node_name(node, "picture"), ".png", &png)?))
    }

    fn text(&mut self, node: &KVal, mm: &Mat, w: f64, h: f64, op: f64, out: &mut Vec<Map<String, Value>>) {
        let td = m(node, "textData");
        let chars_s = match td.get("characters") {
            Some(KVal::Str(c)) => c.as_str(),
            _ => "",
        };
        if common::strip(chars_s).is_empty() {
            return;
        }
        let derived = m(node, "derivedTextData");
        let lines = l(derived, "baselines");
        let mut chars: Vec<char> = chars_s.chars().collect();
        // Line breaks where Figma wrapped the text (the graphic doesn't wrap).
        if lines.len() > 1 {
            let mut parts = String::new();
            let mut last = 0usize;
            for bl in &lines[1..] {
                let Some(KVal::Int(i)) = bl.get("firstCharacter") else { continue };
                let i = *i;
                if i <= last as i64 || i > chars.len() as i64 {
                    continue;
                }
                let i = i as usize;
                let piece: String = chars[last..i].iter().collect();
                if piece.ends_with('\n') {
                    parts += &piece;
                } else {
                    parts += piece.trim_end_matches(' ');
                    parts.push('\n');
                }
                last = i;
            }
            let rest: String = chars[last..].iter().collect();
            chars = (parts + &rest).chars().collect();
        }
        let chars: String = chars.into_iter().collect();
        let font = m(node, "fontName");
        let style_raw = s(font, "style");
        let style = style_raw.to_lowercase().replace(' ', "");
        let family = match s(font, "family") {
            "" => "Inter",
            x => x,
        };
        let name = match s(font, "postscript") {
            "" => {
                if !style_raw.is_empty() {
                    format!("{family}-{}", style_raw.replace(' ', ""))
                } else {
                    family.to_string()
                }
            }
            p => p.to_string(),
        };
        let metas = l(derived, "fontMetaData");
        let meta = metas.first().unwrap_or(&EMPTY);
        let weight: Value = match meta.get("fontWeight") {
            Some(v) if v.truthy() => kjson(v),
            _ => WEIGHTS.iter().find(|(k, _)| style.contains(k)).map(|(_, v)| *v).unwrap_or(400).into(),
        };
        self.fonts.insert(name.clone());
        let (_, sy) = scales(mm);
        let size = match node.get("fontSize").and_then(|v| v.num()) {
            Some(x) if x != 0.0 => x,
            _ => 24.0,
        };
        let fills: Vec<&KVal> = visible(node.get("fillPaints")).into_iter().filter(|p| s(p, "type") == "SOLID" || s(p, "type").starts_with("GRADIENT")).collect();
        let colour = if let Some(p) = fills.last() {
            let c = if s(p, "type") == "SOLID" {
                p.get("color")
            } else {
                let st = sorted_stops(p);
                st.first().and_then(|x| x.get("color"))
            };
            let col = hex(c, f(p, "opacity", 1.0));
            if s(p, "type") != "SOLID" {
                self.note("gradient on text (its first colour used)");
            }
            col
        } else if !visible(node.get("strokePaints")).is_empty() {
            // (outlined letters with no fill: only the outline shows)
            "transparent".to_string()
        } else {
            "#ffffff".to_string()
        };
        let ls = m(node, "letterSpacing");
        let tracking = if s(ls, "units") == "PERCENT" {
            match ls.get("value") {
                Some(KVal::Int(i)) => PyNum::I(i * 10),
                Some(v) => PyNum::F(v.num().unwrap_or(0.0) * 10.0),
                None => PyNum::I(0),
            }
        } else {
            PyNum::F(f(ls, "value", 0.0) / size * 1000.0)
        };
        let line_height = if !lines.is_empty() && lines[0].get("lineHeight").map(|v| v.truthy()).unwrap_or(false) {
            f(&lines[0], "lineHeight", 0.0) / size
        } else {
            let lh = m(node, "lineHeight");
            match s(lh, "units") {
                "PERCENT" => f(lh, "value", 100.0) / 100.0,
                "PIXELS" => f(lh, "value", size) / size,
                "RAW" => f(lh, "value", 1.2),
                _ => 1.2,
            }
        };
        let n_lines = chars.matches('\n').count() + 1;
        let align = match s(node, "textAlignHorizontal") {
            "CENTER" => "center",
            "RIGHT" => "right",
            _ => "left",
        };
        let bw = w;
        let bh = h.max(size * line_height * n_lines as f64);
        let slack = if s(node, "textAutoResize") == "WIDTH_AND_HEIGHT" { size * 0.5 } else { 0.0 };
        let ox = match align {
            "center" => -slack / 2.0,
            "right" => -slack,
            _ => 0.0,
        };
        let local = mul(mm, &[1.0, 0.0, ox, 0.0, 1.0, 0.0]);
        let (pl, _) = place(&local, bw + slack, bh);
        let valign = if !lines.is_empty() {
            "top"
        } else {
            match s(node, "textAlignVertical") {
                "CENTER" => "middle",
                "BOTTOM" => "bottom",
                _ => "top",
            }
        };
        let case = s(node, "textCase");
        let lhv = if line_height == 0.0 { 1.2 } else { line_height };
        let extra: Vec<(&str, Value)> = vec![
            ("text", chars.trim_end_matches('\n').into()),
            ("font", name.into()),
            ("size", fv(round_n(size * sy, 2))),
            ("color", colour.into()),
            ("align", align.into()),
            ("valign", valign.into()),
            (
                "tracking",
                match tracking {
                    PyNum::I(i) => i.into(),
                    PyNum::F(x) => fv(round_n(x, 1)),
                },
            ),
            ("caps", (case == "UPPER").into()),
            ("smallCaps", (case == "SMALL_CAPS" || case == "SMALL_CAPS_FORCED").into()),
            ("lineHeight", fv(round_n(lhv, 3))),
            ("fit", "shrink".into()),
            ("weight", weight),
            ("italic", (style.contains("italic") || style.contains("oblique")).into()),
            ("scroll", 0.into()),
        ];
        let mut layer = self.layer(node, pl, op, "text", extra);
        if !lines.is_empty() {
            // (where Figma put the first line's baseline, from the top of its box)
            let y = f(m(&lines[0], "position"), "y", 0.0);
            layer.insert("baseline".into(), fv(round_n(y * sy, 2)));
        }
        let all_strokes = visible(node.get("strokePaints"));
        let weight = f0(node, "strokeWeight");
        if weight > 0.0 {
            if let Some(p) = all_strokes.iter().rev().find(|p| s(p, "type") == "SOLID") {
                // Outlined letters (the browser draws the outline across the
                // letters' edge, under the fill: twice as wide for Figma's outside
                // outline, unless there's no fill to hide its inner half).
                let twice = !fills.is_empty() && s(node, "strokeAlign") != "INSIDE";
                let sw = weight * sy * if twice { 2.0 } else { 1.0 };
                let mut outline = serde_json::Map::new();
                outline.insert("width".into(), fv(round_n(sw, 2)));
                outline.insert("color".into(), hex(p.get("color"), f(p, "opacity", 1.0)).into());
                layer.insert("outline".into(), Value::Object(outline));
            } else if !all_strokes.is_empty() {
                self.note("outline on text");
            }
        }
        if effects(node).iter().any(|e| s(e, "type") == "DROP_SHADOW") {
            layer.insert("shadow".into(), true.into());
        }
        out.push(layer);
    }

    // --- the frames ---
    fn frames(&self) -> (Vec<&'a KVal>, Vec<&'a KVal>) {
        let mut frames = vec![];
        let mut loose = vec![];
        let has_w = |n: &KVal| m(n, "size").get("x").map(|v| v.truthy()).unwrap_or(false);
        for page in self.nodes.iter().filter(|n| ty(n) == "CANVAS" && !b(n, "internalOnly", false)) {
            for top in self.kids.get(&gid(page.get("guid"))).cloned().unwrap_or_default() {
                if b(top, "internalOnly", false) {
                    continue;
                }
                if FRAMES.contains(&ty(top)) && has_w(top) {
                    frames.push(top);
                } else if ty(top) == "SECTION" {
                    for c in self.kids.get(&gid(top.get("guid"))).cloned().unwrap_or_default() {
                        if FRAMES.contains(&ty(c)) && has_w(c) {
                            frames.push(c);
                        }
                    }
                } else {
                    loose.push(top);
                }
            }
        }
        (frames, loose)
    }

    fn comp(&mut self, title: &str, nodes: &[&'a KVal], w: f64, h: f64, top: Option<&'a KVal>, at: Option<(f64, f64)>) -> Map<String, Value> {
        let k = if h != 0.0 && (w / h - SCREEN_W / SCREEN_H).abs() < 0.01 {
            SCREEN_W / w
        } else if w != 0.0 && h != 0.0 {
            1f64.min(SCREEN_W / w).min(SCREEN_H / h)
        } else {
            1.0
        };
        let (mut ox, mut oy) = ((SCREEN_W - w * k) / 2.0, (SCREEN_H - h * k) / 2.0);
        if let Some((ax, ay)) = at {
            ox -= ax * k;
            oy -= ay * k;
        }
        let root = [k, 0.0, ox, 0.0, k, oy];
        let mut comp = blank_comp(title);
        let (rel, folder) = self.ws.unique_asset(title, "");
        let _ = std::fs::create_dir_all(&folder);
        self.rel = rel;
        self.folder = folder;
        self.used = HashSet::new();
        if top.is_none() {
            self.top = std::ptr::null();
        }
        let mut layers: Vec<Map<String, Value>> = vec![];
        for nd in nodes {
            if top.is_some() {
                // (the frame where the graphic is: its own place doesn't count)
                let local = with_key(nd, "transform", None);
                self.top = &local as *const KVal;
                self.walk(&local, &root, 1.0, true, &[], &mut layers);
                self.top = std::ptr::null();
            } else {
                self.walk(nd, &root, 1.0, true, &[], &mut layers);
            }
        }
        let mut taken = HashSet::new();
        let mut out: Vec<Value> = Vec::with_capacity(layers.len());
        for mut layer in layers {
            layer.shift_remove("_clipped");
            let bg = layer.shift_remove("_bg").map(|v| scc_core::pyjson::truthy(&v)).unwrap_or(false);
            let lname = layer["name"].as_str().unwrap_or("").to_string();
            let kind = layer["type"].as_str().unwrap_or("");
            if !bg && (kind == "text" || (kind == "image" && !generic().is_match(common::strip(&lname)) && !lname.ends_with(" outline") && !lname.ends_with(" background"))) {
                layer.insert("field".into(), field_name(&lname, &mut taken).into());
            }
            out.push(Value::Object(layer));
        }
        tidy_groups(&mut out, true);
        comp.insert("layers".into(), Value::Array(out));
        if std::fs::read_dir(&self.folder).map(|mut d| d.next().is_none()).unwrap_or(false) {
            let _ = std::fs::remove_dir(&self.folder);
        }
        comp
    }

    fn run(&mut self) -> Vec<Map<String, Value>> {
        let (frames, loose) = self.frames();
        let mut comps = vec![];
        let many = frames.len() + usize::from(!loose.is_empty()) > 1;
        for fr in &frames {
            let size = m(fr, "size");
            let title = if many { Self::node_name(fr, &self.name).to_string() } else { self.name.clone() };
            let sw = match size.get("x").and_then(|v| v.num()) {
                Some(x) if x != 0.0 => x,
                _ => SCREEN_W,
            };
            let sh = match size.get("y").and_then(|v| v.num()) {
                Some(x) if x != 0.0 => x,
                _ => SCREEN_H,
            };
            comps.push(self.comp(&title, &[*fr], sw, sh, Some(fr), None));
        }
        if !loose.is_empty() {
            // Loose layers (not in a frame): their bounds as the frame.
            let mut pts = vec![];
            for nd in &loose {
                let mt = matrix(nd.get("transform"));
                let sz = m(nd, "size");
                let (sx, sy) = (f(sz, "x", 0.0), f(sz, "y", 0.0));
                for (x, y) in [(0.0, 0.0), (sx, 0.0), (0.0, sy), (sx, sy)] {
                    pts.push(apply(&mt, x, y));
                }
            }
            if !pts.is_empty() {
                let x0 = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
                let y0 = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
                let x1 = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
                let y1 = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
                let title = format!("{}{}", self.name, if frames.is_empty() { "" } else { " (outside frames)" });
                comps.push(self.comp(&title, &loose, (x1 - x0).max(1.0), (y1 - y0).max(1.0), None, Some((x0, y0))));
            }
        }
        comps.into_iter().filter(|c| c["layers"].as_array().map(|a| !a.is_empty()).unwrap_or(false)).collect()
    }
}

fn py_repr_opt(v: Option<&KVal>) -> String {
    match v {
        Some(KVal::Str(s)) => common::py_repr(s),
        _ => "None".into(),
    }
}

/// `import_fig(path, workspace, name)`: graphics from a Figma file:
/// `([compositions], [fonts], [notes])`.
pub fn import_fig(path: &Path, workspace: &dyn Workspace, name: &str) -> Result<(Vec<Value>, Vec<String>, Vec<String>)> {
    let blob = std::fs::read(path)?;
    let (msg, images) = match read(&blob) {
        Ok(r) => r,
        Err(ImportError::Value(v)) => return Err(ImportError::Value(v)),
        Err(ImportError::Other(e)) => return Err(ImportError::Value(format!("{name} can't be read as a Figma file ({e})"))),
    };
    let blobs: Vec<&[u8]> = l(&msg, "blobs")
        .iter()
        .map(|b| match b.get("bytes") {
            Some(KVal::Bytes(d)) => d.as_slice(),
            _ => &[][..],
        })
        .collect();
    let nodes = l(&msg, "nodeChanges");
    let mut by_id = HashMap::new();
    for nd in nodes {
        by_id.insert(gid(nd.get("guid")), nd);
    }
    let mut job = Job {
        ws: workspace,
        name: name.to_string(),
        images: &images,
        blobs,
        nodes,
        by_id,
        kids: tree(nodes),
        missing_images: 0,
        left_out: BTreeMap::new(),
        fonts: BTreeSet::new(),
        rel: String::new(),
        folder: PathBuf::new(),
        used: HashSet::new(),
        top: std::ptr::null(),
    };
    let comps = job.run();
    if comps.is_empty() {
        return Err(ImportError::Value(format!("{name} has nothing in it to make a graphic of (its frames are empty)")));
    }
    let mut out = vec![];
    for mut comp in comps {
        let mut layers = match comp.shift_remove("layers") {
            Some(Value::Array(a)) => a,
            _ => vec![],
        };
        common::auto_animate(&mut layers, 1920.0, 1080.0);
        let kind = common::guess_kind(&layers);
        let nl = layers.len();
        comp.insert("layers".into(), Value::Array(layers));
        comp.insert("kind".into(), kind.into());
        common::log(format!("Imported {} from Figma: {nl} layers", comp["name"].as_str().unwrap_or("")), "info");
        out.push(Value::Object(comp));
    }
    let mut notes = vec![];
    let hidden_bg = out.iter().any(|c| {
        c["layers"].as_array().unwrap().iter().any(|l| l.get("visible") == Some(&Value::Bool(false)) && l["name"].as_str().unwrap_or("").ends_with(" background"))
    });
    if hidden_bg {
        notes.push("the frame's background is a hidden layer (turn it on if you want it)".to_string());
    }
    if job.missing_images > 0 {
        notes.push(format!("{} picture{} weren't in the file", job.missing_images, if job.missing_images != 1 { "s" } else { "" }));
    }
    if !job.left_out.is_empty() {
        notes.push(format!("left out: {}", job.left_out.iter().map(|(w, k)| format!("{w} ({k})")).collect::<Vec<_>>().join(", ")));
    }
    Ok((out, job.fonts.into_iter().collect(), notes))
}
