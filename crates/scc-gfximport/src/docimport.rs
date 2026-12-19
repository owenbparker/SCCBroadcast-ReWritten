//! Port of apps/gfxengine/gfxengine/docimport.py: design files to new
//! graphics (Composer's Import button).
//!
//! ```text
//!     .psd .psb        Photoshop: layers, text kept as text (see psdimport)
//!     .ora             OpenRaster (Krita, MyPaint, Pinta...): its layers as pictures
//!     .gtzip           vMix GT title: pictures, text as fields, spins (see gtimport)
//!     .fig             Figma (File > Save local copy): a graphic per frame (see figimport)
//!     .png .jpg ...    one picture, as a graphic of its own
//!     .afdesign .kra .xcf .procreate .clip ...
//!                      refused, saying how to save a .psd from that app
//! ```

use crate::common::{self, auto_animate, fv, guess_kind, round_i, round_n};
use crate::project::{anim_pair, basename, blank_comp, new_id, splitext, Workspace};
use crate::xml::{self, children, get, tag};
use crate::{ImportError, Result};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

pub const AFFINITY: &str = "To bring in an Affinity file, save it as a Photoshop file first: in Affinity, File > Export > PSD, \
pick the \"PSD (Preserve Editability)\" preset, then import that .psd. Its layers and text come \
across, and text stays editable.";

/// `SAVE_AS_PSD`: extension -> how to bring that app's file in.
pub fn save_as_psd(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".afdesign" | ".afphoto" | ".afpub" | ".af" => AFFINITY,
        ".kra" => "Krita files can't be read directly: in Krita, File > Save As and pick Photoshop (.psd) or OpenRaster (.ora), then import that.",
        ".xcf" => "GIMP files can't be read directly: in GIMP, File > Export As and name it .psd, then import that.",
        ".procreate" => "Procreate files can't be read directly: in Procreate, Share > PSD, then import that.",
        ".clip" => "Clip Studio files can't be read directly: in Clip Studio Paint, File > Save As and pick .psd, then import that.",
        ".ptg" => "ArtRage files can't be read directly: in ArtRage, File > Export Layers to PSD, then import that.",
        ".ai" => "Illustrator files can't be read directly: File > Export > Export As > Photoshop (.psd) with \"Write Layers\" on, then import that.",
        ".sketch" => "Sketch files can't be read directly: export the artboard as PNG or SVG, then import that.",
        _ => return None,
    })
}

pub const SAVE_AS_PSD_EXTS: [&str; 11] = [".afdesign", ".afphoto", ".afpub", ".af", ".kra", ".xcf", ".procreate", ".clip", ".ptg", ".ai", ".sketch"];
pub const LAYERED: [&str; 5] = [".psd", ".psb", ".ora", ".gtzip", ".fig"];
pub const PICTURES: [&str; 8] = [".png", ".jpg", ".jpeg", ".webp", ".gif", ".svg", ".avif", ".bmp"];

/// `BLENDS`: OpenRaster composite-op -> CSS.
pub fn ora_blend(op: &str) -> &'static str {
    match op {
        "svg:multiply" => "multiply",
        "svg:screen" => "screen",
        "svg:overlay" => "overlay",
        "svg:darken" => "darken",
        "svg:lighten" => "lighten",
        "svg:color-dodge" => "color-dodge",
        "svg:color-burn" => "color-burn",
        "svg:hard-light" => "hard-light",
        "svg:soft-light" => "soft-light",
        "svg:difference" => "difference",
        "svg:exclusion" => "exclusion",
        "svg:hue" => "hue",
        "svg:saturation" => "saturation",
        "svg:color" => "color",
        "svg:luminosity" => "luminosity",
        "svg:plus" => "plus-lighter",
        _ => "normal",
    }
}

/// `importable(name)`.
pub fn importable(name: &str) -> bool {
    let n = name.to_lowercase();
    LAYERED.iter().chain(PICTURES.iter()).chain(SAVE_AS_PSD_EXTS.iter()).any(|e| n.ends_with(e))
}

