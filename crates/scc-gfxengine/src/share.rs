//! Port of apps/gfxengine/gfxengine/share.py: graphics as one file to take
//! to another GFX Engine (Composer's Export, Outputs > Share graphics), and
//! bringing them in (Composer's Import).
//!
//! A .sccgfx file is a zip: `scc-gfx.json` ({"format": "scc-gfx", "version":
//! 1, "engine", "name", "compositions", "sources", "files"}) and the files
//! under `files/assets/...` and `files/library/...`. Import also takes an
//! "Export HTML" zip (its gfx-data.js has the graphics).

use crate::assets::Assets;
use crate::error::{key, val, Error, R};
use crate::export::walk_assets;
use crate::project::{new_id, Workspace};
use crate::py::{self, g, list};
use crate::ziputil;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use zip::CompressionMethod::{Deflated, Stored};

pub const EXT: &str = ".sccgfx";
pub const MANIFEST: &str = "scc-gfx.json";
pub const FORMAT: &str = "scc-gfx";

/// The data tables the graphics read ({{Table!Field}}), lower case.
pub fn tables_read(comps: &Value) -> HashSet<String> {
    let text = scc_core::pyjson::dumps(comps);
    let re = regex::Regex::new(r"\{\{\s*([^!{}|]+)!").unwrap();
    let mut used: HashSet<String> = re.captures_iter(&text).map(|m| m[1].trim().to_lowercase()).collect();
    if regex::Regex::new(r"(?i)\{\{\s*sponsors").unwrap().is_match(&text) {
        used.insert("sponsors".into());
    }
    used
}

/// A Lottie animation's own folder (its pictures are beside it), or None.
fn lottie_folder(rel: &str, path: &Path, assets_dir: &Path) -> Option<PathBuf> {
    if !(rel.starts_with("assets/") && rel.to_lowercase().ends_with(".json")) {
        return None;
    }
    let folder = path.parent()?.to_path_buf();
    (folder != assets_dir).then_some(folder)
}

fn stored(rel: &str) -> bool {
    let l = rel.to_lowercase();
    [".mp4", ".webm", ".mov", ".png", ".jpg", ".jpeg", ".webp", ".gif", ".avif"].iter().any(|e| l.ends_with(e))
}

/// The .sccgfx file's bytes for these graphics (all if comp_ids is empty).
pub fn build(workspace: &Workspace, assets: &Assets, comp_ids: &[String]) -> R<Vec<u8>> {
    let project = workspace.snapshot();
    let all = list(g(&project, "compositions"));
    let comps: Vec<Value> = if comp_ids.is_empty() {
        all.to_vec()
    } else {
        all.iter().filter(|c| g(c, "id").as_str().is_some_and(|i| comp_ids.iter().any(|x| x == i))).cloned().collect()
    };
    if comps.is_empty() {
        return Err(key("No such graphic"));
    }
    let comps_v = Value::Array(comps.clone());
    let mut used = BTreeSet::new();
    walk_assets(&comps_v, &mut used);
    let tables = tables_read(&comps_v);
    let sources: Vec<Value> = list(g(&project, "sources"))
        .iter()
        .filter(|s| tables.contains(&py::str_or_blank(g(s, "name")).to_lowercase()))
        .cloned()
        .collect();
    walk_assets(&Value::Array(sources.clone()), &mut used);
    for f in crate::export::fonts_used(&comps, assets) {
        used.insert(py::pystr(g(&f, "path")));
    }
    let used: BTreeSet<String> = used.into_iter().filter(|r| r.starts_with("assets/") || r.starts_with("library/")).collect();
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let mut written = HashSet::new();
        let mut files = vec![];
        let mut put = |z: &mut zip::ZipWriter<&mut std::io::Cursor<Vec<u8>>>, full: &Path, rel: &str| -> R<()> {
            if !written.insert(rel.to_string()) {
                return Ok(());
            }
            ziputil::write_file(z, full, &format!("files/{}", rel), if stored(rel) { Stored } else { Deflated })?;
            Ok(())
        };
        for rel in &used {
            let Some(path) = assets.path_of(rel).filter(|p| p.is_file()) else { continue };
            files.push(rel.clone());
            match lottie_folder(rel, &path, &workspace.assets_dir) {
                Some(folder) => {
                    for full in crate::util::walk_files(&folder, &|_| false) {
                        put(&mut z, &full, &format!("assets/{}", crate::util::rel_slash(&full, &workspace.assets_dir)))?;
                    }
                }
                None => put(&mut z, &path, rel)?,
            }
        }
        let manifest = json!({"format": FORMAT, "version": 1, "engine": scc_core::VERSION, "name": project.get("name").cloned().unwrap_or(json!("")),
                              "compositions": comps_v, "sources": sources, "files": files});
        ziputil::write_str(&mut z, MANIFEST, scc_core::pyjson::dumps_indent_utf8(&manifest, 1).as_bytes(), Deflated)?;
        z.finish()?;
    }
    Ok(buf.into_inner())
}

