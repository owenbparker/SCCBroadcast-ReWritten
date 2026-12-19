//! Port of apps/hudbuilder/hudbuilder/figimport.py: Figma files (.fig) as HUD
//! layers. (Not the GFX Engine's figimport: HUD Builder keeps rectangles and
//! ellipses as shape layers with their colour or gradient; it reads the file
//! with the same kiwi decoder, `scc_gfximport::figkiwi`.)
//!
//! Each frame on the page becomes a group of layers; text stays text,
//! pictures are saved cut to their frame (crop, fit, rounded corners), and
//! vector shapes are saved as SVG pictures.

use crate::store::{new_id, Store};
use scc_gfximport::common::{round_n, safe_base};
use scc_gfximport::figimport::{apply, b, f, gid, l, m, matrix, mul, path_cmds, read, s, tree, visible, Gid, Mat, IDENTITY};
use scc_gfximport::figkiwi::KVal;
use scc_gfximport::pil::{self, Mask, Rgba};
use scc_gfximport::ImportError;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const CONTAINERS: [&str; 7] = ["FRAME", "GROUP", "SECTION", "SYMBOL", "INSTANCE", "COMPONENT", "COMPONENT_SET"];
const VECTORS: [&str; 6] = ["VECTOR", "STAR", "LINE", "REGULAR_POLYGON", "BOOLEAN_OPERATION", "POLYGON"];
const SHAPES: [&str; 3] = ["RECTANGLE", "ROUNDED_RECTANGLE", "ELLIPSE"];
const WEIGHTS: [(&str, i64); 13] = [
    ("thin", 100), ("hairline", 100), ("extralight", 200), ("ultralight", 200), ("light", 300),
    ("medium", 500), ("semibold", 600), ("demibold", 600), ("extrabold", 800), ("ultrabold", 800),
    ("bold", 700), ("black", 900), ("heavy", 900),
];

fn blend(mode: &str) -> &'static str {
    match mode {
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
        _ => "normal",
    }
}

fn anim_none() -> Value {
    json!({"type": "none", "dur": 400, "delay": 0})
}

fn fv(x: f64) -> Value {
    scc_gfximport::common::fv(x)
}

/// A Python number that remembers whether it's an int.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Num {
    I(i64),
    F(f64),
}

impl Num {
    fn of(v: Option<&KVal>) -> Num {
        match v {
            Some(KVal::Int(i)) => Num::I(*i),
            Some(KVal::Bool(x)) => Num::I(*x as i64),
            Some(KVal::Float(x)) => Num::F(*x),
            _ => Num::I(0),
        }
    }
    /// `x or 0`.
    fn or0(self) -> Num {
        match self {
            Num::F(x) if x == 0.0 => Num::I(0),
            n => n,
        }
    }
    fn f(self) -> f64 {
        match self {
            Num::I(i) => i as f64,
            Num::F(x) => x,
        }
    }
    fn json(self) -> Value {
        match self {
            Num::I(i) => json!(i),
            Num::F(x) => fv(x),
        }
    }
    fn truthy(self) -> bool {
        self.f() != 0.0
    }
}

/// `node.get(k, 0) or 0`.
fn num0(node: &KVal, k: &str) -> Num {
    match node.get(k) {
        Some(v @ (KVal::Int(_) | KVal::Float(_) | KVal::Bool(_))) => Num::of(Some(v)).or0(),
        _ => Num::I(0),
    }
}

/// `_place(m, w, h)`: the HUD box and whether it's mirrored.
fn place(mt: &Mat, w: f64, h: f64) -> (Map<String, Value>, bool) {
    let flip = mt[0] * mt[4] - mt[1] * mt[3] < 0.0;
    let sx = if flip { -1.0 } else { 1.0 };
    let angle = (sx * mt[3]).atan2(sx * mt[0]).to_degrees();
    let (cx, cy) = apply(mt, w / 2.0, h / 2.0);
    let mut p = Map::new();
    p.insert("x".into(), fv(round_n(cx - w / 2.0, 2)));
    p.insert("y".into(), fv(round_n(cy - h / 2.0, 2)));
    p.insert("w".into(), fv(round_n(w, 2)));
    p.insert("h".into(), fv(round_n(h, 2)));
    p.insert("rotation".into(), if angle.abs() > 0.01 { fv(round_n(angle, 2)) } else { json!(0) });
    (p, flip)
}

