//! Port of apps/lolhud/lolhud/psd_import.py: turns a Photoshop HUD design
//! into a HUD profile, with scc-gfximport's PSD reader (no psd-tools).
//!
//! Layers are matched by name (case doesn't matter), so a designer can build
//! any look and the HUD keeps working:
//!
//! ```text
//! Text layers named after a live field   KILLS LEFT, GOLD RIGHT, TIMER, ...
//!                                        become live text in the layer's
//!                                        font, size, colour and alignment.
//! TEAM LEFT / TEAM RIGHT                 filled with the team colour
//! TEAM LOGO LEFT / LOGO LEFT             where the team logo goes
//! BO3 1 LEFT, BO3 2 LEFT ... (+ WIN)     series pips
//! LINES                                  artwork tinted in the team colours
//! GOLD DIFF LEFT / RIGHT                 where the gold-lead tab hangs
//! OBJECTIVE TIMERS                       top-left corner of the timers
//! DRAGONS ICON LEFT, HERALDS ICON LEFT,  objective icons that hide with
//! GRUBS ICON LEFT                        their counter
//! ```
//!
//! Everything else is artwork, flattened into as few images as possible.
//! Fonts aren't stored in a PSD, so they're looked up in the system's fonts
//! (and the app's own); any that can't be found are listed so they can be
//! uploaded.
//!
//! One difference from the Python: psd-tools' `psd.composite(layer_filter)`
//! (a run of artwork flattened with Photoshop's blend modes and group
//! opacity) isn't in the Rust PSD reader, so each run is laid down layer by
//! layer (each with its effects and clipped layers), the way the Python does
//! when psd-tools can't render an effect (`flat_layers`).

use crate::config::Dirs;
use crate::profiles;
use crate::py::{fnum, round0, round_n};
use regex::Regex;
use scc_gfximport::psd::composite::Renderer;
use scc_gfximport::psd::descriptor::DVal;
use scc_gfximport::psd::engine::{self, EVal};
use scc_gfximport::psd::tree::Tree;
use scc_gfximport::psd::{self, Psd};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const ALIASES: [(&str, &str); 10] = [
    ("TOWERS", "TURRETS"),
    ("TOWER", "TURRETS"),
    ("GRUBS", "VOID GRUB"),
    ("VOID GRUBS", "VOID GRUB"),
    ("TRICODE", "TRI-CODE"),
    ("DRAGON", "DRAGONS"),
    ("HERALD", "HERALDS"),
    ("BARON", "BARONS"),
    ("GAME TIME", "TIMER"),
    ("CLOCK", "TIMER"),
];
pub const OBJECTIVE_OF: [(&str, &str); 3] = [("DRAGONS", "dragons"), ("HERALDS", "heralds"), ("VOID GRUB", "grubs")];
pub const IMPORTANT: [&str; 9] =
    ["KILLS LEFT", "KILLS RIGHT", "GOLD LEFT", "GOLD RIGHT", "TURRETS LEFT", "TURRETS RIGHT", "TIMER", "TRI-CODE LEFT", "TRI-CODE RIGHT"];

fn weight_of(core: &str) -> Option<i64> {
    Some(match core {
        "thin" | "hairline" => 100,
        "extralight" | "ultralight" => 200,
        "light" => 300,
        "regular" | "book" | "normal" | "roman" => 400,
        "medium" => 500,
        "semibold" | "demibold" => 600,
        "bold" => 700,
        "extrabold" | "ultrabold" => 800,
        "black" | "heavy" => 900,
        _ => return None,
    })
}

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

/// `norm(name)`.
pub fn norm(name: &str) -> String {
    static WS: OnceLock<Regex> = OnceLock::new();
    let ws = WS.get_or_init(|| re(r"\s+"));
    ws.replace_all(&name.replace('_', " "), " ").trim().to_uppercase()
}