/// Hands the file to another engine's Import (its address: http://PC:port). Returns its answer.
pub fn send(blob: &[u8], url: &str, name: &str, key_: &str) -> R<Value> {
    let url = url.trim_end_matches('/');
    if !regex::Regex::new(r"^https?://[^/]+$").unwrap().is_match(url) {
        return Err(val("That isn't an engine's address"));
    }
    let mut headers = vec![
        ("X-Filename", scc_core::util::quote(&format!("{}{}", name, EXT))),
        ("Content-Type", "application/octet-stream".to_string()),
    ];
    if !key_.is_empty() {
        headers.push(("X-SCC-Key", key_.trim().to_string()));
    }
    post_answer(&format!("{}/api/upload?graphic=1", url), &headers, blob, url, "engine")
}

/// A POST to another engine, its answer as urllib + the Python's handling say it.
pub fn post_answer(full: &str, headers: &[(&str, String)], blob: &[u8], url: &str, _what: &str) -> R<Value> {
    match crate::net::post(crate::net::lan_agent(), full, headers, blob, 120.0) {
        Ok((code, body)) if (200..300).contains(&code) => {
            if body.is_empty() {
                return Ok(json!({}));
            }
            let text = String::from_utf8_lossy(&body);
            scc_core::pyjson::loads(&text).map_err(|e| val(scc_core::pyjson::loads_error(&text).unwrap_or_else(|| e.to_string())))
        }
        Ok((code, body)) => {
            let answer = scc_core::pyjson::loads(&String::from_utf8_lossy(&body)).unwrap_or_else(|_| json!({}));
            let msg = answer.get("error").filter(|m| py::truthy(m)).map(py::str_any);
            if answer.is_object() && g(&answer, "code") == "key_needed" {
                return Err(Error::KeyNeeded("The other engine wants its pairing code (on that PC: Outputs > Network)".into()));
            }
            Err(val(format!("The other engine said: {}", msg.unwrap_or_else(|| code.to_string()))))
        }
        Err(e) => Err(val(format!("Couldn't reach the engine at {} ({})", url, e.reason()))),
    }
}

/// A .sccgfx (or an Export HTML zip) Import can bring graphics in from.
pub fn is_package(path: &Path) -> bool {
    let Ok(f) = std::fs::File::open(path) else { return false };
    let Ok(z) = zip::ZipArchive::new(f) else { return false };
    let found = z.file_names().any(|n| n == MANIFEST || n == "gfx-data.js");
    found
}

fn loads_val(text: &str) -> R<Value> {
    scc_core::pyjson::loads(text).map_err(|e| val(scc_core::pyjson::loads_error(text).unwrap_or_else(|| e.to_string())))
}

