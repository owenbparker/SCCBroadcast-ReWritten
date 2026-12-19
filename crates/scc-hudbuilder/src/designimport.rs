//! Port of apps/hudbuilder/hudbuilder/designimport.py: designs from elsewhere
//! into a HUD: a GFX Engine graphic (.sccgfx, or an "Export HTML" zip), a
//! Photoshop file (.psd / .psb) or a Figma file (.fig).
//!
//! `import_design()` puts the files into the HUD's assets (in a folder named
//! after the design) and returns the layers (and variables) for the editor
//! to add: `{"name", "layers", "vars", "fonts_missing", "linked", "notes"}`.
//! Photoshop files are read with scc_gfximport's PSD reader and psd-tools
//! compositor port.

use crate::store::{self, new_id, Error, Result, Store, ASSET_TYPES, FONT_TYPES, MAX_ASSET};
use crate::{fontnames, log};
use regex::Regex;
use scc_core::pyjson::{self, truthy};
use scc_gfximport::common::{round_i, round_n};
use scc_gfximport::psd::composite::Renderer;
use scc_gfximport::psd::tree::Tree;
use scc_gfximport::psd::Psd;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::sync::OnceLock;

pub const W: f64 = 1920.0;
pub const H: f64 = 1080.0;
pub const BUILTIN_FONTS: [&str; 7] = ["inter", "montserrat", "barlow condensed", "bebas neue", "anton", "permanent marker", "vazirmatn"];
pub const DESIGN_TYPES: [&str; 5] = [".sccgfx", ".psd", ".psb", ".fig", ".zip"];

fn anim_none() -> Value {
    json!({"type": "none", "dur": 400, "delay": 0})
}

/// `is_design(filename)`.
pub fn is_design(filename: &str) -> bool {
    DESIGN_TYPES.contains(&store::split_name(filename).1.to_lowercase().as_str())
}

fn ierr(e: scc_gfximport::ImportError) -> Error {
    match e {
        scc_gfximport::ImportError::Value(m) | scc_gfximport::ImportError::Other(m) => Error::Value(m),
    }
}

/// `import_design(store, hud_id, filename, blob)`.
pub fn import_design(store: &Store, hud_id: &str, filename: &str, blob: &[u8]) -> Result<Value> {
    let ext = store::split_name(filename).1.to_lowercase();
    let stem = store::split_name(if filename.is_empty() { "Design" } else { filename }).0;
    let name = if stem.is_empty() { "Design".to_string() } else { stem };
    match ext.as_str() {
        ".psd" | ".psb" => import_psd(store, hud_id, &name, blob),
        ".fig" => import_figma(store, hud_id, &name, blob),
        ".sccgfx" | ".zip" => import_gfx(store, hud_id, &name, blob),
        _ => Err(Error::Value("Import takes a GFX Engine graphic (.sccgfx), a Photoshop file (.psd) or a Figma file (.fig)".into())),
    }
}

// --- helpers ---
/// `_font_stems(store, hud_id)`: {lower-case name a font is known by: its file's stem}.
fn font_stems(store: &Store, hud_id: &str) -> Result<HashMap<String, String>> {
    let mut out = HashMap::new();
    for rel in store.assets(hud_id)? {
        let (stem, ext) = store::split_name(&rel);
        if !FONT_TYPES.contains(&ext.to_lowercase().as_str()) {
            continue;
        }
        out.insert(stem.to_lowercase(), stem.clone());
        if let Some(p) = store.asset_file(hud_id, &rel["assets/".len()..])? {
            if let Ok(b) = std::fs::read(p) {
                for v in fontnames::names(&b).values() {
                    out.entry(v.to_lowercase()).or_insert_with(|| stem.clone());
                }
            }
        }
    }
    Ok(out)
}

const WEIGHTS: [(&str, i64); 14] = [
    ("thin", 100), ("extralight", 200), ("ultralight", 200), ("light", 300), ("regular", 400), ("book", 400),
    ("medium", 500), ("semibold", 600), ("demibold", 600), ("extrabold", 800), ("ultrabold", 800), ("bold", 700),
    ("black", 900), ("heavy", 900),
];