/// What `import_file` gives: `(composition, [fonts])`, or for a Figma file
/// `([compositions], [fonts], [notes on what was left out])`.
#[derive(Debug, Clone)]
pub enum Imported {
    One(Value, Vec<String>),
    Many(Vec<Value>, Vec<String>, Vec<String>),
}

impl Imported {
    /// The compositions made.
    pub fn comps(&self) -> Vec<&Value> {
        match self {
            Imported::One(c, _) => vec![c],
            Imported::Many(c, _, _) => c.iter().collect(),
        }
    }
    pub fn fonts(&self) -> &[String] {
        match self {
            Imported::One(_, f) | Imported::Many(_, f, _) => f,
        }
    }
    pub fn notes(&self) -> &[String] {
        match self {
            Imported::One(..) => &[],
            Imported::Many(_, _, n) => n,
        }
    }
    /// As the Python tuple, in JSON.
    pub fn to_json(&self) -> Value {
        match self {
            Imported::One(c, f) => serde_json::json!([c, f]),
            Imported::Many(c, f, n) => serde_json::json!([c, f, n]),
        }
    }
}

/// `import_file(path, workspace, name)`: makes a graphic from a design file.
pub fn import_file(path: &Path, workspace: &dyn Workspace, name: &str) -> Result<Imported> {
    let lower = name.to_lowercase();
    let ext = splitext(&lower).1.to_string();
    let title = splitext(basename(name)).0.to_string();
    if let Some(msg) = save_as_psd(&ext) {
        return Err(ImportError::Value(msg.into()));
    }
    if ext == ".psd" || ext == ".psb" {
        let (c, f) = crate::psdimport::import_psd(path, workspace, &title)?;
        return Ok(Imported::One(c, f));
    }
    if ext == ".ora" {
        return Ok(Imported::One(import_ora(path, workspace, &title)?, vec![]));
    }
    if ext == ".fig" {
        let (c, f, n) = crate::figimport::import_fig(path, workspace, &title)?;
        return Ok(Imported::Many(c, f, n));
    }
    if ext == ".gtzip" || (ext == ".zip" && crate::gtimport::is_gt(path)) {
        let (c, f) = crate::gtimport::import_gtzip(path, workspace, &title)?;
        return Ok(Imported::One(c, f));
    }
    if PICTURES.contains(&ext.as_str()) {
        return Ok(Imported::One(import_picture(path, workspace, &title, &ext)?, vec![]));
    }
    Err(ImportError::Value(format!(
        "{} can't be imported as a graphic: use a .psd (Photoshop, or saved as Photoshop from Affinity, Krita, GIMP, Procreate ...), .ora, a Figma .fig, a vMix .gtzip or a picture.",
        basename(name)
    )))
}

/// `_layer(name, x, y, w, h, src, opacity, visible, blend)`.
#[allow(clippy::too_many_arguments)]
pub fn layer(name: &str, x: f64, y: f64, w: f64, h: f64, src: &str, opacity: f64, visible: bool, blend: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".into(), new_id("l").into());
    m.insert("name".into(), name.into());
    m.insert("type".into(), "image".into());
    m.insert("x".into(), round_i(x).into());
    m.insert("y".into(), round_i(y).into());
    m.insert("w".into(), round_i(w).into());
    m.insert("h".into(), round_i(h).into());
    m.insert("opacity".into(), opacity_value(opacity));
    m.insert("rotation".into(), 0.into());
    m.insert("visible".into(), visible.into());
    m.insert("blend".into(), blend.into());
    m.insert("field".into(), "".into());
    m.insert("anim".into(), anim_pair());
    m.insert("src".into(), src.into());
    m.insert("fit".into(), "fill".into());
    m.insert("loop".into(), true.into());
    m
}

/// `round(opacity, 3)`: an int stays an int (the default 1), a float a float.
fn opacity_value(op: f64) -> Value {
    fv(round_n(op, 3))
}

fn value_err(s: &str) -> ImportError {
    ImportError::Value(format!("could not convert string to float: {}", common::py_repr(s)))
}

fn py_float(s: &str) -> Result<f64> {
    crate::gtimport::py_float(s).map_err(|_| value_err(s))
}

