//! Port of apps/gfxengine/gfxengine/gtimport.py: vMix GT titles (.gtzip) to
//! a new graphic (Composer's Import button).
//!
//! A .gtzip is a zip: document.xml (the title), resources.xml (which zip
//! entry holds each picture) and the pictures, stored under GUID names.
//! Every picture becomes a file in assets/<title>/, every text a field that
//! Control can change, like the text fields of a vMix title.

use crate::common::{self, auto_animate, field_name, fv, guess_kind, round_i, round_n};
use crate::project::{anim_pair, blank_comp, new_id, splitext, Workspace};
use crate::xml::{self, children, find, get, tag};
use crate::{ImportError, Result};
use roxmltree::Node;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

pub const EXT: &str = ".gtzip";
pub const SHAPES: [&str; 4] = ["Rectangle", "Ellipse", "Image", "Picture"];

/// `is_gt(path)`: a zip holding a vMix title (a .gtzip, or one renamed .zip).
pub fn is_gt(path: &Path) -> bool {
    let Ok(f) = std::fs::File::open(path) else { return false };
    match zip::ZipArchive::new(f) {
        Ok(z) => z.file_names().any(|n| n == "document.xml"),
        Err(_) => false,
    }
}

/// `_xml(blob)`'s text: document.xml says utf-16 but is often written as
/// utf-8 (or ASCII). The declaration is taken off.
pub fn xml_text(blob: &[u8]) -> Result<String> {
    let text = if blob.len() >= 2 && (blob[..2] == [0xff, 0xfe] || blob[..2] == [0xfe, 0xff]) {
        let le = blob[0] == 0xff;
        let units: Vec<u16> = blob[2..]
            .chunks(2)
            .map(|c| {
                let b = [c[0], *c.get(1).unwrap_or(&0)];
                if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) }
            })
            .collect();
        if blob.len() % 2 == 1 {
            return Err(ImportError::Other("'utf-16' codec can't decode byte: truncated data".into()));
        }
        String::from_utf16(&units).map_err(|e| ImportError::Other(format!("'utf-16' codec can't decode bytes ({e})")))?
    } else {
        let b = blob.strip_prefix(b"\xef\xbb\xbf").unwrap_or(blob);
        String::from_utf8_lossy(b).into_owned()
    };
    static DECL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = DECL.get_or_init(|| regex::Regex::new(r"^\s*<\?xml[^>]*\?>").unwrap());
    Ok(re.replace(&text, "").into_owned())
}

fn parse(text: &str) -> Result<roxmltree::Document<'_>> {
    roxmltree::Document::parse_with_options(text, xml::opts()).map_err(|e| ImportError::Other(e.to_string()))
}

/// Python `float(text)`.
pub fn py_float(s: &str) -> std::result::Result<f64, String> {
    let t = s.trim();
    let clean: String = if t.contains('_') { t.replace('_', "") } else { t.to_string() };
    let lower = clean.to_ascii_lowercase();
    let ok = !clean.is_empty()
        && (lower.trim_start_matches(['+', '-']).chars().all(|c| c.is_ascii_digit() || c == '.' || c == 'e' || c == '+' || c == '-')
            || ["inf", "infinity", "nan"].contains(&lower.trim_start_matches(['+', '-'])));
    if ok {
        if let Ok(v) = clean.parse::<f64>() {
            return Ok(v);
        }
    }
    Err(format!("could not convert string to float: {}", common::py_repr(s)))
}

/// `_nums(value, n, default)`.
pub fn nums(value: Option<&str>, n: usize, default: f64) -> Vec<f64> {
    let v = value.unwrap_or("").replace(' ', "");
    let parts: Vec<&str> = v.split(',').filter(|p| !p.is_empty()).collect();
    (0..n).map(|i| parts.get(i).and_then(|p| py_float(p).ok()).unwrap_or(default)).collect()
}

/// `_colour(value)`: '#AARRGGBB' (or #RRGGBB) -> ('#rrggbb', alpha 0..1).
pub fn colour(value: Option<&str>) -> (String, f64) {
    let v = value.unwrap_or("").trim().trim_start_matches('#');
    let hex = |s: &str| i64::from_str_radix(s, 16).ok();
    if v.chars().count() == 8 && v.is_ascii() {
        if let Some(a) = hex(&v[..2]) {
            return (format!("#{}", v[2..].to_lowercase()), a as f64 / 255.0);
        }
    }
    if v.chars().count() == 6 {
        return (format!("#{}", v.to_lowercase()), 1.0);
    }
    if v.chars().count() == 8 {
        // (int() of something not hex: Python raises; vMix never writes it)
        return ("#ffffff".into(), 1.0);
    }
    ("#ffffff".into(), 1.0)
}

