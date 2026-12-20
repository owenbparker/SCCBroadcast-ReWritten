//! Port of apps/gfxengine/gfxengine/export.py: HTML export, graphics as a
//! folder of plain web files (zipped) that play without the engine.

use crate::assets::Assets;
use crate::error::R;
use crate::project::Workspace;
use crate::py::{g, list};
use crate::ziputil;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use zip::CompressionMethod::Deflated;

pub const README: &str = r#"HTML export: graphics as a folder of plain web files (zipped) that play
without the engine - in OBS, vMix, CasparCG, SPX or any browser.

    index.html          the graphics (1920x1080, see-through)
    gfx-data.js         the graphics, their values and the data, as exported
    runtime.js, vendor/ the player
    assets/, fonts/     the files they use

index.html shows the graphics straight away. Its address can change that:
    ?autoplay=0         wait for play() (CasparCG and SPX call it)
    ?live=http://PC:8782  follow that engine's Program instead
    ?Field%20Name=Text  set a field
and the page has play(), stop(), next(), update(data) and remove() for
CasparCG / SPX templates."#;

/// `_walk_assets(value, found)`: every "assets/...", "library/..." or "loops/..." text in value.
pub fn walk_assets(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::Object(o) => o.values().for_each(|v| walk_assets(v, found)),
        Value::Array(a) => a.iter().for_each(|v| walk_assets(v, found)),
        Value::String(s) if s.starts_with("assets/") || s.starts_with("library/") || s.starts_with("loops/") => {
            found.insert(s.clone());
        }
        _ => {}
    }
}

/// The fonts the graphics' text uses (by any of their names), from the assets.
pub fn fonts_used(comps: &[Value], assets: &Assets) -> Vec<Value> {
    let families: Vec<Value> = comps
        .iter()
        .flat_map(|c| list(g(c, "layers")).iter())
        .filter(|l| g(l, "type") == "text")
        .map(|l| g(l, "font").clone())
        .collect();
    assets
        .fonts()
        .into_iter()
        .filter(|f| {
            let names: Vec<Value> = match g(f, "aliases") {
                Value::Array(a) if !a.is_empty() => a.clone(),
                _ => vec![g(f, "postscript").clone()],
            };
            families.iter().any(|fam| names.contains(fam))
        })
        .collect()
}

/// The export zip's bytes for these graphics.
pub fn build(workspace: &Workspace, assets: &Assets, comp_ids: &[String], values: &Value, tables: &Value) -> R<Vec<u8>> {
    let web = crate::config::web_dir();
    let project = workspace.snapshot();
    let all = list(g(&project, "compositions"));
    let mut comps: Vec<Value> = all.iter().filter(|c| g(c, "id").as_str().is_some_and(|i| comp_ids.iter().any(|x| x == i))).cloned().collect();
    if comps.is_empty() {
        comps = all.to_vec();
    }
    let mut vals = Map::new();
    for c in &comps {
        let id = crate::py::pystr(g(c, "id"));
        vals.insert(id.clone(), values.get(&id).cloned().unwrap_or_else(|| json!({})));
    }
    let comps_v = Value::Array(comps.clone());
    let vals_v = Value::Object(vals);
    let mut used = BTreeSet::new();
    walk_assets(&comps_v, &mut used);
    walk_assets(&vals_v, &mut used);
    walk_assets(tables, &mut used);
    let fonts = fonts_used(&comps, assets);
    for f in &fonts {
        used.insert(crate::py::pystr(g(f, "path")));
    }
    let tables_v = if crate::py::truthy(tables) { tables.clone() } else { json!({}) };
    let data = json!({"name": project["name"], "compositions": comps_v, "values": vals_v, "fonts": fonts,
                      "tables": tables_v, "standalone": true});
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let page = std::fs::read_to_string(web.join("output.html"))?;
        let page = page.replacen("<!--export-->", "<script src=\"gfx-data.js\"></script>", usize::MAX);
        ziputil::write_str(&mut z, "index.html", page.as_bytes(), Deflated)?;
        let js = format!("window.GFX_EXPORT = {};\n", scc_core::pyjson::dumps_utf8(&data));
        ziputil::write_str(&mut z, "gfx-data.js", js.as_bytes(), Deflated)?;
        for rel in ["runtime.js", "vendor/lottie.min.js", "vendor/LICENSE-lottie.md"] {
            ziputil::write_file(&mut z, &web.join(rel), rel, Deflated)?;
        }
        for name in crate::util::listdir(&web.join("fonts")) {
            ziputil::write_file(&mut z, &web.join("fonts").join(&name), &format!("fonts/{}", name), Deflated)?;
        }
        // (a name written twice: Python's zipfile keeps both, the zip crate refuses; the first is kept)
        let mut written = std::collections::HashSet::new();
        for rel in &used {
            let path = if rel.starts_with("loops/") { crate::config::safe_join(&web, rel) } else { assets.path_of(rel) };
            let Some(path) = path.filter(|p| p.is_file()) else { continue };
            if rel.ends_with(".json") && rel.starts_with("assets/") {
                // A Lottie animation: its images are beside it.
                let folder = path.parent().unwrap().to_path_buf();
                if folder != workspace.assets_dir {
                    for full in crate::util::walk_files(&folder, &|_| false) {
                        let arc = format!("assets/{}", crate::util::rel_slash(&full, &workspace.assets_dir));
                        if written.insert(arc.clone()) {
                            ziputil::write_file(&mut z, &full, &arc, Deflated)?;
                        }
                    }
                    continue;
                }
            }
            if written.insert(rel.clone()) {
                ziputil::write_file(&mut z, &path, rel, Deflated)?;
            }
        }
        ziputil::write_str(&mut z, "README.txt", format!("{}\n", README).as_bytes(), Deflated)?;
        z.finish().map_err(crate::error::Error::from)?;
    }
    Ok(buf.into_inner())
}