/// `import_ora(path, workspace, name)`: OpenRaster: a zip of PNGs placed by
/// stack.xml (top layer first).
pub fn import_ora(path: &Path, workspace: &dyn Workspace, name: &str) -> Result<Value> {
    let f = std::fs::File::open(path)?;
    let mut z = zip::ZipArchive::new(f).map_err(|_| ImportError::Other("File is not a zip file".into()))?;
    let mut stack = String::new();
    z.by_name("stack.xml")
        .map_err(|_| ImportError::Other("\"There is no item named 'stack.xml' in the archive\"".into()))?
        .read_to_string(&mut stack)
        .map_err(|e| ImportError::Other(e.to_string()))?;
    let doc = roxmltree::Document::parse_with_options(&stack, xml::opts()).map_err(|e| ImportError::Other(e.to_string()))?;
    let root = doc.root_element();
    let int_attr = |v: Option<&str>, d: i64| -> Result<i64> {
        match v {
            None => Ok(d),
            Some(s) => s.trim().parse::<i64>().map_err(|_| ImportError::Value(format!("invalid literal for int() with base 10: {}", common::py_repr(s)))),
        }
    };
    let width = int_attr(get(root, "w"), 1920)?;
    let height = int_attr(get(root, "h"), 1080)?;
    let mut comp = blank_comp(name);
    comp.insert("width".into(), width.into());
    comp.insert("height".into(), height.into());
    let (folder_rel, folder) = workspace.unique_asset(name, "");
    std::fs::create_dir_all(&folder)?;
    let sub = folder_rel["assets/".len()..].to_string();
    let mut used = HashSet::new();
    let mut layers: Vec<Value> = vec![];

    // walk(): bottom to top
    struct Item<'a, 'i> {
        el: roxmltree::Node<'a, 'i>,
        x: i64,
        y: i64,
        op: f64,
        vis: bool,
    }
    fn walk<'a, 'i>(stack: roxmltree::Node<'a, 'i>, ox: i64, oy: i64, opacity: f64, visible: bool, out: &mut Vec<Item<'a, 'i>>) -> Result<()> {
        let kids: Vec<_> = children(stack).collect();
        for el in kids.into_iter().rev() {
            let op = opacity * py_float(get(el, "opacity").unwrap_or("1"))?;
            let vis = visible && get(el, "visibility").unwrap_or("visible") != "hidden";
            let x = ox + py_float(get(el, "x").unwrap_or("0"))?.trunc() as i64;
            let y = oy + py_float(get(el, "y").unwrap_or("0"))?.trunc() as i64;
            let t = tag(el);
            if t == "stack" {
                walk(el, x, y, op, vis, out)?;
            } else if t == "layer" && get(el, "src").unwrap_or("").to_lowercase().ends_with(".png") {
                out.push(Item { el, x, y, op, vis });
            }
        }
        Ok(())
    }
    let mut items = vec![];
    walk(root, 0, 0, 1.0, true, &mut items)?;
    for it in items {
        let src = get(it.el, "src").unwrap_or("");
        let label = match get(it.el, "name").filter(|s| !s.is_empty()) {
            Some(n) => n.to_string(),
            None => splitext(basename(src)).0.to_string(),
        };
        let res: std::result::Result<bool, String> = (|| {
            let mut data = Vec::new();
            z.by_name(src).map_err(|_| format!("\"There is no item named {} in the archive\"", common::py_repr(src)))?.read_to_end(&mut data).map_err(|e| e.to_string())?;
            let img = crate::pic::Png::decode(&data)?;
            let bx = if img.has_alpha() { img.alpha_bbox() } else { Some((0, 0, img.w, img.h)) };
            let Some(bx) = bx else { return Ok(false) }; // empty
            let cropped = img.crop(bx);
            let fname = common::unique_file(&label, &mut used, None);
            cropped.save(&folder.join(format!("{fname}.png"))).map_err(|e| e.to_string())?;
            let l = layer(
                &label,
                (it.x + bx.0 as i64) as f64,
                (it.y + bx.1 as i64) as f64,
                cropped.w as f64,
                cropped.h as f64,
                &format!("assets/{sub}/{fname}.png"),
                it.op,
                it.vis,
                ora_blend(get(it.el, "composite-op").unwrap_or("")),
            );
            layers.push(Value::Object(l));
            Ok(true)
        })();
        if let Err(e) = res {
            common::log(format!("{name}: skipped layer {} ({e})", common::py_repr(&label)), "warn");
        }
    }
    if layers.is_empty() {
        return Err(ImportError::Value(format!("{name} has no layers with pictures in it")));
    }
    auto_animate(&mut layers, width as f64, height as f64);
    let kind = guess_kind(&layers);
    let n = layers.len();
    comp.insert("layers".into(), Value::Array(layers));
    comp.insert("kind".into(), kind.into());
    common::log(format!("Imported {name}: {n} layers"), "info");
    Ok(Value::Object(comp))
}

