//! Port of apps/hudbuilder/hudbuilder/pack.py: a HUD as one file to share
//! (.scchud, a zip of its hud.json and its assets). The values the control
//! panel set aren't shared.

use crate::store::{self, clean_name, is_game, Error, Result, Store, ASSET_TYPES, MAX_ASSET};
use scc_core::pyjson::{self, truthy};
use serde_json::{json, Value};
use std::io::{Cursor, Read, Write};

pub const FORMAT: &str = "scc-hud-builder";
pub const MAX_FILE: usize = 500 << 20;

/// `export(store, hud_id)`: the .scchud bytes.
pub fn export(store: &Store, hud_id: &str) -> Result<Vec<u8>> {
    let hud = store.get(hud_id)?;
    let design = json!({"format": FORMAT, "version": 1, "name": hud["name"], "game": hud.get("game").cloned().unwrap_or(json!("other")),
                        "layers": hud["layers"], "vars": hud["vars"]});
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let io = |e: zip::result::ZipError| Error::Value(e.to_string());
    z.start_file("hud.json", opts).map_err(io)?;
    z.write_all(pyjson::dumps_indent(&design, 1).as_bytes())?;
    for rel in store.assets(hud_id)? {
        if let Some(path) = store.asset_file(hud_id, &rel["assets/".len()..])? {
            let data = std::fs::read(path)?;
            z.start_file(rel.as_str(), opts).map_err(io)?;
            z.write_all(&data)?;
        }
    }
    Ok(z.finish().map_err(io)?.into_inner())
}

fn names(blob: &[u8]) -> Option<Vec<String>> {
    let z = zip::ZipArchive::new(Cursor::new(blob)).ok()?;
    Some(z.file_names().map(str::to_string).collect())
}

/// `is_hud(blob)`: a .scchud (a zip with hud.json in it).
pub fn is_hud(blob: &[u8]) -> bool {
    names(blob).map(|n| n.iter().any(|x| x == "hud.json")).unwrap_or(false)
}

/// `import_(store, blob)`: a .scchud file as a new HUD.
pub fn import(store: &Store, blob: &[u8]) -> Result<Value> {
    if blob.len() > MAX_FILE {
        return Err(Error::Value("That file is too big".into()));
    }
    let mut z = zip::ZipArchive::new(Cursor::new(blob)).map_err(|_| Error::Value("That isn't a HUD Builder file (.scchud)".into()))?;
    if !z.file_names().any(|n| n == "hud.json") {
        return Err(Error::Value("That isn't a HUD Builder file (no hud.json inside)".into()));
    }
    let mut raw = vec![];
    z.by_name("hud.json").map_err(|e| Error::Value(e.to_string()))?.read_to_end(&mut raw)?;
    let damaged = || Error::Value("That HUD Builder file is damaged (its hud.json can't be read)".into());
    let text = String::from_utf8(raw).map_err(|_| damaged())?;
    let design = pyjson::loads(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(|_| damaged())?;
    if !design.is_object() || !design.get("layers").map(Value::is_array).unwrap_or(true) {
        return Err(Error::Value("That HUD Builder file is damaged".into()));
    }
    let game = design.get("game").and_then(Value::as_str).filter(|g| is_game(g)).unwrap_or("other");
    let layers = design.get("layers").filter(|l| truthy(l)).cloned().unwrap_or(json!([]));
    let vars: Vec<Value> = match design.get("vars").filter(|v| truthy(v)) {
        Some(Value::Array(a)) => a.iter().filter(|v| v.is_object() && truthy(v.get("name").unwrap_or(&Value::Null))).cloned().collect(),
        _ => vec![],
    };
    let name = clean_name(design.get("name").unwrap_or(&Value::Null), "Imported HUD");
    let hud = store.create(&json!(name), game, Some(&json!({"layers": layers, "vars": vars})))?;
    let id = hud["id"].as_str().unwrap_or("").to_string();
    let base = store.path(&id, &["assets"])?;
    for i in 0..z.len() {
        let mut f = match z.by_index(i) {
            Ok(f) => f,
            Err(_) => continue,
        };
        let name = f.name().replace('\\', "/");
        let Some(rest) = name.strip_prefix("assets/") else { continue };
        if f.is_dir() {
            continue;
        }
        let (_, ext) = store::split_name(&name);
        if !ASSET_TYPES.contains(&ext.to_lowercase().as_str()) || f.size() as usize > MAX_ASSET {
            continue;
        }
        let Some(dest) = store::norm_join(&base, rest) else { continue };
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut data = vec![];
        f.read_to_end(&mut data)?;
        std::fs::write(&dest, data)?;
    }
    store.get(&id)
}