/// `_builtin(name)`: ("Montserrat", 900) for "Montserrat-Black", a font that comes with HUD Builder.
pub fn builtin(name: &str) -> Option<(String, Option<i64>)> {
    static WS: OnceLock<Regex> = OnceLock::new();
    let low = WS.get_or_init(|| Regex::new(r"[\s_]+").unwrap()).replace_all(&name.to_lowercase(), "").into_owned();
    for fam in BUILTIN_FONTS {
        let key = fam.replace(' ', "");
        let after = low.strip_prefix(&key);
        if low == key || low.starts_with(&format!("{}-", key)) || after.map(|a| WEIGHTS.iter().any(|(w, _)| *w == a)).unwrap_or(false) {
            let rest = low[key.len()..].trim_start_matches('-');
            let weight = WEIGHTS.iter().find(|(k, _)| rest.starts_with(k)).map(|(_, w)| *w);
            let fam_name = fam
                .split(' ')
                .map(|p| {
                    let mut c = p.chars();
                    c.next().map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join(" ");
            return Some((fam_name, weight));
        }
    }
    None
}

fn font_of(l: &Value) -> String {
    match l.get("font") {
        Some(f) if truthy(f) => pyjson::py_str(f),
        _ => String::new(),
    }
}

/// `_missing_fonts(layers, known)`: fonts the text layers use that aren't in
/// the HUD, built in, Adobe Fonts or installed on this PC.
pub fn missing_fonts(layers: &[Value], known: &HashMap<String, String>) -> Vec<String> {
    let mut missing: HashSet<String> = HashSet::new();
    for l in layers {
        let f = font_of(l);
        if l.get("type").and_then(Value::as_str) == Some("text") && !f.is_empty() && !known.contains_key(&f.to_lowercase()) && !BUILTIN_FONTS.contains(&f.to_lowercase().as_str()) {
            missing.insert(f);
        }
    }
    if !missing.is_empty() {
        let fonts = crate::app::adobe_fonts();
        if !fonts.is_empty() {
            let have = scc_gfximport::adobefonts::known_names(&fonts);
            missing.retain(|f| !have.contains(&scc_gfximport::adobefonts::norm(f)));
        }
    }
    if !missing.is_empty() {
        let fonts = crate::app::system_fonts();
        if !fonts.is_empty() {
            let have = scc_gfximport::sysfonts::known_names(&fonts);
            missing.retain(|f| !have.contains(&f.to_lowercase()));
        }
    }
    let mut out: Vec<String> = missing.into_iter().collect();
    out.sort();
    out
}

/// `_match_fonts(layers, known)`.
pub fn match_fonts(layers: &mut [Value], known: &HashMap<String, String>) {
    for l in layers.iter_mut() {
        let f = font_of(l);
        if l.get("type").and_then(Value::as_str) != Some("text") || f.is_empty() {
            continue;
        }
        if let Some(k) = known.get(&f.to_lowercase()) {
            l["font"] = json!(k);
        } else if !BUILTIN_FONTS.contains(&f.to_lowercase().as_str()) {
            if let Some((fam, weight)) = builtin(&f) {
                l["font"] = json!(fam);
                if let Some(w) = weight {
                    l["weight"] = json!(w);
                }
            }
        }
    }
}

fn is_num(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::Bool(b)) => Some(*b as i64 as f64),
        _ => None,
    }
}

/// `_scale(layers, k)`: a design made at another size, to 1920x1080.
pub fn scale(layers: &mut [Value], k: f64) {
    if (k - 1.0).abs() < 0.001 {
        return;
    }
    for l in layers.iter_mut() {
        let Some(o) = l.as_object_mut() else { continue };
        for key in ["x", "y", "w", "h"] {
            if let Some(v) = is_num(o.get(key)) {
                o.insert(key.into(), json!(round_i(v * k)));
            }
        }
        for key in ["size", "radius", "strokeWidth", "skew"] {
            if let Some(v) = is_num(o.get(key)) {
                o.insert(key.into(), fv(round_n(v * k, 2)));
            }
        }
        if let Some(Value::Array(r)) = o.get("radii") {
            let r: Vec<Value> = r.iter().map(|x| fv(round_n(if truthy(x) { x.as_f64().unwrap_or(0.0) } else { 0.0 } * k, 2))).collect();
            o.insert("radii".into(), Value::Array(r));
        }
        if let Some(Value::Object(g)) = o.get("glow") {
            let mut g = g.clone();
            for key in ["blur", "x", "y"] {
                let v = g.get(key).filter(|v| truthy(v)).and_then(Value::as_f64).unwrap_or(0.0);
                g.insert(key.into(), fv(round_n(v * k, 2)));
            }
            o.insert("glow".into(), Value::Object(g));
        }
    }
}

fn fv(x: f64) -> Value {
    scc_gfximport::common::fv(x)
}