/// `live_fields()`.
pub fn live_fields(dirs: &Dirs) -> BTreeSet<String> {
    let state = crate::state::build_state(None, &crate::config::defaults(), dirs, Default::default());
    let mut out: BTreeSet<String> = state["fields"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
    out.insert("TIMER".into());
    out
}

/// `field_for(name, fields)`.
pub fn field_for(name: &str, fields: &BTreeSet<String>) -> Option<String> {
    let n = norm(name);
    if fields.contains(&n) {
        return Some(n);
    }
    let mut aliases = ALIASES.to_vec();
    aliases.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
    for (alias, real) in aliases {
        if n == alias || n.starts_with(&format!("{} ", alias)) {
            let candidate = format!("{}{}", real, &n[alias.len()..]);
            if fields.contains(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// What a layer's name makes it: (kind, side, extra).
#[derive(Debug, Clone, PartialEq)]
pub enum Extra {
    None,
    Pip(i64, bool),
    Objective(&'static str),
}

/// `role_for(name)`.
pub fn role_for(name: &str) -> Option<(&'static str, Option<String>, Extra)> {
    static RES: OnceLock<[Regex; 5]> = OnceLock::new();
    let r = RES.get_or_init(|| {
        [
            re(r"^(?:TEAM )?LOGO (LEFT|RIGHT)$"),
            re(r"^TEAM(?: PANEL)? (LEFT|RIGHT)$"),
            re(r"^(?:BO\s?\d|PIP|SERIES)\s?(\d) (LEFT|RIGHT)( WIN)?$"),
            re(r"^GOLD DIFF(?:ERENCE)? (LEFT|RIGHT)$"),
            re(r"^(DRAGONS?|HERALDS?|(?:VOID )?GRUBS?) ICON (LEFT|RIGHT)$"),
        ]
    });
    let n = norm(name);
    if let Some(m) = r[0].captures(&n) {
        return Some(("logo", Some(m[1].to_lowercase()), Extra::None));
    }
    if let Some(m) = r[1].captures(&n) {
        return Some(("team-panel", Some(m[1].to_lowercase()), Extra::None));
    }
    if let Some(m) = r[2].captures(&n) {
        let idx: i64 = m[1].chars().filter_map(|c| c.to_digit(10)).fold(0, |a, d| a * 10 + d as i64);
        return Some(("pip", Some(m[2].to_lowercase()), Extra::Pip(idx, m.get(3).is_some())));
    }
    if n == "LINES" || n == "TEAM LINES" {
        return Some(("lines", None, Extra::None));
    }
    if let Some(m) = r[3].captures(&n) {
        return Some(("gold-diff", Some(m[1].to_lowercase()), Extra::None));
    }
    if n == "OBJECTIVE TIMERS" || n == "TIMERS" {
        return Some(("timers", None, Extra::None));
    }
    if let Some(m) = r[4].captures(&n) {
        let kind = &m[1];
        let key = if kind.starts_with("DRAGON") {
            "dragons"
        } else if kind.starts_with("HERALD") {
            "heralds"
        } else {
            "grubs"
        };
        return Some(("objective-icon", Some(m[2].to_lowercase()), Extra::Objective(key)));
    }
    None
}

// --- fonts -------------------------------------------------------------------

/// `split_ps_name(ps)`: "Inter-BoldItalic" -> ("Inter", 700, True).
pub fn split_ps_name(ps: &str) -> (String, i64, bool) {
    let (family, style) = match ps.split_once('-') {
        Some((f, s)) => (f.to_string(), s.to_string()),
        None => (ps.to_string(), String::new()),
    };
    let style_l = style.to_lowercase().replace(' ', "");
    let italic = style_l.contains("italic") || style_l.contains("oblique");
    let core = style_l.replace("italic", "").replace("oblique", "");
    let weight = weight_of(&core).unwrap_or(400);
    // "InterDisplay" style names: put spaces back between words for CSS.
    let family = if family.contains(' ') {
        family
    } else {
        let mut out = String::new();
        let mut prev_lower = false;
        for c in family.chars() {
            if prev_lower && c.is_ascii_uppercase() {
                out.push(' ');
            }
            out.push(c);
            prev_lower = c.is_ascii_lowercase();
        }
        out
    };
    (family, weight, italic)
}

/// `font_dirs()`.
pub fn font_dirs(dirs: &Dirs) -> Vec<PathBuf> {
    let mut out = vec![dirs.web.join("fonts")];
    if cfg!(windows) {
        out.push(PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into())).join("Fonts"));
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            if !local.is_empty() {
                out.push(PathBuf::from(local).join("Microsoft").join("Windows").join("Fonts"));
            }
        }
    } else {
        out.push("/usr/share/fonts".into());
        out.push("/usr/local/share/fonts".into());
        if let Some(home) = std::env::var_os("HOME") {
            out.push(PathBuf::from(home).join(".fonts"));
        }
    }
    out.into_iter().filter(|d| d.is_dir()).collect()
}

fn alnum(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// `ImageFont.truetype(path).getname()`: (family, style) from the font's
/// name table (typographic names first, as FreeType does).
pub fn font_getname(blob: &[u8]) -> Option<(String, String)> {
    let u16be = |at: usize| -> Option<u16> { Some(u16::from_be_bytes([*blob.get(at)?, *blob.get(at + 1)?])) };
    let u32be = |at: usize| -> Option<u32> { Some(u32::from_be_bytes([*blob.get(at)?, *blob.get(at + 1)?, *blob.get(at + 2)?, *blob.get(at + 3)?])) };
    let off = if blob.starts_with(b"ttcf") { u32be(12)? as usize } else { 0 };
    let num = u16be(off + 4)? as usize;
    let mut table = None;
    for i in 0..num {
        let rec = off + 12 + 16 * i;
        if blob.get(rec..rec + 4)? == b"name" {
            table = Some(u32be(rec + 8)? as usize);
        }
    }
    let table = table?;
    let count = u16be(table + 2)? as usize;
    let strings = u16be(table + 4)? as usize;
    // name id -> (preferred?, text)
    let mut found: BTreeMap<u16, (bool, String)> = BTreeMap::new();
    for i in 0..count {
        let rec = table + 6 + 12 * i;
        let (platform, lang, id) = (u16be(rec)?, u16be(rec + 4)?, u16be(rec + 6)?);
        if ![1, 2, 16, 17].contains(&id) {
            continue;
        }
        let (len, o) = (u16be(rec + 8)? as usize, u16be(rec + 10)? as usize);
        let start = (table + strings + o).min(blob.len());
        let end = (table + strings + o + len).min(blob.len());
        let raw = &blob[start..end];
        let text = match platform {
            0 | 3 => char::decode_utf16(raw.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]))).filter_map(|r| r.ok()).collect(),
            1 => raw.iter().map(|&b| b as char).collect::<String>(),
            _ => continue,
        };
        let pref = platform == 3 && lang == 0x409;
        if !text.is_empty() && (!found.contains_key(&id) || (pref && !found[&id].0)) {
            found.insert(id, (pref, text));
        }
    }
    let pick = |a: u16, b: u16| found.get(&a).or_else(|| found.get(&b)).map(|x| x.1.clone());
    Some((pick(16, 1)?, pick(17, 2).unwrap_or_default()))
}

/// `find_font(ps)`: path of a font file for this PostScript name, or None.
pub fn find_font(dirs: &Dirs, ps: &str) -> Option<PathBuf> {
    let want = alnum(ps);
    let family = alnum(&split_ps_name(ps).0);
    let (mut exact, mut by_family) = (None, None);
    for d in font_dirs(dirs) {
        let mut files = Vec::new();
        walk_files(&d, &mut files);
        for path in files {
            let low = path.to_string_lossy().to_lowercase();
            if !(low.ends_with(".ttf") || low.ends_with(".otf")) {
                continue;
            }
            let stem = alnum(&path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
            let Some((fam, style)) = std::fs::read(&path).ok().and_then(|b| font_getname(&b)) else { continue };
            let (f, st) = (alnum(&fam), alnum(&style));
            if format!("{}{}", f, st) == want || stem == want || (f == family && (st.is_empty() || st == "regular") && want == family) {
                return Some(path);
            }
            if exact.is_none() && f == family && !st.is_empty() && want.contains(&st) {
                exact = Some(path.clone());
            }
            if by_family.is_none() && (f == family || stem.starts_with(&family)) {
                by_family = Some(path.clone()); // e.g. a variable font that covers every weight
            }
        }
    }
    exact.or(by_family)
}

// --- reading the PSD -----------------------------------------------------------

/// `_hex(values)`.
pub fn hex(values: &[f64]) -> String {
    if values.len() < 4 {
        return "#ffffff".into();
    }
    let c = |v: f64| round0(v * 255.0).clamp(0, 255);
    format!("#{:02x}{:02x}{:02x}", c(values[1]), c(values[2]), c(values[3]))
}

fn key_err(k: &str) -> String {
    format!("'{}'", k)
}

fn get<'a>(v: &'a EVal, k: &str) -> Result<&'a EVal, String> {
    v.get(k).ok_or_else(|| key_err(k))
}