/// `media_comp(name, kind, rel, w, h, loop)`: a graphic playing one video or
/// Lottie animation.
pub fn media_comp(name: &str, kind: &str, rel: &str, w: f64, h: f64, looped: bool) -> Value {
    let mut comp = blank_comp(name);
    let (mut w, mut h) = (w, h);
    if w == 0.0 || h == 0.0 {
        w = 1920.0;
        h = 1080.0;
    }
    let mut scale = (1920.0 / w).min(1080.0 / h);
    if scale > 1.0 && (w / h - 16.0 / 9.0).abs() > 0.02 {
        scale = 1.0;
    }
    let (w, h) = (w * scale, h * scale);
    let mut l = layer(name, (1920.0 - w) / 2.0, (1080.0 - h) / 2.0, w, h, rel, 1.0, true, "normal");
    l.insert("opacity".into(), 1.into());
    l.insert("type".into(), kind.into());
    l.insert("fit".into(), "contain".into());
    l.insert("loop".into(), looped.into());
    let layers = vec![Value::Object(l)];
    let g = guess_kind(&layers);
    let kind_v = if !looped && g == "board" { "overlay" } else { g };
    comp.insert("layers".into(), Value::Array(layers));
    comp.insert("kind".into(), kind_v.into());
    common::log(format!("Made the graphic {name} from {rel}"), "info");
    Value::Object(comp)
}

/// `import_picture(path, workspace, name, ext)`: one picture as a graphic
/// (the file is moved into the assets).
pub fn import_picture(path: &Path, workspace: &dyn Workspace, name: &str, ext: &str) -> Result<Value> {
    let (rel, dest) = workspace.unique_asset(&format!("{name}{ext}"), "");
    let mut size: Option<(f64, f64)> = None;
    if ext != ".svg" {
        let (w, h) = image::image_dimensions(path).map_err(|_| ImportError::Other(format!("cannot identify image file {}", common::py_repr(&path.to_string_lossy()))))?;
        size = Some((w as f64, h as f64));
    }
    if std::fs::rename(path, &dest).is_err() {
        std::fs::copy(path, &dest)?;
        let _ = std::fs::remove_file(path);
    }
    let mut comp = blank_comp(name);
    let (mut w, mut h) = size.unwrap_or((0.0, 0.0));
    if w == 0.0 || h == 0.0 {
        w = 1920.0;
        h = 1080.0;
    }
    let scale = 1f64.min(1920.0 / w).min(1080.0 / h);
    let (w, h) = (w * scale, h * scale);
    let mut l = layer(name, (1920.0 - w) / 2.0, (1080.0 - h) / 2.0, w, h, &rel, 1.0, true, "normal");
    l.insert("opacity".into(), 1.into());
    l.insert("fit".into(), "contain".into());
    let mut layers = vec![Value::Object(l)];
    auto_animate(&mut layers, 1920.0, 1080.0);
    let kind = guess_kind(&layers);
    comp.insert("layers".into(), Value::Array(layers));
    comp.insert("kind".into(), kind.into());
    common::log(format!("Imported {name} as a graphic"), "info");
    Ok(Value::Object(comp))
}