/// `_group(layers, name)`: more than one layer: one group.
pub fn group(mut layers: Vec<Value>, name: &str) -> Vec<Value> {
    if layers.len() > 1 {
        let g = new_id("g");
        for l in &mut layers {
            l["group"] = json!(g);
            l["groupName"] = json!(name);
        }
    }
    layers
}

/// `_replace(value, mapping)`: every string that's a key of mapping, replaced.
fn replace(value: &Value, mapping: &HashMap<String, String>) -> Value {
    match value {
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), replace(v, mapping))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(|v| replace(v, mapping)).collect()),
        Value::String(s) => json!(mapping.get(s).cloned().unwrap_or_else(|| s.clone())),
        v => v.clone(),
    }
}

/// `re.search(r"\{\{\s*(?!HUD!)[^{}]+![^{}]+\}\}|\{\{\s*sponsors", text, re.I)`
/// (Rust's regex has no look-ahead: the same search, by hand).
pub fn reads_linked(text: &str) -> bool {
    let b: Vec<char> = text.chars().collect();
    let n = b.len();
    let mut i = 0;
    while i + 1 < n {
        if b[i] == '{' && b[i + 1] == '{' {
            let start = i + 2;
            let mut ws = start;
            while ws < n && b[ws].is_whitespace() {
                ws += 1;
            }
            // \{\{\s*sponsors
            let word: String = b[ws..n.min(ws + 8)].iter().collect();
            if word.to_lowercase() == "sponsors" {
                return true;
            }
            // \{\{\s*(?!HUD!)[^{}]+![^{}]+\}\}: \s* may give back spaces to [^{}]+
            let mut run_end = start;
            while run_end < n && b[run_end] != '{' && b[run_end] != '}' {
                run_end += 1;
            }
            if run_end + 1 < n && b[run_end] == '}' && b[run_end + 1] == '}' {
                for k in start..=ws {
                    let s: String = b[k..n.min(k + 4)].iter().collect();
                    if s.to_lowercase() == "hud!" {
                        continue;
                    }
                    // a '!' with something before it (from k) and after it (before run_end)
                    if (k + 1..run_end.saturating_sub(1)).any(|p| b[p] == '!') {
                        return true;
                    }
                }
            }
        }
        i += 1;
    }
    false
}

// --- GFX Engine graphics ---
fn read_member(z: &mut zip::ZipArchive<Cursor<&[u8]>>, name: &str) -> Result<Vec<u8>> {
    let mut out = vec![];
    z.by_name(name).map_err(|e| Error::Value(e.to_string()))?.read_to_end(&mut out)?;
    Ok(out)
}

fn utf8(b: Vec<u8>) -> Result<String> {
    String::from_utf8(b).map_err(|e| {
        let at = e.utf8_error().valid_up_to();
        Error::Value(format!("'utf-8' codec can't decode byte 0x{:02x} in position {}: invalid start byte", e.as_bytes()[at], at))
    })
}

fn loads(text: &str) -> Result<Value> {
    pyjson::loads(text).map_err(|_| Error::Value(pyjson::loads_error(text).unwrap_or_else(|| "Expecting value".into())))
}

/// `_read_gfx(z)`: (manifest, the folder in the zip its files are in).
fn read_gfx(z: &mut zip::ZipArchive<Cursor<&[u8]>>) -> Result<(Value, &'static str)> {
    let names: HashSet<String> = z.file_names().map(str::to_string).collect();
    if names.contains("hud.json") {
        return Err(Error::Value("That's a whole HUD (.scchud): open it with Import on My HUDs".into()));
    }
    if names.contains("scc-gfx.json") {
        let data = loads(&utf8(read_member(z, "scc-gfx.json")?)?)?;
        if data.get("format").and_then(Value::as_str) != Some("scc-gfx") {
            return Err(Error::Value("That isn't a GFX Engine graphics file".into()));
        }
        return Ok((data, "files/"));
    }
    if names.contains("gfx-data.js") {
        let text = utf8(read_member(z, "gfx-data.js")?)?;
        static R: OnceLock<Regex> = OnceLock::new();
        let re = R.get_or_init(|| Regex::new(r"(?s)window\.GFX_EXPORT\s*=\s*(\{.*\})\s*;?\s*$").unwrap());
        if let Some(m) = re.captures(&text) {
            return Ok((loads(&m[1])?, ""));
        }
    }
    Err(Error::Value("That zip isn't a GFX Engine graphic (.sccgfx, or an Export HTML zip)".into()))
}