/// `_brush(el, prop)`: the `<Brush>` of el's `<X.Fill>`.
fn brush<'a, 'i>(el: Node<'a, 'i>, prop: &str) -> Option<Node<'a, 'i>> {
    let holder = find(el, &format!("{}.{}", tag(el), prop))?;
    find(holder, "Brush")
}

fn bitmap<'a>(brush: Option<Node<'a, '_>>) -> Option<&'a str> {
    let brush = brush?;
    let bm = find(brush, "Brush.Bitmap/Bitmap").or_else(|| find(brush, ".//Bitmap"))?;
    get(bm, "Source")
}

fn base_layer(name: &str, x: f64, y: f64, w: f64, h: f64, opacity: f64, visible: bool) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".into(), new_id("l").into());
    m.insert("name".into(), name.into());
    m.insert("x".into(), round_i(x).into());
    m.insert("y".into(), round_i(y).into());
    m.insert("w".into(), std::cmp::max(1, round_i(w)).into());
    m.insert("h".into(), std::cmp::max(1, round_i(h)).into());
    m.insert("opacity".into(), fv(round_n(opacity.clamp(0.0, 1.0).max(0.0), 3)));
    m.insert("rotation".into(), 0.into());
    m.insert("visible".into(), visible.into());
    m.insert("blend".into(), "normal".into());
    m.insert("field".into(), "".into());
    m.insert("anim".into(), anim_pair());
    m
}

/// `_anim_type(tag, direction)`: vMix storyboard animations -> the engine's.
pub fn anim_type(tag: &str, direction: Option<&str>) -> Option<&'static str> {
    let t = tag.to_lowercase();
    let d = direction.unwrap_or("").to_lowercase();
    if t.contains("fade") {
        return Some("fade");
    }
    if t.contains("wipe") || t.contains("reveal") {
        return Some(match d.as_str() {
            "left" => "wipe-left",
            "up" => "wipe-up",
            "down" => "wipe-down",
            _ => "wipe-right",
        });
    }
    if ["slide", "fly", "move", "push"].iter().any(|k| t.contains(k)) {
        return Some(match d.as_str() {
            "left" => "slide-left",
            "right" => "slide-right",
            "down" => "slide-down",
            _ => "slide-up",
        });
    }
    if ["zoom", "scale", "grow"].iter().any(|k| t.contains(k)) {
        return Some("scale");
    }
    if t.contains("pop") || t.contains("bounce") {
        return Some("pop");
    }
    if t.contains("blur") {
        return Some("blur");
    }
    None
}

/// `_ms(value, default)`: '00:00:00.5000000' (TimeSpan) or seconds/milliseconds.
pub fn ms(value: Option<&str>, default: i64) -> i64 {
    let Some(value) = value.filter(|v| !v.is_empty()) else { return default };
    if value.contains(':') {
        let parts: Vec<&str> = value.split(':').collect();
        if parts.len() != 3 {
            return default;
        }
        let h = parts[0].trim().parse::<i64>();
        let m = parts[1].trim().parse::<i64>();
        let s = py_float(parts[2]);
        return match (h, m, s) {
            (Ok(h), Ok(m), Ok(s)) => round_i(((h * 3600 + m * 60) as f64 + s) * 1000.0),
            _ => default,
        };
    }
    match py_float(value) {
        Ok(v) => round_i(if v < 20.0 { v * 1000.0 } else { v }),
        Err(_) => default,
    }
}

fn int_of_float(s: &str) -> Result<i64> {
    let v = py_float(s).map_err(ImportError::Value)?;
    if v.is_nan() {
        return Err(ImportError::Value("cannot convert float NaN to integer".into()));
    }
    if v.is_infinite() {
        return Err(ImportError::Other("cannot convert float infinity to integer".into()));
    }
    Ok(v.trunc() as i64)
}

fn or_attr<'a>(n: Node<'a, '_>, k: &str) -> Option<&'a str> {
    get(n, k).filter(|v| !v.is_empty())
}

struct Gt<'z, 'w> {
    z: zip::ZipArchive<std::fs::File>,
    names: HashSet<String>,
    files: HashMap<String, String>,
    ws: &'w dyn Workspace,
    folder: std::path::PathBuf,
    sub: String,
    used: HashSet<String>,
    taken: HashSet<String>,
    fonts: Vec<String>,
    saved: HashMap<String, String>,
    layers: Vec<Value>,
    by_name: HashMap<String, Vec<usize>>,
    name: &'z str,
}