fn idx(v: &EVal, i: usize) -> Result<&EVal, String> {
    v.idx(i).ok_or_else(|| "list index out of range".to_string())
}

fn eval_str(v: &EVal) -> String {
    match v {
        EVal::Str(s) | EVal::Name(s) | EVal::Tag(s) => s.clone(),
        EVal::Int(i) => i.to_string(),
        EVal::Float(f) => crate::py::fmt_g(*f),
        EVal::Bool(b) => if *b { "True" } else { "False" }.into(),
        _ => String::new(),
    }
}

/// A number as Python leaves it: an int stays an int.
fn num_v(x: f64, is_int: bool, nd: usize) -> Value {
    if is_int {
        json!(x as i64)
    } else {
        fnum(round_n(x, nd))
    }
}

/// `_text_element(layer, field)`: (element, PostScript font name).
fn text_element(psd: &Psd, tree: &Tree, i: usize, field: &str) -> Result<(Map<String, Value>, String), String> {
    let rec = tree.record(psd, i);
    let blk = psd.block(rec, b"TySh").ok_or("Layer does not have type data")?;
    let (transform, tdesc) = psd::type_tool(blk)?;
    let engine_data = match tdesc.get("EngineData") {
        Some(DVal::Raw(b)) => engine::parse(b).unwrap_or(EVal::Dict(vec![])),
        _ => EVal::Dict(vec![]),
    };
    let ed = get(&engine_data, "EngineDict")?;
    let resources = get(&engine_data, "ResourceDict")?;
    let style = get(get(idx(get(get(ed, "StyleRun")?, "RunArray")?, 0)?, "StyleSheet")?, "StyleSheetData")?;
    let para = get(get(idx(get(get(ed, "ParagraphRun")?, "RunArray")?, 0)?, "ParagraphSheet")?, "Properties")?;
    let fonts = get(resources, "FontSet")?;
    let font_i = style.get("Font").map(|f| f.int().unwrap_or(0)).unwrap_or(0);
    let entry = if font_i < 0 { fonts.idx((fonts.len() as i64 + font_i).max(0) as usize) } else { fonts.idx(font_i as usize) };
    let ps = eval_str(get(entry.ok_or("list index out of range")?, "Name")?).trim_matches(|c| c == '\'' || c == '"').to_string();
    let [xx, xy, _, _yy, tx, ty] = transform;
    let mut scale = (xx * xx + xy * xy).sqrt();
    if scale == 0.0 {
        scale = 1.0;
    }
    let size = style.get("FontSize").and_then(EVal::float).unwrap_or(12.0) * scale;
    let (family, mut weight, italic) = split_ps_name(&ps);
    if style.get("FauxBold").map(EVal::truthy).unwrap_or(false) {
        weight = weight.max(700);
    }
    let anchor = match para.get("Justification").and_then(EVal::int).unwrap_or(0) {
        1 => "end",
        2 => "middle",
        _ => "start",
    };
    let shape = get(get(idx(get(get(get(ed, "Rendered")?, "Shapes")?, "Children")?, 0)?, "Cookie")?, "Photoshop")?
        .get("ShapeType")
        .and_then(EVal::int)
        .unwrap_or(0);
    let (left, top, right, _bottom) = tree.bbox(psd, i);
    let (x, x_int, y, y_int) = if shape == 0 {
        // point text: the transform is the anchor on the baseline
        (tx, false, ty, false)
    } else {
        // paragraph text: work from the box
        let (x, xi) = match anchor {
            "start" => (left as f64, true),
            "end" => (right as f64, true),
            _ => ((left + right) as f64 / 2.0, false),
        };
        (x, xi, top as f64 + size * 0.8, false)
    };
    let values: Vec<f64> = style
        .get("FillColor")
        .and_then(|f| f.get("Values"))
        .map(|v| match v {
            EVal::List(l) => l.iter().filter_map(EVal::float).collect(),
            _ => vec![],
        })
        .unwrap_or_default();
    let mut e = Map::new();
    e.insert("type".into(), json!("text"));
    e.insert("field".into(), json!(field));
    e.insert("x".into(), num_v(x, x_int, 2));
    e.insert("y".into(), num_v(y, y_int, 2));
    e.insert("font".into(), json!(family));
    e.insert("weight".into(), json!(weight));
    e.insert("size".into(), fnum(round_n(size, 2)));
    e.insert("anchor".into(), json!(anchor));
    e.insert("color".into(), json!(hex(&values)));
    if italic {
        e.insert("italic".into(), json!(true));
    }
    if style.get("FontCaps").and_then(EVal::int).unwrap_or(0) == 2 {
        e.insert("case".into(), json!("upper"));
    }
    let tracking = style.get("Tracking").and_then(EVal::float).unwrap_or(0.0);
    if tracking != 0.0 {
        e.insert("letterSpacing".into(), fnum(round_n(tracking / 1000.0 * size, 2)));
    }
    let width = (right - left) as f64;
    if field.starts_with("GOLD ") && !field.starts_with("GOLD DIFF") {
        e.insert("maxWidth".into(), fnum(round_n(width * 1.15, 1)));
    } else if field.starts_with("TRI-CODE") {
        e.insert("maxWidth".into(), fnum(round_n((width * 1.6).max(size * 1.8), 1)));
    } else if field.starts_with("TEAM NAME") {
        e.insert("maxWidth".into(), fnum(round_n(width * 2.0, 1)));
    }
    for (prefix, key) in OBJECTIVE_OF {
        if field.starts_with(&format!("{} ", prefix)) {
            e.insert("objective".into(), json!(key));
        }
    }
    Ok((e, ps))
}