/// (manifest, the folder in the zip its files are in).
fn read_manifest<Rd: Read + Seek>(z: &mut zip::ZipArchive<Rd>) -> R<(Value, String)> {
    let names: HashSet<String> = ziputil::names(z).into_iter().collect();
    if names.contains(MANIFEST) {
        let raw = ziputil::read(z, MANIFEST)?;
        let text = String::from_utf8(raw).map_err(|e| val(format!("'utf-8' codec can't decode byte: {}", e)))?;
        let data = loads_val(&text)?;
        if !data.is_object() {
            return Err(Error::Value(String::new()));
        }
        if g(&data, "format") != FORMAT {
            return Err(val("That isn't a GFX Engine graphics file"));
        }
        let version = py::int_or(g(&data, "version"), 1).ok_or_else(|| Error::Value(String::new()))?;
        if version > 1 {
            return Err(val("That file was made by a newer GFX Engine: update this one first"));
        }
        return Ok((data, "files/".into()));
    }
    let raw = ziputil::read(z, "gfx-data.js").map_err(|_| key("There is no item named 'gfx-data.js' in the archive"))?;
    let text = String::from_utf8(raw).map_err(|e| val(format!("'utf-8' codec can't decode byte: {}", e)))?;
    let re = regex::Regex::new(r"(?s)window\.GFX_EXPORT\s*=\s*(\{.*\})\s*;?\s*\z").unwrap();
    let Some(m) = re.captures(&text) else { return Err(val("That export has no graphics in it")) };
    let mut data = loads_val(&m[1])?;
    let mut used = BTreeSet::new();
    walk_assets(g(&data, "compositions"), &mut used);
    let mut files: Vec<Value> = used.into_iter().filter(|r| r.starts_with("assets/")).map(Value::String).collect();
    files.extend(list(g(&data, "fonts")).iter().map(|f| g(f, "path").clone()));
    data["files"] = Value::Array(files);
    data["sources"] = json!([]);
    Ok((data, String::new()))
}

fn digest(b: &[u8]) -> [u8; 20] {
    use sha1::Digest;
    sha1::Sha1::digest(b).into()
}

fn same<Rd: Read + Seek>(z: &mut zip::ZipArchive<Rd>, member: &str, path: Option<&Path>) -> bool {
    let Some(path) = path.filter(|p| p.is_file()) else { return false };
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(u64::MAX);
    if Some(size) != ziputil::size(z, member) {
        return false;
    }
    let (Ok(a), Ok(b)) = (std::fs::read(path), ziputil::read(z, member)) else { return false };
    digest(&a) == digest(&b)
}

/// The same file already beside rel under a numbered name (logo-2.png), or None.
fn twin<Rd: Read + Seek>(z: &mut zip::ZipArchive<Rd>, member: &str, rel: &str, ws: &Workspace) -> Option<String> {
    let (base, ext) = py::splitext(rel);
    for n in 2..100 {
        let cand = format!("{}-{}{}", base, n, ext.to_lowercase());
        let Some(path) = ws.asset_path(&cand).filter(|p| p.exists()) else { continue };
        if same(z, member, Some(&path)) {
            return Some(cand);
        }
    }
    None
}

fn extract<Rd: Read + Seek>(z: &mut zip::ZipArchive<Rd>, member: &str, dest: &Path) -> R<()> {
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p)?;
    }
    let part = PathBuf::from(format!("{}.part", dest.to_string_lossy()));
    ziputil::extract_to(z, member, &part)?;
    std::fs::rename(&part, dest)?;
    Ok(())
}

/// Every text in value that's a key of mapping, replaced.
pub fn replace(value: &Value, mapping: &HashMap<String, String>) -> Value {
    if mapping.is_empty() {
        return value.clone();
    }
    match value {
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), replace(v, mapping))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(|v| replace(v, mapping)).collect()),
        Value::String(s) => mapping.get(s).map(|x| Value::String(x.clone())).unwrap_or_else(|| value.clone()),
        other => other.clone(),
    }
}