impl Gt<'_, '_> {
    fn entry(&self, source: Option<&str>) -> Option<String> {
        let source = source.filter(|s| !s.is_empty())?;
        if let Some(f) = self.files.get(source) {
            return Some(f.clone());
        }
        let slash = source.replace('\\', "/");
        let last = slash.rsplit('/').next().unwrap_or("").to_string();
        [source.to_string(), slash.clone(), last].into_iter().find(|c| self.names.contains(c))
    }

    fn picture(&mut self, member: &str, label: &str) -> Result<String> {
        if let Some(s) = self.saved.get(member) {
            return Ok(s.clone());
        }
        let fname = common::unique_file(label, &mut self.used, None);
        let mut ext = splitext(member).1.to_lowercase();
        if ![".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg"].contains(&ext.as_str()) {
            ext = ".png".into(); // stored under a GUID name: vMix keeps PNGs
        }
        let mut data = Vec::new();
        self.z
            .by_name(member)
            .map_err(|e| ImportError::Other(e.to_string()))?
            .read_to_end(&mut data)
            .map_err(|e| ImportError::Other(e.to_string()))?;
        std::fs::write(self.folder.join(format!("{fname}{ext}")), data).map_err(|e| ImportError::Other(e.to_string()))?;
        let rel = format!("assets/{}/{fname}{ext}", self.sub);
        self.saved.insert(member.to_string(), rel.clone());
        Ok(rel)
    }

