//! Port of apps/gfxengine/gfxengine/psdimport.py: Photoshop files to
//! compositions (on the pure-Rust reader in [`crate::psd`], not psd-tools).
//!
//! Each layer becomes a layer of the graphic: text layers stay text (same
//! font, size, colour, tracking and alignment, editable from Control), every
//! other layer becomes a PNG of its pixels (with its layer effects) at its
//! place on the canvas. Groups are flattened, keeping their visibility and
//! opacity, and the layers of a group become a Composer group (picked and
//! moved together). Layers named like "Layer 3" or "Rectangle 5 copy" are
//! fixed; others ("TEAM LEFT", "SPONSOR") are fields that can be changed from
//! Control.

use crate::common::{self, field_name, fv, py_repr, round_i, round_n};
use crate::psd::composite::Renderer;
use crate::psd::engine::EVal;
use crate::psd::tree::Tree;
use crate::psd::{self, Psd};
use crate::project::{anim_pair, basename, blank_comp, new_id, splitext, tidy_groups, Workspace};
use crate::{ImportError, Result};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

pub use crate::common::{auto_animate, guess_kind};

fn generic() -> &'static regex::Regex {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        regex::Regex::new(
            r"(?i)^(layer|rectangle|ellipse|line|shape|group|polygon|path|vector|background|bg|color fill|gradient fill|pattern fill|brightness|levels|curves|hue|vibrance|exposure|copy)\b",
        )
        .unwrap()
    })
}

/// `GENERIC.match(name)`.
pub fn is_generic(name: &str) -> bool {
    generic().is_match(name)
}

/// `BLENDS`: psd-tools blend mode name -> CSS.
pub fn blend_css(name: &str) -> &'static str {
    match name {
        "multiply" => "multiply",
        "screen" => "screen",
        "overlay" => "overlay",
        "darken" => "darken",
        "lighten" => "lighten",
        "color_dodge" => "color-dodge",
        "color_burn" => "color-burn",
        "hard_light" => "hard-light",
        "soft_light" => "soft-light",
        "difference" => "difference",
        "exclusion" => "exclusion",
        "hue" => "hue",
        "saturation" => "saturation",
        "color" => "color",
        "luminosity" => "luminosity",
        "linear_dodge" => "plus-lighter",
        _ => "normal",
    }
}

/// `_hex(values)`: Photoshop colour [a, r, g, b] (0..1) -> "#rrggbb".
pub fn hex(values: &[f64]) -> String {
    if values.is_empty() {
        return "#ffffff".into();
    }
    let rgb = if values.len() == 4 { &values[1..4] } else { &values[..values.len().min(3)] };
    let mut s = String::from("#");
    for v in rgb {
        s.push_str(&format!("{:02x}", round_i(v * 255.0).clamp(0, 255)));
    }
    s
}

/// Python's `KeyError` text for a missing key.
fn key_err(k: &str) -> String {
    format!("'{k}'")
}

fn get<'a>(v: &'a EVal, k: &str) -> std::result::Result<&'a EVal, String> {
    v.get(k).ok_or_else(|| key_err(k))
}

fn idx(v: &EVal, i: usize) -> std::result::Result<&EVal, String> {
    v.idx(i).ok_or_else(|| "list index out of range".to_string())
}