fn import_gfx(store: &Store, hud_id: &str, name: &str, blob: &[u8]) -> Result<Value> {
    let mut z = zip::ZipArchive::new(Cursor::new(blob)).map_err(|_| Error::Value("That isn't a GFX Engine graphics file (.sccgfx)".into()))?;
    let (data, root) = read_gfx(&mut z)?;
    let comps: Vec<Value> = data
        .get("compositions")
        .filter(|c| truthy(c))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|c| c.is_object() && c.get("layers").map(Value::is_array).unwrap_or(false)).cloned().collect())
        .unwrap_or_default();
    if comps.is_empty() {
        return Err(Error::Value("That file has no graphics in it".into()));
    }
    let t = if comps.len() == 1 { comps[0].get("name") } else { data.get("name") };
    let title = match t {
        Some(v) if truthy(v) => pyjson::py_str(v),
        _ => name.to_string(),
    };
    let sub = store.unique_folder(hud_id, &title)?;
    let mut mapping: HashMap<String, String> = HashMap::new();
    for i in 0..z.len() {
        let (member, is_dir, size) = match z.by_index_raw(i) {
            Ok(f) => (f.name().to_string(), f.is_dir(), f.size()),
            Err(_) => continue,
        };
        if is_dir || !member.starts_with(root) || size as usize > MAX_ASSET {
            continue;
        }
        let rel = member[root.len()..].to_string();
        let ext = store::split_name(&rel).1.to_lowercase();
        if !ASSET_TYPES.contains(&ext.as_str()) {
            continue;
        }
        let base = rel.rsplit('/').next().unwrap_or(&rel).to_string();
        if FONT_TYPES.contains(&ext.as_str()) {
            let bytes = read_index(&mut z, i)?;
            mapping.insert(rel.clone(), store.add_asset(hud_id, &base, &bytes, "")?);
        } else if let Some(inner_rel) = rel.strip_prefix("assets/") {
            let inner = inner_rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            let bytes = read_index(&mut z, i)?;
            let s = if inner.is_empty() { sub.clone() } else { format!("{}/{}", sub, inner) };
            mapping.insert(rel.clone(), store.add_asset(hud_id, &base, &bytes, &s)?);
        }
    }
    let known = font_stems(store, hud_id)?;
    static FIELD_LINK: OnceLock<Regex> = OnceLock::new();
    static VNAME: OnceLock<Regex> = OnceLock::new();
    let field_link = FIELD_LINK.get_or_init(|| Regex::new(r"\{\{[^{}]+\}\}").unwrap());
    let vname_re = VNAME.get_or_init(|| Regex::new(r"[{}!|]").unwrap());
    let mut layers: Vec<Value> = vec![];
    let mut variables: Vec<Value> = vec![];
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut linked = 0;
    for comp in &comps {
        let mut made = vec![];
        let width = match comp.get("width") {
            Some(v) if truthy(v) => v.as_f64().unwrap_or(W),
            _ => W,
        };
        let cname = match comp.get("name") {
            Some(v) if truthy(v) => pyjson::py_str(v),
            _ => title.clone(),
        };
        for layer in comp["layers"].as_array().unwrap() {
            if !layer.is_object() {
                continue;
            }
            let mut layer = replace(layer, &mapping);
            layer["id"] = json!(new_id("l"));
            layer.as_object_mut().unwrap().shift_remove("group");
            let field = store::strip(&match layer.get("field") {
                Some(v) if truthy(v) => pyjson::py_str(v),
                _ => String::new(),
            })
            .to_string();
            let ltype = layer.get("type").and_then(Value::as_str).unwrap_or("").to_string();
            let key = match ltype.as_str() {
                "text" => "text",
                "rect" => "fill",
                _ => "src",
            };
            let cur = match layer.get(key) {
                Some(v) if truthy(v) => pyjson::py_str(v),
                _ => String::new(),
            };
            if !field.is_empty() && !field_link.is_match(&cur) {
                let vname = store::chars(&vname_re.replace_all(&field, ""), 60);
                if !seen.contains_key(&vname.to_lowercase()) {
                    let kind = match ltype.as_str() {
                        "text" => "text",
                        "rect" => "color",
                        "image" | "video" => "image",
                        _ => "text",
                    };
                    seen.insert(vname.to_lowercase(), vname.clone());
                    variables.push(json!({"name": vname, "kind": kind, "value": cur, "group": cname}));
                }
                layer[key] = json!(format!("{{{{HUD!{}}}}}", seen[&vname.to_lowercase()]));
            }
            layer["field"] = json!("");
            if reads_linked(&pyjson::dumps(&layer)) {
                linked += 1;
            }
            made.push(layer);
        }
        scale(&mut made, if width != 0.0 { W / width } else { 1.0 });
        layers.extend(group(made, &cname));
    }
    match_fonts(&mut layers, &known);
    let mut notes = vec![];
    if linked > 0 {
        notes.push(format!(
            "{} layer{} read Global or a game HUD: they fill in once HUD Builder connects to the GFX Engine",
            linked,
            if linked != 1 { "s" } else { "" }
        ));
    }
    log().info(format!("Imported {} (GFX Engine graphic): {} layers, {} variables", title, layers.len(), variables.len()));
    let missing = missing_fonts(&layers, &known);
    Ok(json!({"name": title, "layers": layers, "vars": variables, "fonts_missing": missing, "linked": linked, "notes": notes}))
}

