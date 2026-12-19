//! Port of apps/gfxengine/gfxengine/wsshare.py: a whole workspace as one
//! file to take to another PC (Home > a workspace's Export, or Send to
//! another engine), and bringing one in (Home > Import).
//!
//! A .sccws file is a zip: `scc-ws.json` ({"format": "scc-ws", "version": 1,
//! "engine", "made", "name", "graphics", "teams", "library", "extras"}),
//! `workspace/...` (the workspace's folder) and `library/...` (the shared
//! files it uses). Importing NEVER changes what's here: the workspace comes
//! in as a new one, and isn't opened; teams are added when there's none of
//! that name (and game) here.

use crate::error::{val, Error, R};
use crate::py::{self, g, list};
use crate::teams::Teams;
use crate::workspaces::Workspaces;
use crate::ziputil;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zip::CompressionMethod::{Deflated, Stored};

pub const EXT: &str = ".sccws";
pub const MANIFEST: &str = "scc-ws.json";
pub const FORMAT: &str = "scc-ws";
pub const SKIP_DIRS: [&str; 2] = [".uploads", "__pycache__"];
pub const STORED: [&str; 11] = [".mp4", ".webm", ".mov", ".png", ".jpg", ".jpeg", ".webp", ".gif", ".avif", ".zip", ".woff2"];

pub type ExportFn = Arc<dyn Fn() -> Result<Value, String> + Send + Sync>;
pub type ImportFn = Arc<dyn Fn(&Value) -> Result<Value, String> + Send + Sync>;

/// key -> (export() -> data or null, import(data) -> a short report): things
/// that aren't the engine's, added by the app around it.
static EXTRAS: Mutex<Vec<(String, ExportFn, ImportFn)>> = Mutex::new(Vec::new());

pub fn register_extra(key: &str, export: ExportFn, import: ImportFn) {
    let mut e = EXTRAS.lock();
    e.retain(|(k, _, _)| k != key);
    e.push((key.to_string(), export, import));
}

/// `EXTRAS.clear()`.
pub fn clear_extras() {
    EXTRAS.lock().clear();
}

fn strings(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(o) => o.values().for_each(|x| strings(x, out)),
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::String(s) => {
            out.insert(s.clone());
        }
        _ => {}
    }
}

/// Every "font" value (text layers, Global, HUD looks...).
fn font_names(v: &Value, out: &mut HashSet<String>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                match x {
                    Value::String(s) if ["font", "fontFamily", "font_family"].contains(&k.as_str()) && !s.is_empty() => {
                        out.insert(s.clone());
                    }
                    _ => font_names(x, out),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| font_names(x, out)),
        _ => {}
    }
}

/// library_dir/... on disk for "library/...", or None (never outside it).
fn lib_path(library_dir: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let rest = rel.strip_prefix("library/")?;
    let p = scc_core::paths::safe_join_any(library_dir, rest)?;
    (p.starts_with(library_dir) && p != library_dir).then_some(p)
}