/// `_text_layer(layer, fonts, taken)`.
pub fn text_layer(psd: &Psd, tree: &Tree, i: usize, fonts: &mut HashSet<String>, taken: &mut HashSet<String>) -> std::result::Result<Map<String, Value>, String> {
    let rec = tree.record(psd, i);
    let blk = psd.block(rec, b"TySh").ok_or("Layer does not have type data")?;
    let (transform, tdesc) = psd::type_tool(blk)?;
    let engine_data = match tdesc.get("EngineData") {
        Some(psd::descriptor::DVal::Raw(b)) => psd::engine::parse(b).unwrap_or(EVal::Dict(vec![])),
        _ => EVal::Dict(vec![]),
    };
    let section = |k: &str| match engine_data.get(k) {
        Some(d @ EVal::Dict(_)) => d.clone(),
        _ => EVal::Dict(vec![]),
    };
    let engine = section("EngineDict");
    let resources = section("ResourceDict");
    let run = get(get(idx(get(get(&engine, "StyleRun")?, "RunArray")?, 0)?, "StyleSheet")?, "StyleSheetData")?;
    let para = get(get(idx(get(get(&engine, "ParagraphRun")?, "RunArray")?, 0)?, "ParagraphSheet")?, "Properties")?;
    let empty = EVal::List(vec![]);
    let font_set = resources.get("FontSet").unwrap_or(&empty);
    let mut font = "Inter".to_string();
    if let Some(f) = run.get("Font") {
        let fi = f.int().ok_or("'<' not supported")?;
        if fi < font_set.len() as i64 {
            let entry = font_set.idx(fi.max(0) as usize).ok_or("list index out of range")?;
            let raw = get(entry, "Name")?;
            let s = match raw {
                EVal::Str(s) | EVal::Name(s) | EVal::Tag(s) => s.clone(),
                EVal::Int(v) => v.to_string(),
                EVal::Float(v) => scc_core::pyjson::dumps(&fv(*v)),
                EVal::Bool(b) => if *b { "True".into() } else { "False".into() },
                _ => String::new(),
            };
            font = s.trim_matches(|c| c == '\0' || c == '\'' || c == '"' || c == ' ').to_string();
        }
    }
    let [xx, xy, _yx, _yy, tx, ty] = transform;
    let mut scale = (xx * xx + xy * xy).powf(0.5);
    if scale == 0.0 {
        scale = 1.0;
    }
    let size = run.get("FontSize").map(|v| v.float().unwrap_or(24.0)).unwrap_or(24.0) * scale;
    let auto = run.get("AutoLeading").map(|v| v.truthy()).unwrap_or(true);
    let leading = if !auto { run.get("Leading").and_then(|v| v.float()).unwrap_or(0.0) * scale } else { 0.0 };
    let line_height = if leading != 0.0 && size != 0.0 { round_n(leading / size, 3) } else { 1.2 };
    let raw_text = match tdesc.get("Txt ") {
        Some(psd::descriptor::DVal::Text(s)) => s.trim_end_matches('\0').to_string(),
        _ => String::new(),
    };
    let text = raw_text.replace('\r', "\n").trim_end_matches('\n').to_string();
    let values: Vec<f64> = run
        .get("FillColor")
        .and_then(|c| c.get("Values"))
        .map(|v| match v {
            EVal::List(l) => l.iter().map(|x| x.float().unwrap_or(0.0)).collect(),
            _ => vec![],
        })
        .unwrap_or_default();
    let color = hex(&values);
    let align = match para.get("Justification").map(|v| v.int().unwrap_or(0)).unwrap_or(0) {
        1 => "right",
        2 => "center",
        _ => "left",
    };
    let caps = run.get("FontCaps").map(|v| v.int().unwrap_or(0)).unwrap_or(0) == 2;
    let tracking = run.get("Tracking").and_then(|v| v.float()).unwrap_or(0.0);
    let (left, _top, right, _bottom) = rec.rect.bbox();
    let (left, right) = (left as f64, right as f64);
    let lines = std::cmp::max(1, text.matches('\n').count() + 1) as f64;
    let box_h = size * line_height * lines;
    let y = ty - size * 0.86;
    let width = (right - left).max(10.0);
    let (x, w) = match align {
        "left" => (left.min(tx), width * 1.3 + size),
        "right" => {
            let w = width * 1.3 + size;
            (right.max(tx) - w, w)
        }
        _ => {
            let w = width * 1.3 + size;
            ((left + right) / 2.0 - w / 2.0, w)
        }
    };
    fonts.insert(font.clone());
    let name = psd.name(rec);
    let mut m = Map::new();
    m.insert("id".into(), new_id("l").into());
    m.insert("name".into(), name.clone().into());
    m.insert("type".into(), "text".into());
    m.insert("x".into(), round_i(x).into());
    m.insert("y".into(), round_i(y).into());
    m.insert("w".into(), round_i(w).into());
    m.insert("h".into(), round_i(box_h + size * 0.2).into());
    m.insert("opacity".into(), 1.into());
    m.insert("rotation".into(), 0.into());
    m.insert("visible".into(), true.into());
    m.insert("blend".into(), "normal".into());
    m.insert("field".into(), field_name(&name, taken).into());
    m.insert("anim".into(), anim_pair());
    m.insert("text".into(), text.into());
    m.insert("font".into(), font.into());
    m.insert("size".into(), fv(round_n(size, 2)));
    m.insert("color".into(), color.into());
    m.insert("align".into(), align.into());
    m.insert("valign".into(), "top".into());
    m.insert("tracking".into(), fv(tracking));
    m.insert("caps".into(), caps.into());
    m.insert("lineHeight".into(), fv(line_height));
    m.insert("fit".into(), "shrink".into());
    m.insert("weight".into(), 400.into());
    m.insert("italic".into(), false.into());
    m.insert("scroll".into(), 0.into());
    Ok(m)
}