/// An RGBA picture.
struct Rgba {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Rgba {
    /// `getbbox()` (by alpha).
    fn bbox(&self) -> Option<(usize, usize, usize, usize)> {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for y in 0..self.h {
            for x in 0..self.w {
                if self.px[(y * self.w + x) * 4 + 3] != 0 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        if x0 == usize::MAX {
            None
        } else {
            Some((x0, y0, x1, y1))
        }
    }
    fn crop(&self, b: (usize, usize, usize, usize)) -> Rgba {
        let (w, h) = (b.2 - b.0, b.3 - b.1);
        let mut px = Vec::with_capacity(w * h * 4);
        for y in b.1..b.3 {
            px.extend_from_slice(&self.px[(y * self.w + b.0) * 4..(y * self.w + b.2) * 4]);
        }
        Rgba { w, h, px }
    }
    /// `Image.alpha_composite(self, layer pasted at (x, y))` (Pillow's integer steps).
    fn alpha_composite_at(&mut self, src: &Rgba, x: i64, y: i64) {
        const PB: u32 = 7;
        let div255 = |a: u32| ((a >> 8) + a) >> 8;
        for sy in 0..src.h {
            let dy = y + sy as i64;
            if dy < 0 || dy >= self.h as i64 {
                continue;
            }
            for sx in 0..src.w {
                let dx = x + sx as i64;
                if dx < 0 || dx >= self.w as i64 {
                    continue;
                }
                let s = &src.px[(sy * src.w + sx) * 4..(sy * src.w + sx) * 4 + 4];
                let di = (dy as usize * self.w + dx as usize) * 4;
                let sa = s[3] as u32;
                if sa == 0 {
                    continue;
                }
                let da = self.px[di + 3] as u32;
                let blend = da * (255 - sa);
                let outa255 = sa * 255 + blend;
                let coef1 = sa * 255 * 255 * (1 << PB) / outa255;
                let coef2 = 255 * (1 << PB) - coef1;
                for c in 0..3 {
                    let tmp = s[c] as u32 * coef1 + self.px[di + c] as u32 * coef2;
                    self.px[di + c] = (div255(tmp + (0x80 << PB)) >> PB) as u8;
                }
                self.px[di + 3] = div255(outa255 + 0x80) as u8;
            }
        }
    }
}

/// `layer_image(layer)`: the layer with its effects (its own pixels when
/// those can't be drawn), RGBA, with where it goes.
fn layer_image(r: &mut Renderer, tree: &Tree, psd: &Psd, i: usize) -> Option<Rgba> {
    match r.composite_layer(i) {
        Ok(Some((w, h, px))) => return Some(Rgba { w, h, px }),
        Ok(None) => return None,
        Err(_) => {}
    }
    let _ = tree;
    let _ = psd;
    let (w, h, spp, data) = r.topil(i)?;
    let mut px = Vec::with_capacity(w * h * 4);
    for p in data.chunks_exact(spp.max(1)) {
        match spp {
            1 => px.extend_from_slice(&[p[0], p[0], p[0], 255]),
            2 => px.extend_from_slice(&[p[0], p[0], p[0], p[1]]),
            3 => px.extend_from_slice(&[p[0], p[1], p[2], 255]),
            _ => px.extend_from_slice(&p[..4]),
        }
    }
    Some(Rgba { w, h, px })
}

fn save_png(path: &Path, img: &Rgba) -> Result<(), String> {
    scc_gfximport::png_out::save_rgba(path, img.w, img.h, &img.px).map_err(|e| e.to_string())
}

/// `import_psd(psd_path, name)`: build a profile from a PSD. Returns the
/// import report.
pub fn import_psd(dirs: &Dirs, psd_path: &Path, name: &str) -> Result<Value, String> {
    let psd = Psd::open(psd_path)?;
    let tree = Tree::build(&psd);
    let mut renderer = Renderer::new(&psd, &tree);
    let fields = live_fields(dirs);
    let pid = profiles::new_id(dirs, name);
    let out_dir = dirs.profiles().join(&pid);
    std::fs::create_dir_all(out_dir.join("fonts")).map_err(|e| e.to_string())?;

    let mut elements: Vec<Value> = Vec::new();
    let mut fonts_used: Vec<(String, BTreeSet<String>)> = Vec::new();
    let mut found: Vec<String> = Vec::new();
    let mut pips: [BTreeMap<i64, (i32, i32, i32, i32)>; 2] = [BTreeMap::new(), BTreeMap::new()];
    let mut anchors: Vec<(String, (f64, bool, f64, bool))> = Vec::new();
    let mut run: Vec<usize> = Vec::new();
    let mut images = 0usize;

    let mut save_image = |img: &Rgba, stem: &str, images: &mut usize| -> Result<String, String> {
        *images += 1;
        let fname = format!("{}-{}.png", stem, images);
        save_png(&out_dir.join(&fname), img)?;
        Ok(fname)
    };

    // Flatten the artwork collected so far into one image.
    let flush = |run: &mut Vec<usize>, renderer: &mut Renderer, elements: &mut Vec<Value>, images: &mut usize,
                 save_image: &mut dyn FnMut(&Rgba, &str, &mut usize) -> Result<String, String>|
     -> Result<(), String> {
        if run.is_empty() {
            return Ok(());
        }
        let mut canvas = Rgba { w: psd.width as usize, h: psd.height as usize, px: vec![0; psd.width as usize * psd.height as usize * 4] };
        for &l in run.iter() {
            if tree.clipping(&psd, l) {
                continue; // (drawn with the layer it clips to)
            }
            let Some(img) = layer_image(renderer, &tree, &psd, l) else { continue };
            let (x, y, _, _) = tree.bbox(&psd, l);
            canvas.alpha_composite_at(&img, x as i64, y as i64);
        }
        run.clear();
        if let Some(b) = canvas.bbox() {
            let src = save_image(&canvas.crop(b), "art", images)?;
            elements.push(json!({"type": "image", "src": src, "x": b.0, "y": b.1, "w": b.2 - b.0, "h": b.3 - b.1}));
        }
        Ok(())
    };

    for (i, _opacity, visible, _parent) in tree.leaves(&psd) {
        let lname = psd.name(tree.record(&psd, i));
        let role = role_for(&lname);
        if let Some(("pip", Some(side), Extra::Pip(index, win))) = &role {
            // pips count even when hidden (WIN variants)
            let s = if side == "left" { 0 } else { 1 };
            if !*win || !pips[s].contains_key(index) {
                pips[s].insert(*index, tree.bbox(&psd, i));
            }
            continue;
        }
        if !visible {
            continue;
        }
        let field = if tree.layers[i].kind == "type" { field_for(&lname, &fields) } else { None };
        if let Some(field) = field {
            flush(&mut run, &mut renderer, &mut elements, &mut images, &mut save_image)?;
            let (e, ps) = text_element(&psd, &tree, i, &field)?;
            let font = e["font"].as_str().unwrap_or("").to_string();
            match fonts_used.iter_mut().find(|(p, _)| *p == ps) {
                Some((_, set)) => {
                    set.insert(font);
                }
                None => fonts_used.push((ps.clone(), [font].into_iter().collect())),
            }
            elements.push(Value::Object(e));
            found.push(field);
            continue;
        }
        let Some((kind, side, extra)) = role else {
            run.push(i);
            continue;
        };
        flush(&mut run, &mut renderer, &mut elements, &mut images, &mut save_image)?;
        let (left, top, right, bottom) = tree.bbox(&psd, i);
        match kind {
            "logo" => elements.push(json!({"type": "logo", "side": side, "x": left, "y": top, "w": right - left, "h": bottom - top})),
            "team-panel" | "lines" | "objective-icon" => {
                if let Some(img) = layer_image(&mut renderer, &tree, &psd, i) {
                    let src = save_image(&img, kind, &mut images)?;
                    let mut e = Map::new();
                    e.insert("type".into(), json!(if kind == "objective-icon" { "image" } else { kind }));
                    e.insert("src".into(), json!(src));
                    e.insert("x".into(), json!(left));
                    e.insert("y".into(), json!(top));
                    e.insert("w".into(), json!(img.w));
                    e.insert("h".into(), json!(img.h));
                    if let (Some(s), "team-panel") = (&side, kind) {
                        e.insert("side".into(), json!(s));
                    }
                    if let Extra::Objective(k) = extra {
                        e.insert("objective".into(), json!(k));
                    }
                    elements.push(Value::Object(e));
                }
            }
            "gold-diff" => anchors.push((format!("gold-diff {}", side.clone().unwrap_or_default()), ((left + right) as f64 / 2.0, false, top as f64, true))),
            "timers" => anchors.push(("timers".into(), (left as f64, true, top as f64, true))),
            _ => {}
        }
        found.push(norm(&lname));
    }
    flush(&mut run, &mut renderer, &mut elements, &mut images, &mut save_image)?;

    // Series pips, in order.
    for (s, side) in ["left", "right"].iter().enumerate() {
        if !pips[s].is_empty() {
            let slots: Vec<Value> = pips[s].values().map(|b| json!([b.0, b.1, b.2 - b.0, b.3 - b.1])).collect();
            elements.push(json!({"type": "pips", "side": side, "slots": slots}));
        }
    }
    // Gold-lead tabs: where the designer put them, else just under the gold.
    for side in ["left", "right"] {
        let at = anchors.iter().find(|(k, _)| *k == format!("gold-diff {}", side)).map(|(_, p)| *p);
        let (x, xi, y, yi) = match at {
            Some(p) => p,
            None => {
                let gold = elements.iter().find(|e| e.get("field").and_then(Value::as_str) == Some(&format!("GOLD {}", side.to_uppercase())));
                let Some(g) = gold else { continue };
                let gx = g["x"].as_f64().unwrap_or(0.0);
                (gx, g["x"].is_i64(), g["y"].as_f64().unwrap_or(0.0) + g["size"].as_f64().unwrap_or(0.0) * 0.3, false)
            }
        };
        elements.push(json!({"type": "gold-diff", "side": side, "x": num_v(x, xi, 1), "y": num_v(y, yi, 1)}));
    }
    let (tx, _, ty, _) = anchors.iter().find(|(k, _)| k == "timers").map(|(_, p)| *p).unwrap_or((4.0, true, 4.0, true));
    elements.push(json!({"type": "timers", "x": tx as i64, "y": ty as i64}));

    // Fonts.
    let mut font_faces = Vec::new();
    let mut missing = Vec::new();
    for (ps, _families) in &fonts_used {
        let (family, weight, italic) = split_ps_name(ps);
        let Some(path) = find_font(dirs, ps) else {
            missing.push(ps.clone());
            continue;
        };
        let fname = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        std::fs::copy(&path, out_dir.join("fonts").join(&fname)).map_err(|e| e.to_string())?;
        let variable = fname.to_lowercase().contains("variable") || fname.contains('[');
        font_faces.push(json!({"family": family, "src": format!("fonts/{}", fname), "ps": ps,
                               "weight": if variable { "100 900".to_string() } else { weight.to_string() },
                               "style": if italic { "italic" } else { "normal" }}));
    }

    let found_set: BTreeSet<String> = found.iter().cloned().collect();
    let mut fonts_sorted: Vec<String> = fonts_used.iter().map(|(p, _)| p.clone()).collect();
    fonts_sorted.sort();
    let report = json!({
        "fields": found_set.iter().collect::<Vec<_>>(),
        "missing_fields": IMPORTANT.iter().filter(|f| !found.iter().any(|x| x == *f)).collect::<Vec<_>>(),
        "pips": {"left": pips[0].len(), "right": pips[1].len()},
        "logos": elements.iter().filter(|e| e["type"] == "logo").map(|e| e["side"].clone()).collect::<Vec<_>>(),
        "fonts": fonts_sorted,
        "missing_fonts": missing,
        "images": images,
    });
    let source = psd_path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    profiles::save(
        dirs,
        &pid,
        &json!({"name": name, "canvas": [psd.width, psd.height], "fonts": font_faces, "elements": elements,
                "missing_fonts": report["missing_fonts"], "import_report": report, "source": source}),
    )
    .map_err(|e| e.to_string())?;
    let mut out = Map::new();
    out.insert("id".into(), json!(pid));
    out.insert("name".into(), json!(name));
    for (k, v) in report.as_object().unwrap() {
        out.insert(k.clone(), v.clone());
    }
    Ok(Value::Object(out))
}

/// Why an import failed: the user's mistake (Python's ValueError, shown as
/// it is) or the reader's (any other exception).
#[derive(Debug)]
pub enum ImportErr {
    Value(String),
    Other(String),
}

/// `import_upload(name, filename, data)`: import a PSD sent from the
/// control panel (bytes).
pub fn import_upload(dirs: &Dirs, name: Option<&str>, filename: &str, data: &[u8]) -> Result<Value, ImportErr> {
    let low = filename.to_lowercase();
    if !(low.ends_with(".psd") || low.ends_with(".psb")) {
        return Err(ImportErr::Value("Choose a Photoshop file (.psd)".into()));
    }
    if let Some(e) = header_error(data) {
        return Err(ImportErr::Value(e));
    }
    let tmp = tempdir().map_err(|e| ImportErr::Other(e.to_string()))?;
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    let path = tmp.join(base);
    let r = (|| {
        std::fs::write(&path, data).map_err(|e| ImportErr::Other(e.to_string()))?;
        let name = match name {
            Some(n) if !n.is_empty() => n.to_string(),
            _ => match base.rfind('.') {
                Some(i) if i > 0 => base[..i].to_string(),
                _ => base.to_string(),
            },
        };
        import_psd(dirs, &path, &name).map_err(ImportErr::Other)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

/// What psd_tools' `FileHeader.read` says of a file that isn't a PSD (its
/// ValueErrors, in its order: the colour mode's converter, then the
/// validators); None when the header is fine.
pub fn header_error(data: &[u8]) -> Option<String> {
    if data.len() < 26 {
        return Some("unpack requires a buffer of 26 bytes".to_string());
    }
    let u16_at = |i: usize| u16::from_be_bytes([data[i], data[i + 1]]) as u32;
    let u32_at = |i: usize| u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
    let mode = u16_at(24);
    if ![0, 1, 2, 3, 4, 7, 8, 9].contains(&mode) {
        return Some(format!("{} is not a valid ColorMode", mode));
    }
    if &data[..4] != b"8BPS" {
        return Some("This is not a PSD or PSB file".into());
    }
    let version = u16_at(4);
    if version != 1 && version != 2 {
        return Some(format!("'version' must be in (1, 2) (got {})", version));
    }
    let _ = u32_at;
    None
}

fn tempdir() -> std::io::Result<PathBuf> {
    use rand::Rng;
    let n: u64 = rand::rng().random();
    let p = std::env::temp_dir().join(format!("lolhud-psd-{:016x}", n));
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

/// `add_font(pid, filename, data)`: add an uploaded font file to an
/// imported profile; clears it from the missing list.
pub fn add_font(dirs: &Dirs, pid: &str, filename: &str, data: &[u8]) -> Result<Value, String> {
    let profile = profiles::load(dirs, pid)?;
    let folder = profiles::folder(dirs, pid);
    let (Some(mut profile), Some(folder)) = (profile.filter(scc_core::pyjson::truthy), folder) else {
        return Err("Fonts can only be added to imported profiles".into());
    };
    if !folder.starts_with(dirs.profiles()) {
        return Err("Fonts can only be added to imported profiles".into());
    }
    static BAD: OnceLock<Regex> = OnceLock::new();
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    let name = BAD.get_or_init(|| re(r"[^A-Za-z0-9._-]")).replace_all(base, "_").to_string();
    let low = name.to_lowercase();
    if ![".ttf", ".otf", ".woff", ".woff2"].iter().any(|e| low.ends_with(e)) {
        return Err("Font must be a .ttf, .otf, .woff or .woff2 file".into());
    }
    let path = folder.join("fonts").join(&name);
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(&path, data).map_err(|e| e.to_string())?;
    // Which missing font is this? Match by name, else take the first missing one.
    let key = match font_getname(data) {
        Some((fam, style)) => alnum(&format!("{}{}", fam, style)),
        None => alnum(match name.rfind('.') {
            Some(i) if i > 0 => &name[..i],
            _ => &name,
        }),
    };
    let mut missing: Vec<Value> = profile.get("missing_fonts").and_then(Value::as_array).cloned().unwrap_or_default();
    let ps_of = |v: &Value| scc_core::pyjson::py_str(v);
    let m = missing
        .iter()
        .find(|ps| {
            let a = alnum(&ps_of(ps));
            a == key || a == key.replace("regular", "")
        })
        .or_else(|| missing.iter().find(|ps| key.contains(&alnum(&split_ps_name(&ps_of(ps)).0))).or(missing.first()))
        .cloned();
    if let Some(m) = &m {
        let ps = ps_of(m);
        let (family, weight, italic) = split_ps_name(&ps);
        let entry = json!({"family": family, "src": format!("fonts/{}", name), "ps": m, "weight": weight.to_string(),
                           "style": if italic { "italic" } else { "normal" }});
        let o = profile.as_object_mut().unwrap();
        match o.get_mut("fonts") {
            Some(Value::Array(a)) => a.push(entry),
            Some(_) => return Err("'dict' object has no attribute 'append'".into()),
            None => {
                o.insert("fonts".into(), json!([entry]));
            }
        }
        if let Some(pos) = missing.iter().position(|x| x == m) {
            missing.remove(pos);
        }
        o.insert("missing_fonts".into(), json!(missing));
        if o.get("import_report").map(scc_core::pyjson::truthy).unwrap_or(false) {
            o.get_mut("import_report").unwrap()["missing_fonts"] = json!(missing);
        }
    }
    profiles::save(dirs, pid, &profile).map_err(|e| e.to_string())?;
    Ok(json!({"matched": m, "missing_fonts": missing}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(data: &Path) -> Dirs {
        Dirs::new(data.to_path_buf(), crate::config::web_dir())
    }

    #[test]
    fn layer_names() {
        let d = tempfile::tempdir().unwrap();
        let fields = live_fields(&dirs(d.path()));
        assert_eq!(field_for("Kills Left", &fields).as_deref(), Some("KILLS LEFT"));
        assert_eq!(field_for("TOWERS RIGHT", &fields).as_deref(), Some("TURRETS RIGHT"));
        assert_eq!(field_for("grubs_left", &fields).as_deref(), Some("VOID GRUB LEFT"));
        assert_eq!(field_for("Background", &fields), None);
        let r = role_for("team logo left").unwrap();
        assert_eq!((r.0, r.1.as_deref()), ("logo", Some("left")));
        let r = role_for("bo3 2 right WIN").unwrap();
        assert_eq!((r.0, r.1.as_deref()), ("pip", Some("right")));
        assert!(matches!(r.2, Extra::Pip(2, true)));
        let r = role_for("TEAM RIGHT").unwrap();
        assert_eq!((r.0, r.1.as_deref()), ("team-panel", Some("right")));
        let r = role_for("Dragons Icon Left").unwrap();
        assert_eq!((r.0, r.1.as_deref()), ("objective-icon", Some("left")));
        assert!(matches!(r.2, Extra::Objective("dragons")));
    }

    #[test]
    fn not_a_psd() {
        assert_eq!(header_error(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0").as_deref(), Some("2054 is not a valid ColorMode"));
        let mut h: Vec<u8> = b"8BPS\0\x01\0\0\0\0\0\0\0\x03\0\0\0\x10\0\0\0\x10\0\x08\0\x03".to_vec();
        assert_eq!(header_error(&h), None);
        h[0] = b'X';
        assert_eq!(header_error(&h).as_deref(), Some("This is not a PSD or PSB file"));
        let d = tempfile::tempdir().unwrap();
        assert!(matches!(import_upload(&dirs(d.path()), None, "x.png", b"x"), Err(ImportErr::Value(_))));
    }

    /// test_import_scc_psd: the SCC 2027 design (apps/lolhud/design) imports
    /// with every field, both pips, Inter Bold kills.
    #[test]
    fn import_scc_psd() {
        let psd = crate::config::web_dir().join("..").join("design").join("lol-hud-SCC27.psd");
        if !psd.exists() {
            eprintln!("(no {}: skipped)", psd.display());
            return;
        }
        let keep = std::env::var_os("LOL_PSD_OUT").map(PathBuf::from);
        let tmp = tempfile::tempdir().unwrap();
        let data = keep.clone().unwrap_or_else(|| tmp.path().to_path_buf());
        let d = dirs(&data);
        let report = import_psd(&d, &psd, "Test SCC").unwrap();
        assert_eq!(report["missing_fields"], serde_json::json!([]));
        assert_eq!(report["pips"], serde_json::json!({"left": 2, "right": 2}));
        let p = profiles::load(&d, report["id"].as_str().unwrap()).unwrap().unwrap();
        let els = p["elements"].as_array().unwrap();
        let kills = els.iter().find(|e| e.get("field") == Some(&serde_json::json!("KILLS LEFT"))).unwrap();
        assert_eq!((kills["font"].as_str(), kills["weight"].as_i64(), kills["anchor"].as_str()), (Some("Inter"), Some(700), Some("middle")));
        assert!((kills["size"].as_f64().unwrap() - 40.0).abs() <= 0.5);
        let tri = els.iter().find(|e| e.get("field") == Some(&serde_json::json!("TRI-CODE LEFT"))).unwrap();
        assert_eq!(tri.get("case").and_then(|c| c.as_str()), Some("upper"));
        assert!(els.iter().any(|e| e["type"] == "team-panel"));
    }
}