/// A file name Windows takes, plain ASCII.
pub fn safe_name(name: &str, fallback: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let n: String = name.replace('·', "-").nfkd().filter(|c| c.is_ascii()).collect();
    let n = regex::Regex::new(r#"[\\/:*?"<>|;]+"#).unwrap().replace_all(&n, " ");
    let n = py::squash_ws(&n);
    let n = py::cut(&n, 80).trim().to_string();
    if n.is_empty() {
        fallback.to_string()
    } else {
        n
    }
}

fn skip_file(n: &str) -> bool {
    let l = n.to_lowercase();
    l.ends_with(".tmp") || l.ends_with(".part") || l.starts_with("project.json.")
}

// --- export -------------------------------------------------------------------------

/// Writes the .sccws for the workspace in folder to out_path.
pub fn build(folder: &Path, project: &Value, library_dir: &Path, teams: &[Value], fonts: &[Value], out_path: &Path) -> R<()> {
    let mut all = BTreeSet::new();
    strings(project, &mut all);
    let mut refs: BTreeSet<String> = all.into_iter().filter(|s| s.starts_with("library/")).collect();
    for t in teams {
        let logo = py::or_str(g(t, "logo"));
        if logo.starts_with("library/") {
            refs.insert(logo);
        }
        for p in list(g(t, "players")) {
            let ph = py::or_str(g(p, "photo"));
            if ph.starts_with("library/") {
                refs.insert(ph);
            }
        }
    }
    let mut families = HashSet::new();
    font_names(project, &mut families);
    for f in fonts {
        let path = py::or_str(g(f, "path"));
        if !path.starts_with("library/") {
            continue;
        }
        let names: Vec<String> = match g(f, "aliases") {
            Value::Array(a) if !a.is_empty() => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
            _ => g(f, "postscript").as_str().map(|s| vec![s.to_string()]).unwrap_or_default(),
        };
        if names.iter().any(|n| families.contains(n)) {
            refs.insert(path);
        }
    }
    let mut extras = Map::new();
    let ex: Vec<(String, ExportFn, ImportFn)> = EXTRAS.lock().clone();
    for (k, exp, _) in ex {
        match exp() {
            Ok(d) if py::truthy(&d) => {
                extras.insert(k, d);
            }
            Ok(_) => {}
            Err(e) => crate::log().info(format!("Workspace export: couldn't add {} ({})", k, e)),
        }
    }
    let file = std::fs::File::create(out_path)?;
    let mut z = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let put = |z: &mut zip::ZipWriter<std::io::BufWriter<std::fs::File>>, full: &Path, arc: &str| -> R<()> {
        let l = arc.to_lowercase();
        ziputil::write_file(z, full, arc, if STORED.iter().any(|e| l.ends_with(e)) { Stored } else { Deflated })?;
        Ok(())
    };
    for full in crate::util::walk_files(folder, &|d| SKIP_DIRS.contains(&d) || d.starts_with(".deleted")) {
        let rel = crate::util::rel_slash(&full, folder);
        let n = full.file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
        if rel == "project.json" || skip_file(&n) {
            continue;
        }
        put(&mut z, &full, &format!("workspace/{}", rel))?;
    }
    ziputil::write_str(&mut z, "workspace/project.json", scc_core::pyjson::dumps_indent_utf8(project, 1).as_bytes(), Deflated)?;
    let mut library = vec![];
    for rel in &refs {
        if let Some(p) = lib_path(library_dir, rel).filter(|p| p.is_file()) {
            put(&mut z, &p, rel)?;
            library.push(rel.clone());
        }
    }
    let man = json!({"format": FORMAT, "version": 1, "engine": scc_core::VERSION, "made": scc_core::util::now() as i64,
                     "name": project.get("name").cloned().unwrap_or(json!("")),
                     "graphics": list(g(project, "compositions")).len(), "teams": teams, "library": library, "extras": extras});
    ziputil::write_str(&mut z, MANIFEST, scc_core::pyjson::dumps_indent_utf8(&man, 1).as_bytes(), Deflated)?;
    z.finish()?;
    Ok(())
}

// --- import -------------------------------------------------------------------------

fn sha1_reader(mut r: impl Read) -> Option<[u8; 20]> {
    use sha1::Digest;
    let mut h = sha1::Sha1::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = r.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(h.finalize().into())
}

fn same<Rd: Read + Seek>(z: &mut zip::ZipArchive<Rd>, member: &str, path: &Path) -> bool {
    if !path.is_file() || std::fs::metadata(path).ok().map(|m| m.len()) != ziputil::size(z, member) {
        return false;
    }
    let a = std::fs::File::open(path).ok().and_then(sha1_reader);
    let b = z.by_name(member).ok().and_then(sha1_reader);
    a.is_some() && a == b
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

fn not_ws() -> Error {
    val("That isn't a workspace file (.sccws)")
}

fn manifest<Rd: Read + Seek>(z: &mut zip::ZipArchive<Rd>) -> R<Value> {
    let raw = ziputil::read(z, MANIFEST).map_err(|_| not_ws())?;
    let text = String::from_utf8(raw).map_err(|e| val(e.to_string()))?;
    let data = scc_core::pyjson::loads(&text).map_err(|e| val(scc_core::pyjson::loads_error(&text).unwrap_or_else(|| e.to_string())))?;
    if !data.is_object() || g(&data, "format") != FORMAT {
        return Err(not_ws());
    }
    let v = py::int_or(g(&data, "version"), 1).ok_or_else(|| val(format!("invalid literal for int() with base 10: {}", py::repr_value(g(&data, "version")))))?;
    if v > 1 {
        return Err(val("That workspace was made by a newer version: update this one first"));
    }
    Ok(data)
}

pub fn read_manifest(path: &Path) -> R<Value> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    manifest(&mut z)
}

pub fn is_package(path: &Path) -> bool {
    let Ok(f) = std::fs::File::open(path) else { return false };
    let Ok(z) = zip::ZipArchive::new(f) else { return false };
    let found = z.file_names().any(|n| n == MANIFEST);
    found
}

/// The shared files: kept if here, a different one with that name -> a new name.
fn bring_library<Rd: Read + Seek>(z: &mut zip::ZipArchive<Rd>, files: &[Value], library_dir: &Path) -> R<(HashMap<String, String>, Vec<String>)> {
    let names: HashSet<String> = ziputil::names(z).into_iter().collect();
    let mut mapping = HashMap::new();
    let mut added = vec![];
    for rel in files {
        let rel = py::str_any(rel).replace('\\', "/");
        let Some(mut dest) = lib_path(library_dir, &rel) else { continue };
        if !names.contains(&rel) {
            continue;
        }
        if dest.exists() {
            if same(z, &rel, &dest) {
                continue;
            }
            let (base, ext) = py::splitext(&rel);
            let mut n = 2;
            let (new, cand) = loop {
                let cand = format!("{}-{}{}", base, n, ext);
                let Some(cpath) = lib_path(library_dir, &cand) else { break (None, cand) };
                if !cpath.exists() {
                    break (Some(cand.clone()), cand);
                }
                if same(z, &rel, &cpath) {
                    break (None, cand); // (brought in before)
                }
                n += 1;
            };
            match new {
                None => {
                    mapping.insert(rel.clone(), cand);
                    continue;
                }
                Some(new) => {
                    dest = lib_path(library_dir, &new).unwrap();
                    mapping.insert(rel.clone(), new);
                }
            }
        }
        extract(z, &rel, &dest)?;
        added.push(mapping.get(&rel).cloned().unwrap_or(rel));
    }
    Ok((mapping, added))
}

/// Adds the workspace in a .sccws as a new workspace (not opened).
/// Returns {"id", "name", "graphics", "teams", "files", "extras"}.
pub fn import_package(path: &Path, workspaces: &Workspaces, library_dir: &Path, teams: Option<&Teams>) -> R<Value> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    let man = manifest(&mut z)?;
    let raw = ziputil::read(&mut z, "workspace/project.json").map_err(|_| val("That workspace file has no workspace in it"))?;
    let text = String::from_utf8(raw).map_err(|e| val(e.to_string()))?;
    let project = scc_core::pyjson::loads(&text).map_err(|e| val(scc_core::pyjson::loads_error(&text).unwrap_or_else(|| e.to_string())))?;
    if !project.is_object() || !g(&project, "compositions").is_array() {
        return Err(val("That workspace file is damaged"));
    }
    let (mapping, added) = bring_library(&mut z, list(g(&man, "library")), library_dir)?;

    // A new folder (never one that's here), and a name that isn't taken.
    let raw_name = if py::truthy(g(&project, "name")) { g(&project, "name") } else { g(&man, "name") };
    let base = if py::truthy(raw_name) { py::str_any(raw_name) } else { "Imported workspace".into() };
    let base = py::cut(base.trim(), 80).trim().to_string();
    let base = if base.is_empty() { "Imported workspace".to_string() } else { base };
    let taken: HashSet<String> = workspaces.list().iter().map(|w| py::str_or_blank(g(w, "name")).trim().to_lowercase()).collect();
    let (mut name, mut n) = (base.clone(), 2);
    while taken.contains(&name.to_lowercase()) {
        name = format!("{} {}", base, n);
        n += 1;
    }
    let mut wid = workspaces.new_id(&name);
    let mut folder = workspaces.root.join(&wid);
    std::fs::create_dir_all(&workspaces.root)?;
    let tmp = crate::util::mkdtemp(&format!(".import-{}-", wid), Some(&workspaces.root))?;
    let mut project = project;
    let done = (|| -> R<()> {
        for m in ziputil::names(&z) {
            if !m.starts_with("workspace/") || m.ends_with('/') || m == "workspace/project.json" {
                continue;
            }
            let Some(dest) = scc_core::paths::safe_join_any(&tmp, &m["workspace/".len()..]).filter(|d| d.starts_with(&tmp) && *d != tmp) else {
                continue; // (a path out of the folder: never)
            };
            extract(&mut z, &m, &dest)?;
        }
        project = crate::share::replace(&project, &mapping);
        project["name"] = json!(name);
        let pic = py::or_str(g(&project, "picture"));
        if !pic.is_empty() && !tmp.join(&pic).is_file() {
            project["picture"] = json!("");
        }
        std::fs::write(tmp.join("project.json"), scc_core::pyjson::dumps_indent(&project, 1))?;
        if folder.exists() {
            wid = workspaces.new_id(&name);
            folder = workspaces.root.join(&wid);
        }
        std::fs::rename(&tmp, &folder)?;
        Ok(())
    })();
    if let Err(e) = done {
        crate::util::rmtree(&tmp);
        return Err(e);
    }
    drop(z);

    // Teams there's none of here (same name and game): added. Ones here: kept.
    let mut teams_added: Vec<Value> = vec![];
    if let Some(teams) = teams {
        if py::truthy(g(&man, "teams")) {
            let current = teams.list();
            let mut have: HashSet<(String, String)> = current.iter().map(crate::teams::key).collect();
            for t in list(g(&man, "teams")) {
                if !t.is_object() || py::or_str(g(t, "name")).trim().is_empty() {
                    continue;
                }
                let t = crate::share::replace(t, &mapping);
                let k = crate::teams::key(&t);
                if have.contains(&k) {
                    continue;
                }
                have.insert(k);
                teams_added.push(t);
            }
            if !teams_added.is_empty() {
                if teams.path.is_file() {
                    let backup = format!("{}.before-import-{}", teams.path.to_string_lossy(), scc_core::util::strftime("%Y%m%d-%H%M%S"));
                    let _ = crate::util::copy2(&teams.path, Path::new(&backup));
                }
                let mut all = current.clone();
                all.extend(teams_added.iter().cloned());
                teams.save(&all)?;
            }
        }
    }
    let mut extras = Map::new();
    let ex: Vec<(String, ExportFn, ImportFn)> = EXTRAS.lock().clone();
    if let Some(o) = g(&man, "extras").as_object() {
        for (k, data) in o {
            if let Some((_, _, imp)) = ex.iter().find(|(x, _, _)| x == k) {
                if py::truthy(data) {
                    match imp(data) {
                        Ok(r) => {
                            extras.insert(k.clone(), r);
                        }
                        Err(e) => {
                            crate::log().info(format!("Workspace import: couldn't bring in {} ({})", k, e));
                            extras.insert(k.clone(), json!({"error": e}));
                        }
                    }
                }
            }
        }
    }
    let graphics = list(g(&project, "compositions")).len();
    crate::log().info(format!(
        "Imported the workspace {} ({}): {} graphics, {} new teams, {} new shared files",
        name,
        wid,
        graphics,
        teams_added.len(),
        added.len()
    ));
    Ok(json!({"id": wid, "name": name, "graphics": graphics,
              "teams": teams_added.iter().map(|t| t["name"].clone()).collect::<Vec<_>>(), "files": added, "extras": extras}))
}