/// Adds the graphics in a .sccgfx (or Export HTML zip). Returns
/// {"assets", "comps", "sources", "job": null, "imported": true}.
pub fn import_package(path: &Path, workspace: &Workspace, assets: &Assets) -> R<Value> {
    let f = std::fs::File::open(path)?;
    let mut z = zip::ZipArchive::new(f)?;
    let (data, root) = read_manifest(&mut z)?;
    let comps: Vec<Value> = list(g(&data, "compositions")).iter().filter(|c| c.is_object() && g(c, "layers").is_array()).cloned().collect();
    if comps.is_empty() {
        return Err(val("That file has no graphics in it"));
    }
    let files: Vec<Value> = list(g(&data, "files")).to_vec();
    let (mapping, added) = bring_files(&mut z, &root, &files, workspace, assets)?;
    drop(z);

    // The graphics, as new ones (a name that's taken gets a number).
    let mut names: HashSet<String> = workspace.with(|d| list(g(d, "compositions")).iter().map(|c| py::str_or_blank(g(c, "name")).to_lowercase()).collect());
    let mut made = vec![];
    for comp in comps {
        let mut comp = replace(&comp, &mapping);
        comp["id"] = json!(new_id("c"));
        let base = if py::truthy(g(&comp, "name")) { py::str_any(g(&comp, "name")) } else { "Graphic".into() };
        let mut name = base.clone();
        let mut n = 2;
        while names.contains(&name.to_lowercase()) {
            name = format!("{} {}", base, n);
            n += 1;
        }
        comp["name"] = json!(name);
        names.insert(name.to_lowercase());
        made.push(workspace.add_comp(Some(comp), None));
    }

    // The data sources they read that this engine has none of that name for.
    let have: HashSet<String> = workspace.with(|d| list(g(d, "sources")).iter().map(|s| py::str_or_blank(g(s, "name")).to_lowercase()).collect());
    let mut sources = vec![];
    for s in list(g(&data, "sources")) {
        if s.is_object() && !have.contains(&py::str_or_blank(g(s, "name")).to_lowercase()) {
            let mut m = Map::new();
            for (k, v) in s.as_object().unwrap() {
                if k != "id" {
                    m.insert(k.clone(), v.clone());
                }
            }
            sources.push(replace(&Value::Object(m), &mapping));
        }
    }
    crate::log().info(format!("Imported {} graphic(s) with {} new file(s)", made.len(), added.len()));
    Ok(json!({"assets": added, "comps": made, "sources": sources, "job": null, "imported": true}))
}