/// `_hex(color, opacity)`.
pub fn hex(color: Option<&KVal>, opacity: f64) -> String {
    scc_gfximport::figimport::hex(color, opacity)
}

/// `_gradient(p, w, h)`: (first colour, last colour, CSS angle).
fn gradient(p: &KVal, w: f64, h: f64) -> Option<(String, String, Value)> {
    let mut stops: Vec<&KVal> = l(p, "stops").iter().collect();
    stops.sort_by(|a, c| f(a, "position", 0.0).partial_cmp(&f(c, "position", 0.0)).unwrap_or(std::cmp::Ordering::Equal));
    if stops.is_empty() {
        return None;
    }
    let op = f(p, "opacity", 1.0);
    let first = hex(stops[0].get("color"), op);
    let last = hex(stops[stops.len() - 1].get("color"), op);
    let mt = matrix(p.get("transform"));
    let det = mt[0] * mt[4] - mt[1] * mt[3];
    if det.abs() < 1e-9 {
        return Some((first, last, json!(90)));
    }
    let inv = [mt[4] / det, -mt[1] / det, (mt[1] * mt[5] - mt[4] * mt[2]) / det, -mt[3] / det, mt[0] / det, (mt[3] * mt[2] - mt[0] * mt[5]) / det];
    let (x0, y0) = apply(&inv, 0.0, 0.5);
    let (x1, y1) = apply(&inv, 1.0, 0.5);
    let (dx, dy) = ((x1 - x0) * w, (y1 - y0) * h);
    let a = dx.atan2(-dy).to_degrees().rem_euclid(360.0);
    // (Python's % 360 of a float can give 360.0 for a tiny negative angle; rem_euclid too)
    Some((first, last, fv(round_n(a, 1))))
}

/// `_shadow(node)`: the first visible drop shadow as a glow.
fn shadow(node: &KVal) -> Option<Value> {
    for e in l(node, "effects") {
        if s(e, "type") == "DROP_SHADOW" && b(e, "visible", true) {
            let off = m(e, "offset");
            return Some(json!({"color": hex(e.get("color"), 1.0), "blur": fv(round_n(f(e, "radius", 0.0), 2)),
                               "x": fv(round_n(f(off, "x", 0.0), 2)), "y": fv(round_n(f(off, "y", 0.0), 2))}));
        }
    }
    None
}

enum Radius {
    One(Num),
    Four([Num; 4]),
}

impl Radius {
    fn max(&self) -> f64 {
        match self {
            Radius::One(n) => n.f(),
            Radius::Four(r) => r.iter().map(|n| n.f()).fold(f64::NEG_INFINITY, f64::max),
        }
    }
    fn truthy(&self) -> bool {
        match self {
            Radius::One(n) => n.truthy(),
            Radius::Four(r) => {
                // max(radius): the largest (by value; the first of equals)
                let mut best = r[0];
                for x in &r[1..] {
                    if x.f() > best.f() {
                        best = *x;
                    }
                }
                best.truthy()
            }
        }
    }
    fn set(&self, o: &mut Map<String, Value>) {
        match self {
            Radius::Four(r) => {
                o.insert("radii".into(), Value::Array(r.iter().map(|n| n.json()).collect()));
                o.insert("radius".into(), json!(0));
            }
            Radius::One(n) => {
                o.insert("radius".into(), n.json());
            }
        }
    }
}

/// `_radii(node)`.
fn radii(node: &KVal) -> Radius {
    if b(node, "rectangleCornerRadiiIndependent", false) {
        let r = ["TopLeft", "TopRight", "BottomRight", "BottomLeft"].map(|k| num0(node, &format!("rectangle{}CornerRadius", k)));
        // len(set(r)) > 1 (1 == 1.0 in a set)
        if r.iter().any(|x| x.f() != r[0].f()) {
            return Radius::Four(r);
        }
        return Radius::One(r[0]);
    }
    Radius::One(num0(node, "cornerRadius"))
}