fn read_index(z: &mut zip::ZipArchive<Cursor<&[u8]>>, i: usize) -> Result<Vec<u8>> {
    let mut out = vec![];
    z.by_index(i).map_err(|e| Error::Value(e.to_string()))?.read_to_end(&mut out)?;
    Ok(out)
}

// --- Photoshop ---
fn import_psd(store: &Store, hud_id: &str, name: &str, blob: &[u8]) -> Result<Value> {
    let psd = Psd::from_bytes(blob.to_vec()).map_err(|e| Error::Value(format!("That Photoshop file can't be read ({})", e)))?;
    let (width, height) = (psd.width as i64, psd.height as i64);
    let sub = store.unique_folder(hud_id, name)?;
    let tree = Tree::build(&psd);
    let mut renderer = Renderer::new(&psd, &tree);
    let mut layers: Vec<Value> = vec![];
    let mut used: HashSet<String> = HashSet::new();
    let mut skipped = 0;
    let save_png = |w: usize, h: usize, spp: usize, px: &[u8], base: &str, used: &mut HashSet<String>| -> Result<String> {
        let fname = scc_gfximport::common::unique_file(base, used, None);
        let png = scc_gfximport::png_out::encode(w, h, spp, px)?;
        store.add_asset(hud_id, &format!("{}.png", fname), &png, &sub)
    };
    for (i, opacity, visible, _parent) in tree.leaves(&psd) {
        let kind = tree.layers[i].kind;
        if ["adjustment", "brightnesscontrast", "curves", "levels", "huesaturation"].contains(&kind) {
            continue;
        }
        if tree.clipping(&psd, i) {
            continue; // (composited into the layer it clips to)
        }
        let lname = psd.name(tree.record(&psd, i));
        let res: std::result::Result<(), String> = (|| {
            if kind == "type" {
                let mut item = scc_gfximport::psdimport::text_layer(&psd, &tree, i, &mut HashSet::new(), &mut HashSet::new())?;
                // (HUD Builder's _text_layer: the GFX Engine's, with no field and no animation)
                item.insert("field".into(), json!(""));
                item.insert("anim".into(), json!({"in": anim_none(), "out": anim_none()}));
                item.insert("opacity".into(), fv(round_n(opacity, 3)));
                item.insert("visible".into(), json!(visible));
                layers.push(Value::Object(item));
                return Ok(());
            }
            let (left, top, right, bottom) = tree.bbox(&psd, i);
            if right - left <= 0 || bottom - top <= 0 {
                return Ok(());
            }
            let (w, h, spp, pixels) = match renderer.composite_layer(i) {
                Ok(Some((w, h, rgba))) => (w, h, 4, rgba),
                Ok(None) | Err(_) => match renderer.topil(i) {
                    Some(t) => t,
                    None => return Ok(()),
                },
            };
            let src = save_png(w, h, spp, &pixels, &lname, &mut used).map_err(|e| e.to_string())?;
            let blend = scc_gfximport::psdimport::blend_css(scc_gfximport::psd::blend_name(&tree.record(&psd, i).blend));
            layers.push(json!({"id": new_id("l"), "name": lname, "type": "image", "x": left, "y": top, "w": w, "h": h,
                               "opacity": fv(round_n(opacity, 3)), "rotation": 0, "visible": visible, "blend": blend,
                               "field": "", "anim": {"in": anim_none(), "out": anim_none()}, "src": src, "fit": "fill", "loop": true}));
            Ok(())
        })();
        if let Err(e) = res {
            skipped += 1;
            log().warn(format!("{}: skipped layer {} ({})", name, scc_gfximport::common::py_repr(&lname), e));
        }
    }
    if layers.is_empty() {
        // A flat file (no layers): the whole picture as one.
        let Some(rgba) = scc_gfximport::psdimport::flat_image(&psd) else {
            return Err(Error::Value("That Photoshop file has nothing to import".into()));
        };
        let src = save_png(psd.width as usize, psd.height as usize, 4, &rgba, "Image", &mut used)?;
        layers.push(json!({"id": new_id("l"), "name": name, "type": "image", "x": 0, "y": 0, "w": width, "h": height,
                           "opacity": 1, "rotation": 0, "visible": true, "blend": "normal", "field": "",
                           "anim": {"in": anim_none(), "out": anim_none()}, "src": src, "fit": "fill", "loop": true}));
    }
    scale(&mut layers, if width != 0 { W / width as f64 } else { 1.0 });
    let known = font_stems(store, hud_id)?;
    match_fonts(&mut layers, &known);
    let mut notes = vec![];
    if width != 0 && (width as f64 - W).abs() > 1.0 {
        notes.push(format!("It was {} × {}: scaled to 1920 × 1080", width, height));
    }
    if skipped > 0 {
        notes.push(format!("{} layer{} couldn't be read and were left out", skipped, if skipped != 1 { "s" } else { "" }));
    }
    log().info(format!("Imported {} (Photoshop): {} layers", name, layers.len()));
    let grouped = group(layers, name);
    let missing = missing_fonts(&grouped, &known);
    Ok(json!({"name": name, "layers": grouped, "vars": [], "fonts_missing": missing, "linked": 0, "notes": notes}))
}