    fn add(&mut self, layer: Map<String, Value>, vname: &str) {
        self.layers.push(Value::Object(layer));
        self.by_name.entry(vname.to_string()).or_default().push(self.layers.len() - 1);
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(&mut self, container: Node, ox: f64, oy: f64, sx: f64, sy: f64, opacity: f64, visible: bool) -> Result<()> {
        for el in children(container) {
            let t = tag(el);
            if t == "Storyboard" || t.ends_with(".Fill") || t.ends_with(".Stroke") {
                continue;
            }
            let vname = or_attr(el, "Name").map(str::to_string).unwrap_or_else(|| t.clone());
            let xy = nums(get(el, "Location"), 2, 0.0);
            let wh = nums(get(el, "Dimensions"), 2, 0.0);
            let (x, y, w, h) = (xy[0], xy[1], wh[0], wh[1]);
            let op = opacity * py_float(or_attr(el, "Opacity").unwrap_or("1")).map_err(ImportError::Value)?;
            let vis = visible && or_attr(el, "Visibility").unwrap_or("Visible").to_lowercase() == "visible";
            let (ax, ay) = (ox + x * sx, oy + y * sy);
            if let Err(e) = self.one(el, &t, &vname, ax, ay, w, h, sx, sy, op, vis) {
                // one odd object shouldn't lose the rest
                common::log(format!("{}: skipped {} {} ({})", self.name, t, common::py_repr(&vname), e), "warn");
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn one(&mut self, el: Node, t: &str, vname: &str, ax: f64, ay: f64, w: f64, h: f64, sx: f64, sy: f64, op: f64, vis: bool) -> Result<()> {
        if t == "Layer" {
            let Some(inner) = find(el, "Layer.Composition/Composition") else { return Ok(()) };
            let cw = match or_attr(inner, "Width") {
                Some(v) => py_float(v).map_err(ImportError::Value)?,
                None => if w != 0.0 { w } else { 1.0 },
            };
            let ch = match or_attr(inner, "Height") {
                Some(v) => py_float(v).map_err(ImportError::Value)?,
                None => if h != 0.0 { h } else { 1.0 },
            };
            let ksx = if w != 0.0 && cw != 0.0 { w / cw } else { 1.0 };
            let ksy = if h != 0.0 && ch != 0.0 { h / ch } else { 1.0 };
            return self.walk(inner, ax, ay, sx * ksx, sy * ksy, op, vis);
        }
        if SHAPES.contains(&t) {
            let br = brush(el, "Fill");
            let src = self.entry(bitmap(br).filter(|s| !s.is_empty()).or_else(|| get(el, "Source")));
            let layer = if let Some(src) = src {
                let mut layer = base_layer(vname, ax, ay, w * sx, h * sy, op, vis);
                let rel = self.picture(&src, vname)?;
                layer.insert("type".into(), "image".into());
                layer.insert("src".into(), rel.into());
                layer.insert("fit".into(), "fill".into());
                layer.insert("loop".into(), true.into());
                layer
            } else if let Some(b) = br.filter(|b| ["solid", ""].contains(&get(*b, "Type").unwrap_or("Solid").to_lowercase().as_str())) {
                let (col, alpha) = colour(get(b, "Color"));
                if alpha <= 0.0 {
                    return Ok(());
                }
                let mut layer = base_layer(vname, ax, ay, w * sx, h * sy, op * alpha, vis);
                let radius = if t == "Ellipse" {
                    (w * sx).min(h * sy) / 2.0
                } else {
                    let r = match or_attr(el, "RadiusX") {
                        Some(v) => py_float(v).map_err(ImportError::Value)?,
                        None => 0.0,
                    };
                    r * sx
                };
                layer.insert("type".into(), "rect".into());
                layer.insert("fill".into(), col.into());
                layer.insert("radius".into(), round_i(radius).into());
                layer.insert("stroke".into(), "#ffffff".into());
                layer.insert("strokeWidth".into(), 0.into());
                layer
            } else {
                return Ok(()); // gradients, video brushes: not carried
            };
            self.add(layer, vname);
        } else if t == "TextBlock" {
            let br = brush(el, "Fill");
            let (col, alpha) = colour(Some(br.and_then(|b| get(b, "Color")).unwrap_or("#FFFFFFFF")).filter(|_| true));
            let (col, alpha) = if br.is_some() && get(br.unwrap(), "Color").is_none() { colour(None) } else { (col, alpha) };
            let size = py_float(or_attr(el, "FontSize").unwrap_or("32")).map_err(ImportError::Value)? * sy;
            let family = or_attr(el, "FontFamily").unwrap_or("Inter").to_string();
            if !self.fonts.contains(&family) {
                self.fonts.push(family.clone());
            }
            let align = or_attr(el, "TextAlignment").or_else(|| or_attr(el, "HorizontalAlignment")).unwrap_or("left").to_lowercase();
            let valign = or_attr(el, "VerticalAlignment").unwrap_or("top").to_lowercase();
            let mut layer = base_layer(vname, ax, ay, w * sx, h * sy, op * alpha, vis);
            let field = field_name(vname, &mut self.taken);
            layer.insert("type".into(), "text".into());
            layer.insert("field".into(), field.into());
            layer.insert("text".into(), get(el, "Text").unwrap_or("").into());
            layer.insert("font".into(), family.into());
            layer.insert("size".into(), fv(round_n(size, 2)));
            layer.insert("color".into(), col.into());
            layer.insert("align".into(), (if ["left", "center", "right"].contains(&align.as_str()) { align.as_str() } else { "left" }).into());
            let va = if valign == "center" {
                "middle"
            } else if ["top", "middle", "bottom"].contains(&valign.as_str()) {
                valign.as_str()
            } else {
                "top"
            };
            layer.insert("valign".into(), va.into());
            layer.insert("tracking".into(), 0.into());
            layer.insert("caps".into(), false.into());
            layer.insert("lineHeight".into(), fv(1.15));
            layer.insert("fit".into(), "shrink".into());
            let fw = or_attr(el, "FontWeight").unwrap_or("").to_lowercase();
            let weight = if ["bold", "semibold", "black", "heavy", "extrabold"].contains(&fw.as_str()) { 700 } else { 400 };
            layer.insert("weight".into(), weight.into());
            let fs = or_attr(el, "FontStyle").unwrap_or("").to_lowercase();
            layer.insert("italic".into(), (fs == "italic" || fs == "oblique").into());
            layer.insert("scroll".into(), 0.into());
            self.add(layer, vname);
        }
        Ok(())
    }
}

/// `import_gtzip(path, workspace, name)`: makes a graphic from a vMix
/// .gtzip. Returns (composition, [font families]).
pub fn import_gtzip(path: &Path, workspace: &dyn Workspace, name: &str) -> Result<(Value, Vec<String>)> {
    let f = std::fs::File::open(path).map_err(|e| ImportError::Other(e.to_string()))?;
    let mut z = zip::ZipArchive::new(f).map_err(|_| ImportError::Other("File is not a zip file".into()))?;
    let names: HashSet<String> = z.file_names().map(str::to_string).collect();
    if !names.contains("document.xml") {
        return Err(ImportError::Value(format!("{name} isn't a vMix title (it has no document.xml)")));
    }
    let read = |z: &mut zip::ZipArchive<std::fs::File>, n: &str| -> Result<Vec<u8>> {
        let mut out = Vec::new();
        z.by_name(n).map_err(|e| ImportError::Other(e.to_string()))?.read_to_end(&mut out).map_err(|e| ImportError::Other(e.to_string()))?;
        Ok(out)
    };
    let doc_text = xml_text(&read(&mut z, "document.xml")?)?;
    let doc = parse(&doc_text)?;
    let mut root = doc.root_element();
    if tag(root) != "Composition" {
        root = find(root, ".//Composition").ok_or_else(|| ImportError::Value(format!("{name} has no title in it")))?;
    }

    // Picture path in document.xml -> zip entry.
    let mut files = HashMap::new();
    if names.contains("resources.xml") {
        let text = xml_text(&read(&mut z, "resources.xml")?)?;
        match roxmltree::Document::parse_with_options(&text, xml::opts()) {
            Ok(res_doc) => {
                for res in xml::iter(res_doc.root_element(), Some("resource")) {
                    let guid = find(res, "source").and_then(|s| get(s, "guid"));
                    if let Some(g) = guid.filter(|g| !g.is_empty() && names.contains(*g)) {
                        files.insert(get(res, "filename").unwrap_or("").to_string(), g.to_string());
                    }
                }
            }
            Err(e) => common::log(format!("{name}: resources.xml unreadable ({e})"), "warn"),
        }
    }

    let width = int_of_float(or_attr(root, "Width").unwrap_or("1920"))?;
    let height = int_of_float(or_attr(root, "Height").unwrap_or("1080"))?;
    let mut comp = blank_comp(name);
    comp.insert("width".into(), width.into());
    comp.insert("height".into(), height.into());
    let (folder_rel, folder) = workspace.unique_asset(name, "");
    std::fs::create_dir_all(&folder).map_err(|e| ImportError::Other(e.to_string()))?;
    let sub = folder_rel["assets/".len()..].to_string();
    let mut gt = Gt {
        z,
        names,
        files,
        ws: workspace,
        folder,
        sub,
        used: HashSet::new(),
        taken: HashSet::new(),
        fonts: vec![],
        saved: HashMap::new(),
        layers: vec![],
        by_name: HashMap::new(),
        name,
    };
    let _ = gt.ws;
    gt.walk(root, 0.0, 0.0, 1.0, 1.0, 1.0, true)?;
    if gt.layers.is_empty() {
        return Err(ImportError::Value(format!("{name} has nothing in it that a graphic can show")));
    }
    auto_animate(&mut gt.layers, width as f64, height as f64);
    for board in xml::iter(root, Some("Storyboard")) {
        let kind = get(board, "Type").unwrap_or("").to_lowercase();
        for anim in xml::iter(board, None) {
            let Some(target) = get(anim, "Object").filter(|t| !t.is_empty()) else { continue };
            let Some(idx) = gt.by_name.get(target).cloned() else { continue };
            let atag = tag(anim);
            for i in idx {
                if kind == "continuous" && atag.to_lowercase().starts_with("rotate") {
                    // Speed: turns a second. Right/Center = clockwise, Left = anticlockwise.
                    let speed = py_float(or_attr(anim, "Speed").unwrap_or("0.1")).map_err(ImportError::Value)?;
                    let sign = if or_attr(anim, "Direction").unwrap_or("Left").to_lowercase() == "left" { -1.0 } else { 1.0 };
                    gt.layers[i]["spin"] = fv(round_n(sign * speed.abs(), 4));
                } else if kind == "transitionin" || kind == "transitionout" {
                    let Some(t) = anim_type(&atag, get(anim, "Direction")) else { continue };
                    let slot = if kind == "transitionin" { "in" } else { "out" };
                    let delay = or_attr(anim, "Delay").or_else(|| get(anim, "BeginTime"));
                    gt.layers[i]["anim"][slot] = serde_json::json!({"type": t, "dur": ms(get(anim, "Duration"), 450), "delay": ms(delay, 0)});
                }
            }
        }
    }
    let n_layers = gt.layers.len();
    comp.insert("kind".into(), guess_kind(&gt.layers).into());
    comp.insert("layers".into(), Value::Array(std::mem::take(&mut gt.layers)));
    // (kind goes after layers, as Python adds it last)
    let kind = comp.remove("kind").unwrap();
    comp.insert("kind".into(), kind);
    common::log(format!("Imported vMix title {name}: {n_layers} layers, {} pictures", gt.saved.len()), "info");
    Ok((Value::Object(comp), gt.fonts))
}