fn image_layer(name: &str, x: i64, y: i64, w: usize, h: usize, opacity: f64, visible: bool, blend: &str, field: String, src: String) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".into(), new_id("l").into());
    m.insert("name".into(), name.into());
    m.insert("type".into(), "image".into());
    m.insert("x".into(), x.into());
    m.insert("y".into(), y.into());
    m.insert("w".into(), w.into());
    m.insert("h".into(), h.into());
    m.insert("opacity".into(), fv(round_n(opacity, 3)));
    m.insert("rotation".into(), 0.into());
    m.insert("visible".into(), visible.into());
    m.insert("blend".into(), blend.into());
    m.insert("field".into(), field.into());
    m.insert("anim".into(), anim_pair());
    m.insert("src".into(), src.into());
    m.insert("fit".into(), "fill".into());
    m.insert("loop".into(), true.into());
    m
}

/// `import_psd(path, workspace, name)`: makes a composition from a PSD (and
/// PNGs for its layers in assets/<name>/). Returns (composition, [fonts it
/// uses], sorted).
pub fn import_psd(path: &Path, workspace: &dyn Workspace, name: &str) -> Result<(Value, Vec<String>)> {
    let psd = Psd::open(path).map_err(ImportError::Other)?;
    let name = if name.is_empty() { splitext(basename(&path.to_string_lossy())).0.to_string() } else { name.to_string() };
    let (width, height) = (psd.width as i64, psd.height as i64);
    let mut comp = blank_comp(&name);
    comp.insert("width".into(), width.into());
    comp.insert("height".into(), height.into());
    let (folder_rel, folder) = workspace.unique_asset(&name, "");
    std::fs::create_dir_all(&folder)?;
    let sub = folder_rel["assets/".len()..].to_string();
    let tree = Tree::build(&psd);
    let mut renderer = Renderer::new(&psd, &tree);
    let mut fonts: HashSet<String> = HashSet::new();
    let mut taken: HashSet<String> = HashSet::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut groups: HashMap<usize, (String, String)> = HashMap::new();
    let mut layers: Vec<Value> = vec![];

    let in_group = |item: &mut Map<String, Value>, parent: Option<usize>, groups: &mut HashMap<usize, (String, String)>| {
        if let Some(p) = parent {
            let g = groups.entry(p).or_insert_with(|| {
                let pname = psd.name(tree.record(&psd, p));
                let pname = if pname.is_empty() { "Group".to_string() } else { pname };
                let gname = common::take_chars(common::strip(&pname), 80);
                (new_id("g"), if gname.is_empty() { "Group".into() } else { gname })
            });
            item.insert("group".into(), g.0.clone().into());
            item.insert("groupName".into(), g.1.clone().into());
        }
    };

    for (i, opacity, visible, parent) in tree.leaves(&psd) {
        let kind = tree.layers[i].kind;
        if ["adjustment", "brightnesscontrast", "curves", "levels", "huesaturation"].contains(&kind) {
            continue;
        }
        if tree.clipping(&psd, i) {
            continue; // composited into the layer it clips to, below
        }
        let lname = psd.name(tree.record(&psd, i));
        let res: std::result::Result<(), String> = (|| {
            if kind == "type" {
                let mut item = text_layer(&psd, &tree, i, &mut fonts, &mut taken)?;
                item.insert("opacity".into(), fv(round_n(opacity, 3)));
                item.insert("visible".into(), visible.into());
                in_group(&mut item, parent, &mut groups);
                layers.push(Value::Object(item));
                return Ok(());
            }
            let (left, top, right, bottom) = tree.bbox(&psd, i);
            if right - left <= 0 || bottom - top <= 0 {
                return Ok(());
            }
            // with layer effects and clipped layers; the layer's own pixels
            // when that can't be drawn (see Renderer::composite_layer)
            let (w, h, spp, pixels) = match renderer.composite_layer(i) {
                Ok(Some((w, h, rgba))) => (w, h, 4, rgba),
                Ok(None) | Err(_) => match renderer.topil(i) {
                    Some(t) => t,
                    None => return Ok(()),
                },
            };
            let fname = common::unique_file(&lname, &mut used, None);
            crate::png_out::save(&folder.join(format!("{fname}.png")), w, h, spp, &pixels).map_err(|e| e.to_string())?;
            let is_gen = is_generic(common::strip(&lname));
            let blend = blend_css(psd::blend_name(&tree.record(&psd, i).blend));
            let field = if is_gen { String::new() } else { field_name(&lname, &mut taken) };
            let mut item = image_layer(&lname, left as i64, top as i64, w, h, opacity, visible, blend, field, format!("assets/{sub}/{fname}.png"));
            in_group(&mut item, parent, &mut groups);
            layers.push(Value::Object(item));
            Ok(())
        })();
        if let Err(e) = res {
            common::log(format!("{name}: skipped layer {} ({e})", py_repr(&lname)), "warn");
        }
    }
    for g in std::mem::take(&mut renderer.gaps) {
        common::log(format!("{name}: {g} (approximated)"), "info");
    }
    if layers.is_empty() {
        // A flat file (no layers): the whole picture as one.
        if let Some(rgba) = flat_image(&psd) {
            crate::png_out::save_rgba(&folder.join("Image.png"), psd.width as usize, psd.height as usize, &rgba)?;
            let mut item = image_layer("Image", 0, 0, psd.width as usize, psd.height as usize, 1.0, true, "normal", String::new(), format!("assets/{sub}/Image.png"));
            item.insert("opacity".into(), 1.into());
            layers.push(Value::Object(item));
        }
    }
    tidy_groups(&mut layers, true);
    auto_animate(&mut layers, width as f64, height as f64);
    let kind = guess_kind(&layers);
    let n = layers.len();
    comp.insert("layers".into(), Value::Array(layers));
    comp.insert("kind".into(), kind.into());
    common::log(format!("Imported {name}: {n} layers"), "info");
    let mut fonts: Vec<String> = fonts.into_iter().collect();
    fonts.sort();
    Ok((Value::Object(comp), fonts))
}

/// `psd.composite()` of a file with no usable layers: the merged image
/// Photoshop saved with it (psd-tools composites the layers when there
/// are some; this uses Photoshop's own composite then).
pub fn flat_image(psd: &Psd) -> Option<Vec<u8>> {
    let planes = psd.merged().ok()?;
    let n = (psd.width * psd.height) as usize;
    if n == 0 || planes.is_empty() {
        return None;
    }
    let gray = psd.color_mode == 1;
    let nc = if gray { 1 } else { 3 };
    let alpha = planes.get(nc).filter(|_| psd.merged_alpha || psd.channels as usize > nc);
    let mut out = vec![0u8; n * 4];
    for p in 0..n {
        for c in 0..3 {
            let v = planes[if gray { 0 } else { c.min(planes.len() - 1) }][p];
            out[p * 4 + c] = (255.0f32 * v).clamp(0.0, 255.0) as u8;
        }
        out[p * 4 + 3] = match alpha {
            Some(a) => (255.0f32 * a[p] + 0.5).floor() as u8,
            None => 255,
        };
    }
    Some(out)
}