// --- Figma ---
fn import_figma(store: &Store, hud_id: &str, name: &str, blob: &[u8]) -> Result<Value> {
    let (comps, mut notes) = crate::figimport::import_fig(store, hud_id, name, blob).map_err(ierr)?;
    let mut layers: Vec<Value> = vec![];
    let n = comps.len();
    let mut widths: Vec<i64> = vec![];
    for (i, (title, width, made)) in comps.into_iter().enumerate() {
        widths.push(round_i(width));
        let mut made = made;
        for l in &mut made {
            for key in ["x", "y", "w", "h"] {
                let v = l[key].as_f64().unwrap_or(0.0);
                l[key] = json!(round_i(v));
            }
        }
        scale(&mut made, if width != 0.0 { W / width } else { 1.0 });
        if i > 0 {
            for l in &mut made {
                l["visible"] = json!(false);
            }
        }
        layers.extend(group(made, &title));
    }
    if layers.is_empty() {
        return Err(Error::Value("That Figma file has nothing to import".into()));
    }
    if widths.iter().any(|w| (*w as f64 - W).abs() > 1.0) {
        notes.insert(0, "Scaled to 1920 wide".into());
    }
    if n > 1 {
        notes.insert(0, format!("{} frames, one group each: the first is shown, the others are hidden", n));
    }
    let known = font_stems(store, hud_id)?;
    match_fonts(&mut layers, &known);
    log().info(format!("Imported {} (Figma): {} layers", name, layers.len()));
    let missing = missing_fonts(&layers, &known);
    Ok(json!({"name": name, "layers": layers, "vars": [], "fonts_missing": missing, "linked": 0, "notes": notes}))
}

#[allow(dead_code)]
fn _unused(_: Map<String, Value>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_search() {
        assert!(reads_linked(r#"{"text": "{{Global!Event}}"}"#));
        assert!(!reads_linked(r#"{"text": "{{HUD!Left team}}"}"#));
        assert!(!reads_linked(r#"{"text": "{{hud!x}}"}"#));
        // (the look-ahead only guards the first place [^{}]+ can start)
        assert!(reads_linked(r#"{"text": "{{ HUD!x}}"}"#));
        assert!(reads_linked(r#"{"text": "{{ sponsors}}"}"#));
        assert!(!reads_linked(r#"{"text": "{{Event}}"}"#));
        assert!(!reads_linked(r#"{"text": "{{a!}}"}"#));
    }

    #[test]
    fn builtin_fonts() {
        assert_eq!(builtin("Montserrat-Black"), Some(("Montserrat".into(), Some(900))));
        assert_eq!(builtin("BebasNeue-Regular"), Some(("Bebas Neue".into(), Some(400))));
        assert_eq!(builtin("Inter"), Some(("Inter".into(), None)));
        assert_eq!(builtin("Interstate"), None);
        assert_eq!(builtin("Gotham-Bold"), None);
    }
}