// --- straight to another engine -------------------------------------------------------

/// Hands a .sccws to another engine's Home > Import (http://PC:port). Returns its answer.
pub fn send(path: &Path, url: &str, name: &str, key_: &str) -> R<Value> {
    let url = url.trim_end_matches('/');
    if !regex::Regex::new(r"^https?://[^/]+$").unwrap().is_match(url) {
        return Err(val("That isn't an engine's address"));
    }
    let blob = std::fs::read(path)?;
    let mut headers = vec![
        ("X-Filename", scc_core::util::quote(&format!("{}{}", safe_name(name, "workspace"), EXT))),
        ("Content-Type", "application/octet-stream".to_string()),
    ];
    if !key_.is_empty() {
        headers.push(("X-SCC-Key", key_.trim().to_string()));
    }
    match crate::net::post(crate::net::lan_agent(), &format!("{}/api/workspaces/import", url), &headers, &blob, 600.0) {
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
            if code == 404 {
                return Err(val("The other PC's SCC Broadcast Engine is too old to take workspaces: update it"));
            }
            Err(val(format!("The other engine said: {}", msg.unwrap_or_else(|| code.to_string()))))
        }
        Err(e) => Err(val(format!("Couldn't reach the engine at {} ({})", url, e.reason()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_names() {
        assert_eq!(safe_name("Café · Finals: Day 1?", "workspace"), "Cafe - Finals Day 1");
        assert_eq!(safe_name("日本", "workspace"), "workspace");
    }
}