/// Python `format(v, "g")`.
pub fn fmt_g(v: f64) -> String {
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    if !v.is_finite() {
        return if v.is_nan() { "nan".into() } else if v > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let e = format!("{:.5e}", v);
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if (-4..6).contains(&exp) {
        let decimals = (5 - exp).max(0) as usize;
        let s = format!("{:.*}", decimals, v);
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        }
    } else {
        let mant = if mant.contains('.') { mant.trim_end_matches('0').trim_end_matches('.') } else { mant };
        format!("{}e{}{:02}", mant, if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

/// `f"{v:.2f}".rstrip("0").rstrip(".")`.
fn n2(v: f64) -> String {
    let s = format!("{:.2}", v);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// `_path(blob, xs, ys)`: SVG path data, the points gathered.
fn path(blob: &[u8], xs: &mut Vec<f64>, ys: &mut Vec<f64>) -> String {
    let mut out = vec![];
    for (c, pts) in path_cmds(blob) {
        if c == 'Z' {
            out.push("Z".to_string());
            continue;
        }
        for (i, p) in pts.iter().enumerate() {
            if i % 2 == 0 {
                xs.push(*p);
            } else {
                ys.push(*p);
            }
        }
        out.push(format!("{}{}", c, pts.iter().map(|v| n2(*v)).collect::<Vec<_>>().join(" ")));
    }
    out.join(" ")
}

type R<T> = Result<T, String>;

struct Import<'a> {
    store: &'a Store,
    hud_id: &'a str,
    name: &'a str,
    images: HashMap<String, Vec<u8>>,
    blobs: Vec<Vec<u8>>,
    nodes: &'a [KVal],
    by_id: HashMap<Gid, &'a KVal>,
    kids: HashMap<Gid, Vec<&'a KVal>>,
    sub: String,
    skipped: usize,
    missing_images: usize,
    masks: usize,
}

impl<'a> Import<'a> {
    fn layer(&self, node: &KVal, place: &Map<String, Value>, opacity: f64, kind: &str, extra: Vec<(&str, Value)>) -> Map<String, Value> {
        let name = match s(node, "name") {
            "" => {
                let mut c = kind.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default()
            }
            n => n.to_string(),
        };
        let mut out = Map::new();
        out.insert("id".into(), json!(new_id("l")));
        out.insert("name".into(), json!(name));
        out.insert("type".into(), json!(kind));
        out.insert("opacity".into(), fv(round_n(opacity, 3)));
        out.insert("visible".into(), json!(true));
        out.insert("blend".into(), json!(blend(s(node, "blendMode"))));
        out.insert("field".into(), json!(""));
        out.insert("anim".into(), json!({"in": anim_none(), "out": anim_none()}));
        for (k, v) in place {
            out.insert(k.clone(), v.clone());
        }
        for (k, v) in extra {
            out.insert(k.to_string(), v);
        }
        out
    }

    /// The layers for one node (and what's in it); `m` = its parent's matrix.
    fn walk(&mut self, node: &'a KVal, mt: &Mat, opacity: f64, out: &mut Vec<Map<String, Value>>, visible: bool, no_transform: bool) {
        let t = s(node, "type");
        if t == "CANVAS" || t == "DOCUMENT" || b(node, "internalOnly", false) {
            return;
        }
        let vis = visible && b(node, "visible", true);
        let op = opacity * f(node, "opacity", 1.0);
        let mm = mul(mt, &if no_transform { IDENTITY } else { matrix(node.get("transform")) });
        let size = m(node, "size");
        let (w, h) = (f(size, "x", 0.0), f(size, "y", 0.0));
        let start = out.len();
        let r = if b(node, "mask", false) {
            self.masks += 1;
            Ok(())
        } else if t == "TEXT" {
            self.text(node, &mm, w, h, op, out)
        } else if VECTORS.contains(&t) {
            self.vector(node, &mm, op, out)
        } else if SHAPES.contains(&t) || CONTAINERS.contains(&t) {
            self.boxed(node, &mm, w, h, op, out)
        } else {
            Ok(())
        };
        if r.is_err() {
            self.skipped += 1;
        }
        if CONTAINERS.contains(&t) {
            let mut children: Vec<&'a KVal> = self.kids.get(&gid(node.get("guid"))).cloned().unwrap_or_default();
            if children.is_empty() && t == "INSTANCE" {
                // (an instance's layers are its component's)
                let sid = gid(m(node, "symbolData").get("symbolID"));
                if let Some(sym) = self.by_id.get(&sid) {
                    children = self.kids.get(&gid(sym.get("guid"))).cloned().unwrap_or_default();
                }
            }
            for child in children {
                self.walk(child, &mm, op, out, vis, false);
            }
        }
        if !vis {
            for layer in &mut out[start..] {
                layer.insert("visible".into(), json!(false));
            }
        }
    }

    /// `box()`: a rectangle, ellipse or frame: a shape layer per fill, pictures cut to it.
    fn boxed(&mut self, node: &KVal, mt: &Mat, w: f64, h: f64, op: f64, out: &mut Vec<Map<String, Value>>) -> R<()> {
        if w <= 0.0 || h <= 0.0 {
            return Ok(());
        }
        let (pl, flip) = place(mt, w, h);
        let ellipse = s(node, "type") == "ELLIPSE";
        let radius = radii(node);
        let fills = visible(node.get("fillPaints"));
        let strokes = visible(node.get("strokePaints"));
        let sw = num0(node, "strokeWeight");
        let glow = shadow(node);
        let mut made: Vec<Map<String, Value>> = vec![];
        for p in fills {
            let kind = s(p, "type");
            if kind == "IMAGE" {
                if let Some(src) = self.picture(node, p, w, h, flip, ellipse, &radius)? {
                    made.push(self.layer(node, &pl, op, "image", vec![("src", json!(src)), ("fit", json!("fill")), ("loop", json!(true))]));
                }
                continue;
            }
            let mut extra = Map::new();
            extra.insert("shape".into(), json!(if ellipse { "ellipse" } else { "rect" }));
            extra.insert("stroke".into(), json!("#ffffff"));
            extra.insert("strokeWidth".into(), json!(0));
            radius.set(&mut extra);
            if kind == "SOLID" {
                extra.insert("fill".into(), json!(hex(p.get("color"), f(p, "opacity", 1.0))));
            } else if kind.starts_with("GRADIENT") {
                let Some((a, c, ang)) = gradient(p, w, h) else { continue };
                extra.insert("fill".into(), json!(a));
                extra.insert("fill2".into(), json!(c));
                extra.insert("gradAngle".into(), ang);
            } else {
                continue;
            }
            let ex: Vec<(&str, Value)> = extra.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
            made.push(self.layer(node, &pl, op, "rect", ex));
        }
        if !strokes.is_empty() && sw.f() > 0.0 && s(strokes[strokes.len() - 1], "type") == "SOLID" {
            let last = strokes[strokes.len() - 1];
            let colour = hex(last.get("color"), f(last, "opacity", 1.0));
            if made.last().map(|l| l["type"] == "rect").unwrap_or(false) {
                let l = made.last_mut().unwrap();
                l.insert("stroke".into(), json!(colour));
                l.insert("strokeWidth".into(), sw.json());
            } else {
                let mut ring = Map::new();
                ring.insert("shape".into(), json!(if ellipse { "ellipse" } else { "rect" }));
                ring.insert("fill".into(), json!("transparent"));
                ring.insert("stroke".into(), json!(colour));
                ring.insert("strokeWidth".into(), sw.json());
                radius.set(&mut ring);
                let name = format!("{} outline", if s(node, "name").is_empty() { "Shape" } else { s(node, "name") });
                let mut ex: Vec<(&str, Value)> = vec![("name", json!(name))];
                ex.extend(ring.iter().map(|(k, v)| (k.as_str(), v.clone())));
                made.push(self.layer(node, &pl, op, "rect", ex));
            }
        }
        if let Some(g) = glow {
            for l in &mut made {
                l.insert("glow".into(), g.clone());
            }
        }
        out.extend(made);
        Ok(())
    }

    /// `picture()`: an image fill drawn as it shows in Figma, saved as a PNG; its asset path.
    #[allow(clippy::too_many_arguments)]
    fn picture(&mut self, node: &KVal, paint: &KVal, w: f64, h: f64, flip: bool, ellipse: bool, radius: &Radius) -> R<Option<String>> {
        let data = match m(paint, "image").get("hash") {
            Some(KVal::Bytes(hb)) => {
                let key: String = hb.iter().map(|x| format!("{:02x}", x)).collect();
                self.images.get(&key)
            }
            _ => None,
        };
        let Some(data) = data.filter(|d| !d.is_empty()) else {
            self.missing_images += 1;
            return Ok(None);
        };
        let mut img = pil::open_rgba(data)?;
        let k = (if w != 0.0 { img.w as f64 / w } else { 1.0 }).clamp(1.0, 2.0);
        let ow = ((w * k).round_ties_even() as i64).max(1) as usize;
        let oh = ((h * k).round_ties_even() as i64).max(1) as usize;
        let mode = match paint.get("imageScaleMode") {
            Some(v) => v.as_str().unwrap_or("").to_string(),
            None => "FILL".into(),
        };
        let rot = ((f(paint, "rotation", 0.0) / 90.0).round_ties_even() as i64).rem_euclid(4) as u32;
        if rot != 0 {
            img = img.rotate_cw(rot);
        }
        let rnd = |x: f64| (x.round_ties_even() as i64).max(1) as usize;
        let mut canvas = Rgba::new(ow, oh);
        match mode.as_str() {
            "FIT" => {
                let sc = (ow as f64 / img.w as f64).min(oh as f64 / img.h as f64);
                let fit = img.resize(rnd(img.w as f64 * sc), rnd(img.h as f64 * sc), None)?;
                canvas.paste(&fit, ((ow as i64 - fit.w as i64).div_euclid(2)), ((oh as i64 - fit.h as i64).div_euclid(2)));
            }
            "TILE" => {
                let sc = (if f(paint, "scale", 0.0) != 0.0 { f(paint, "scale", 1.0) } else { 1.0 }) * k;
                let tile = img.resize(rnd(img.w as f64 * sc), rnd(img.h as f64 * sc), None)?;
                let mut ty = 0;
                while ty < oh {
                    let mut tx = 0;
                    while tx < ow {
                        canvas.paste(&tile, tx as i64, ty as i64);
                        tx += tile.w;
                    }
                    ty += tile.h;
                }
            }
            "STRETCH" | "CROP" => {
                let t = matrix(paint.get("transform"));
                let (x0, y0) = apply(&t, 0.0, 0.0);
                let (x1, y1) = apply(&t, 1.0, 1.0);
                let (iw, ih) = (img.w as f64, img.h as f64);
                let bx = [x0.min(x1) * iw, y0.min(y1) * ih, x0.max(x1) * iw, y0.max(y1) * ih];
                canvas = if bx[2] > bx[0] && bx[3] > bx[1] { img.resize(ow, oh, Some(bx))? } else { img.resize(ow, oh, None)? };
            }
            _ => {
                canvas = img.fit(ow, oh)?;
            }
        }
        if flip {
            canvas = canvas.mirror();
        }
        let op = f(paint, "opacity", 1.0);
        if op < 1.0 {
            canvas.scale_alpha(op);
        }
        let r = radius.max();
        if ellipse || radius.truthy() {
            let mut mask = Mask::new(ow, oh);
            if ellipse {
                mask.ellipse(0.0, 0.0, ow as f64 - 1.0, oh as f64 - 1.0);
            } else {
                mask.rounded_rectangle(0.0, 0.0, ow as f64 - 1.0, oh as f64 - 1.0, r * k)?;
            }
            canvas.cut_alpha(&mask);
        }
        let png = canvas.png();
        let stem = safe_base(if s(node, "name").is_empty() { "picture" } else { s(node, "name") });
        let stem = if stem.is_empty() { "picture".to_string() } else { stem };
        let rel = self.store.add_asset(self.hud_id, &format!("{}.png", stem), &png, &self.sub).map_err(|e| e.to_string())?;
        Ok(Some(rel))
    }

    fn text(&mut self, node: &KVal, mt: &Mat, w: f64, h: f64, op: f64, out: &mut Vec<Map<String, Value>>) -> R<()> {
        let chars = s(m(node, "textData"), "characters");
        if chars.trim().is_empty() {
            return Ok(());
        }
        let font = m(node, "fontName");
        let style_raw = s(font, "style");
        let style = style_raw.to_lowercase().replace(' ', "");
        let family = if s(font, "family").is_empty() { "Inter" } else { s(font, "family") };
        let name = if !s(font, "postscript").is_empty() {
            s(font, "postscript").to_string()
        } else if !style_raw.is_empty() {
            format!("{}-{}", family, style_raw.replace(' ', ""))
        } else {
            family.to_string()
        };
        let size = match node.get("fontSize") {
            Some(v) if v.truthy() => v.num().unwrap_or(24.0),
            _ => 24.0,
        };
        let fills: Vec<&KVal> = visible(node.get("fillPaints")).into_iter().filter(|p| s(p, "type") == "SOLID").collect();
        let colour = match fills.last() {
            Some(p) => hex(p.get("color"), f(p, "opacity", 1.0)),
            None => "#ffffff".into(),
        };
        let ls = m(node, "letterSpacing");
        let tracking = if s(ls, "units") == "PERCENT" { f(ls, "value", 0.0) * 10.0 } else { f(ls, "value", 0.0) / size * 1000.0 };
        let lh = m(node, "lineHeight");
        let line_height = match s(lh, "units") {
            "PERCENT" => f(lh, "value", 100.0) / 100.0,
            "PIXELS" => f(lh, "value", size) / size,
            "RAW" => f(lh, "value", 1.2),
            _ => 1.2,
        };
        let (pl, _) = place(mt, w, h);
        let align = match s(node, "textAlignHorizontal") {
            "CENTER" => "center",
            "RIGHT" => "right",
            _ => "left",
        };
        let valign = match s(node, "textAlignVertical") {
            "CENTER" => "middle",
            "BOTTOM" => "bottom",
            _ => "top",
        };
        let weight = WEIGHTS.iter().find(|(k, _)| style.contains(k)).map(|(_, v)| *v).unwrap_or(400);
        let lh_v = if line_height != 0.0 { line_height } else { 1.2 };
        let mut layer = self.layer(node, &pl, op, "text", vec![
            ("text", json!(chars.trim_end_matches('\n'))),
            ("font", json!(name)),
            ("size", size_json(node, size)),
            ("color", json!(colour)),
            ("align", json!(align)),
            ("valign", json!(valign)),
            ("tracking", fv(round_n(tracking, 1))),
            ("caps", json!(s(node, "textCase") == "UPPER")),
            ("lineHeight", fv(round_n(lh_v, 3))),
            ("fit", json!("shrink")),
            ("weight", json!(weight)),
            ("italic", json!(style.contains("italic") || style.contains("oblique"))),
            ("scroll", json!(0)),
        ]);
        if let Some(g) = shadow(node) {
            layer.insert("glow".into(), g);
        }
        out.push(layer);
        Ok(())
    }

    /// `vector()`: a path shape, as an SVG picture of its fill and outline.
    fn vector(&mut self, node: &KVal, mt: &Mat, op: f64, out: &mut Vec<Map<String, Value>>) -> R<()> {
        let fills = visible(node.get("fillPaints"));
        let strokes = visible(node.get("strokePaints"));
        let colour = |paints: &[&KVal]| -> Option<String> {
            for p in paints.iter().rev() {
                let t = s(p, "type");
                if t == "SOLID" {
                    return Some(hex(p.get("color"), f(p, "opacity", 1.0)));
                }
                if t.starts_with("GRADIENT") && !l(p, "stops").is_empty() {
                    return Some(hex(l(p, "stops")[0].get("color"), f(p, "opacity", 1.0)));
                }
            }
            None
        };
        let mut parts = vec![];
        let (mut xs, mut ys) = (vec![], vec![]);
        for (geom, paint) in [(node.get("fillGeometry"), colour(&fills)), (node.get("strokeGeometry"), colour(&strokes))] {
            let Some(paint) = paint else { continue };
            for g in geom.map(|g| g.as_list()).unwrap_or(&[]) {
                let i = match g.get("commandsBlob") {
                    Some(KVal::Int(i)) => *i,
                    _ => continue,
                };
                let idx = if i < 0 { self.blobs.len() as i64 + i } else { i };
                if i >= self.blobs.len() as i64 || idx < 0 {
                    continue;
                }
                let d = path(&self.blobs[idx as usize], &mut xs, &mut ys);
                if !d.is_empty() {
                    let rule = if matches!(s(g, "windingRule"), "ODD" | "EVENODD") { "evenodd" } else { "nonzero" };
                    parts.push(format!("<path d=\"{}\" fill=\"{}\" fill-rule=\"{}\"/>", d, paint, rule));
                }
            }
        }
        if parts.is_empty() {
            if s(node, "type") != "BOOLEAN_OPERATION" {
                self.skipped += 1;
            }
            return Ok(());
        }
        if xs.is_empty() || ys.is_empty() {
            return Err("min() arg is an empty sequence".into());
        }
        let min = |v: &[f64]| v.iter().cloned().fold(f64::INFINITY, f64::min);
        let max = |v: &[f64]| v.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let (x0, y0, x1, y1) = (min(&xs), min(&ys), max(&xs), max(&ys));
        let (bw, bh) = ((x1 - x0).max(1.0), (y1 - y0).max(1.0));
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"{} {} {} {}\">{}</svg>",
            fmt_g(bw), fmt_g(bh), fmt_g(x0), fmt_g(y0), fmt_g(bw), fmt_g(bh), parts.join("")
        );
        let stem = safe_base(if s(node, "name").is_empty() { "shape" } else { s(node, "name") });
        let stem = if stem.is_empty() { "shape".to_string() } else { stem };
        let src = self.store.add_asset(self.hud_id, &format!("{}.svg", stem), svg.as_bytes(), &self.sub).map_err(|e| e.to_string())?;
        let (pl, _) = place(&mul(mt, &[1.0, 0.0, x0, 0.0, 1.0, y0]), bw, bh);
        let mut layer = self.layer(node, &pl, op, "image", vec![("src", json!(src)), ("fit", json!("fill")), ("loop", json!(true))]);
        if let Some(g) = shadow(node) {
            layer.insert("glow".into(), g);
        }
        out.push(layer);
        Ok(())
    }

    /// `run()`: [(frame name, its width, its layers)], loose layers last.
    fn run(&mut self) -> Vec<(String, f64, Vec<Map<String, Value>>)> {
        let nodes = self.nodes;
        let pages: Vec<&KVal> = nodes.iter().filter(|n| s(n, "type") == "CANVAS" && !b(n, "internalOnly", false)).collect();
        let (mut frames, mut loose): (Vec<&'a KVal>, Vec<&'a KVal>) = (vec![], vec![]);
        for page in pages {
            for top in self.kids.get(&gid(page.get("guid"))).cloned().unwrap_or_default() {
                let t = s(top, "type");
                if matches!(t, "FRAME" | "SYMBOL" | "COMPONENT") && f(m(top, "size"), "x", 0.0) != 0.0 {
                    frames.push(top);
                } else if t == "SECTION" {
                    for c in self.kids.get(&gid(top.get("guid"))).cloned().unwrap_or_default() {
                        if matches!(s(c, "type"), "FRAME" | "SYMBOL" | "COMPONENT") {
                            frames.push(c);
                        }
                    }
                } else {
                    loose.push(top);
                }
            }
        }
        let mut comps = vec![];
        for fr in frames {
            let mut layers = vec![];
            // (the frame at 0,0: its own fill, then what's in it)
            self.walk(fr, &IDENTITY, 1.0, &mut layers, true, true);
            let width = match f(m(fr, "size"), "x", 0.0) {
                x if x != 0.0 => x,
                _ => 1920.0,
            };
            let name = if s(fr, "name").is_empty() { self.name.to_string() } else { s(fr, "name").to_string() };
            comps.push((name, width, layers));
        }
        if !loose.is_empty() {
            let mut layers = vec![];
            for n in loose {
                self.walk(n, &IDENTITY, 1.0, &mut layers, true, false);
            }
            if !layers.is_empty() {
                let num = |l: &Map<String, Value>, k: &str| l.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                let left = layers.iter().map(|l| num(l, "x")).fold(f64::INFINITY, f64::min);
                let top = layers.iter().map(|l| num(l, "y")).fold(f64::INFINITY, f64::min);
                for l in &mut layers {
                    let (x, y) = (num(l, "x") - left, num(l, "y") - top);
                    l.insert("x".into(), fv(x));
                    l.insert("y".into(), fv(y));
                }
                let width = layers.iter().map(|l| num(l, "x") + num(l, "w")).fold(f64::NEG_INFINITY, f64::max);
                let width = if width == 0.0 { 1920.0 } else { width };
                comps.push((self.name.to_string(), width.max(1920.0), layers));
            }
        }
        comps
    }
}

/// `round(size, 2)` of `node.get("fontSize") or 24` (an int stays an int).
fn size_json(node: &KVal, size: f64) -> Value {
    match node.get("fontSize") {
        Some(KVal::Int(i)) if *i != 0 => json!(i),
        Some(KVal::Bool(true)) => json!(1),
        Some(v) if v.truthy() => fv(round_n(size, 2)),
        _ => json!(24),
    }
}

/// A Figma frame's layers: (name, width, layers).
pub type Comp = (String, f64, Vec<Value>);

/// `import_fig(store, hud_id, name, blob)`: (comps [(name, width, layers)], notes).
pub fn import_fig(store: &Store, hud_id: &str, name: &str, blob: &[u8]) -> Result<(Vec<Comp>, Vec<String>), ImportError> {
    let (msg, images) = read(blob)?;
    let blobs: Vec<Vec<u8>> = l(&msg, "blobs")
        .iter()
        .map(|x| match x.get("bytes") {
            Some(KVal::Bytes(b)) => b.clone(),
            _ => vec![],
        })
        .collect();
    let nodes = l(&msg, "nodeChanges");
    let mut by_id = HashMap::new();
    for n in nodes {
        by_id.insert(gid(n.get("guid")), n);
    }
    let sub = store.unique_folder(hud_id, name).map_err(|e| ImportError::Value(e.to_string()))?;
    let mut job = Import { store, hud_id, name, images, blobs, nodes, by_id, kids: tree(nodes), sub, skipped: 0, missing_images: 0, masks: 0 };
    let comps = job.run();
    let mut notes = vec![];
    let pl = |n: usize| if n != 1 { "s" } else { "" };
    if job.missing_images > 0 {
        notes.push(format!("{} picture{} weren't in the file", job.missing_images, pl(job.missing_images)));
    }
    if job.masks > 0 {
        notes.push(format!("{} mask{} left out (export masked parts as pictures)", job.masks, pl(job.masks)));
    }
    if job.skipped > 0 {
        notes.push(format!("{} layer{} couldn't be read and were left out", job.skipped, pl(job.skipped)));
    }
    let comps = comps.into_iter().map(|(n, w, ls)| (n, w, ls.into_iter().map(Value::Object).collect())).collect();
    Ok((comps, notes))
}

#[cfg(test)]
mod tests {
    use super::fmt_g;

    #[test]
    fn python_g() {
        for (v, want) in [(100.0, "100"), (80.0, "80"), (0.5, "0.5"), (1234567.0, "1.23457e+06"), (0.0001, "0.0001"), (0.00001234, "1.234e-05"),
                          (-3.25, "-3.25"), (123456.0, "123456"), (999999.5, "1e+06"), (33.333333333, "33.3333"), (1.0, "1")] {
            assert_eq!(fmt_g(v), want, "{}", v);
        }
    }
}