/// Puts the files (in the zip under root) into the workspace, the ones it
/// doesn't have yet. Returns ({old path: new path}, [the files added]).
pub fn bring_files<Rd: Read + Seek>(
    z: &mut zip::ZipArchive<Rd>,
    root: &str,
    files: &[Value],
    ws: &Workspace,
    assets: &Assets,
) -> R<(HashMap<String, String>, Vec<String>)> {
    let members: HashMap<String, String> = ziputil::names(z)
        .into_iter()
        .filter(|n| n.starts_with(root) && !n.ends_with('/'))
        .map(|n| (n[root.len()..].to_string(), n))
        .collect();
    let mut mapping: HashMap<String, String> = HashMap::new();
    let mut added: Vec<String> = vec![];
    for rel in files {
        let rel = py::str_any(rel).replace('\\', "/");
        if rel.starts_with("library/") {
            // A font: every workspace shares them; one of that name is kept as it is.
            let Some(member) = members.get(&rel) else { continue };
            let dest = match assets.path_of(&rel) {
                Some(d) => d,
                None => {
                    let (new_rel, d) = ws.unique_asset(py::basename(&rel), "fonts");
                    mapping.insert(rel.clone(), new_rel);
                    d
                }
            };
            if !dest.exists() {
                extract(z, member, &dest)?;
                added.push(mapping.get(&rel).cloned().unwrap_or(rel.clone()));
            }
            continue;
        }
        let Some(mut dest) = ws.asset_path(&rel) else { continue };
        let folder = rel.rsplit_once('/').map(|x| x.0.to_string()).unwrap_or_default();
        if rel.to_lowercase().ends_with(".json") && folder != "assets" {
            // A Lottie animation: its folder goes together.
            let mut group: Vec<String> = members.keys().filter(|m| m.starts_with(&format!("{}/", folder))).cloned().collect();
            group.sort();
            if group.is_empty() {
                continue;
            }
            if group.iter().all(|m| same(z, &members[m], ws.asset_path(m).as_deref())) {
                continue; // (already here)
            }
            let mut twin_folder = None;
            for n in 2..100 {
                let cand = format!("{}-{}", folder, n);
                if ws.asset_path(&cand).is_some_and(|p| p.is_dir())
                    && group.iter().all(|m| same(z, &members[m], ws.asset_path(&format!("{}{}", cand, &m[folder.len()..])).as_deref()))
                {
                    twin_folder = Some(cand);
                    break;
                }
            }
            if let Some(t) = twin_folder {
                mapping.insert(rel.clone(), format!("{}{}", t, &rel[folder.len()..]));
                continue;
            }
            let mut new_folder = folder.clone();
            if ws.asset_path(&folder).is_some_and(|p| p.exists()) {
                let dir = folder.rsplit_once('/').map(|x| x.0).unwrap_or("");
                let parent = dir.get("assets".len()..).unwrap_or("").trim_start_matches('/').to_string();
                new_folder = ws.unique_asset(py::basename(&folder), &parent).0;
            }
            for m in &group {
                let target = format!("{}{}", new_folder, &m[folder.len()..]);
                if let Some(p) = ws.asset_path(&target) {
                    extract(z, &members[m], &p)?;
                }
            }
            let new_rel = format!("{}{}", new_folder, &rel[folder.len()..]);
            mapping.insert(rel.clone(), new_rel.clone());
            added.push(new_rel);
            continue;
        }
        let Some(member) = members.get(&rel).cloned() else { continue };
        if dest.exists() {
            if same(z, &member, Some(&dest)) {
                continue;
            }
            if let Some(t) = twin(z, &member, &rel, ws) {
                mapping.insert(rel.clone(), t); // (imported before, under a new name)
                continue;
            }
            let dir = rel.rsplit_once('/').map(|x| x.0).unwrap_or("");
            let sub = dir.get("assets".len()..).unwrap_or("").trim_start_matches('/').to_string();
            let (new_rel, d) = ws.unique_asset(py::basename(&rel), &sub);
            mapping.insert(rel.clone(), new_rel);
            dest = d;
        }
        extract(z, &member, &dest)?;
        added.push(mapping.get(&rel).cloned().unwrap_or(rel.clone()));
    }
    Ok((mapping, added))
}

/// Composer's paste from a graphic in another workspace: the files the
/// layers use come over too. Returns (the layers, pointing at the files here, [the files added]).
pub fn bring_layers(src_folder: &Path, workspace: &Workspace, assets: &Assets, layers: &Value) -> R<(Value, Vec<String>)> {
    let src_assets = src_folder.join("assets");
    let mut used = BTreeSet::new();
    walk_assets(layers, &mut used);
    let mut buf = std::io::Cursor::new(Vec::new());
    let mut files = vec![];
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let mut written = HashSet::new();
        for rel in used.iter().filter(|r| r.starts_with("assets/")) {
            let Some(path) = crate::project::asset_path_in(src_folder, rel).filter(|p| p.is_file()) else { continue };
            files.push(json!(rel));
            let group = match lottie_folder(rel, &path, &src_assets) {
                Some(folder) => crate::util::walk_files(&folder, &|_| false),
                None => vec![path],
            };
            for full in group {
                let member = format!("files/assets/{}", crate::util::rel_slash(&full, &src_assets));
                if written.insert(member.clone()) {
                    ziputil::write_file(&mut z, &full, &member, Stored)?;
                }
            }
        }
        z.finish()?;
    }
    buf.set_position(0);
    let mut z = zip::ZipArchive::new(buf)?;
    let (mapping, added) = bring_files(&mut z, "files/", &files, workspace, assets)?;
    if !added.is_empty() {
        crate::log().info(format!("Pasted layers brought {} file(s) from another workspace", added.len()));
    }
    Ok((replace(layers, &mapping), added))
}
