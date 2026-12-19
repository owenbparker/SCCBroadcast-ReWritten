//! Port of apps/gfxengine/gfxengine/assets.py: the asset files, listing
//! them, and taking in new ones (each kind of file the way it needs: design
//! files become graphics through the importers, videos are converted, zips
//! unpacked, fonts go in the shared library, data files become sources,
//! .sccgfx graphics files are imported).

use crate::error::{key, val, Error, R};
use crate::fonts as fontnames;
use crate::media::{self, Jobs};
use crate::project::Workspace;
use crate::py::{self, g, list};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const IMAGE_EXTS: [&str; 8] = [".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".avif", ".bmp"];
pub const AE_PROJECTS: [&str; 2] = [".aep", ".aepx"];

pub fn refused(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".aet" => "After Effects templates can't be played directly: export Lottie (.json) or render a .mov.",
        ".ai" => "Illustrator files can't be used directly: export them as SVG or PNG.",
        ".prproj" => "Premiere projects can't be used directly: export the video (.mp4 or .mov) instead.",
        _ => return None,
    })
}

fn ends(low: &str, exts: &[&str]) -> bool {
    exts.iter().any(|e| low.ends_with(e))
}

pub fn kind_of(name: &str) -> &'static str {
    let low = name.to_lowercase();
    if ends(&low, &IMAGE_EXTS) {
        "image"
    } else if ends(&low, &media::VIDEO_EXTS) {
        "video"
    } else if ends(&low, &media::AUDIO_EXTS) {
        "audio"
    } else if fontnames::is_font(&low) {
        "font"
    } else if ends(&low, &[".json", ".lottie"]) {
        "lottie"
    } else if ends(&low, &AE_PROJECTS) {
        "aep"
    } else if ends(&low, &[".csv", ".tsv", ".txt", ".xlsx", ".xlsm"]) {
        "data"
    } else if ends(&low, &[".psd", ".psb"]) {
        "psd"
    } else {
        "other"
    }
}

fn result() -> Value {
    json!({"assets": [], "comps": [], "sources": [], "job": null})
}

fn push(v: &mut Value, k: &str, x: Value) {
    if let Some(a) = v[k].as_array_mut() {
        a.push(x);
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// What a background job calls for each file it makes (Composer's Import:
/// a graphic of it).
pub type Then = Option<Arc<dyn Fn(&str) -> Vec<Value> + Send + Sync>>;

/// A workspace's files, and the font library every workspace shares
/// (library/fonts, served as library/...).
pub struct Assets {
    pub ws: Arc<Workspace>,
    pub jobs: Arc<Jobs>,
    pub library_dir: Option<PathBuf>,
    meta: Mutex<Map<String, Value>>,
    library_meta: Mutex<Map<String, Value>>,
}

impl Assets {
    pub fn new(ws: Arc<Workspace>, jobs: Arc<Jobs>, library_dir: Option<PathBuf>) -> Arc<Assets> {
        let meta = media::load_meta(&ws.assets_dir);
        let library_meta = library_dir.as_deref().map(media::load_meta).unwrap_or_default();
        let a = Arc::new(Assets { ws, jobs, library_dir, meta: Mutex::new(meta), library_meta: Mutex::new(library_meta) });
        if let Some(lib) = &a.library_dir {
            let _ = std::fs::create_dir_all(lib.join("fonts"));
            a.share_fonts();
        }
        a
    }

    /// Fonts added to a workspace before the library existed go into it too.
    fn share_fonts(&self) {
        let lib = self.library_dir.as_ref().unwrap().join("fonts");
        let mut have: std::collections::HashSet<String> = crate::util::listdir(&lib).iter().map(|f| f.to_lowercase()).collect();
        for path in crate::util::walk_files(&self.ws.assets_dir, &|_| false) {
            let f = file_name(&path);
            if fontnames::is_font(&f) && !have.contains(&f.to_lowercase()) {
                let _ = std::fs::copy(&path, lib.join(&f));
                have.insert(f.to_lowercase());
            }
        }
    }

    /// A file on disk for "assets/..." (this workspace) or "library/..." (shared).
    pub fn path_of(&self, rel: &str) -> Option<PathBuf> {
        let rel = rel.replace('\\', "/");
        if let (Some(rest), Some(lib)) = (rel.strip_prefix("library/"), &self.library_dir) {
            let p = scc_core::paths::safe_join_any(lib, rest)?;
            return (p.starts_with(lib) && p != *lib).then_some(p);
        }
        self.ws.asset_path(&rel)
    }

    /// Cached facts about a file (font names, video length...), by size and time.
    fn meta_of(&self, rel: &str, path: &Path) -> std::io::Result<Value> {
        let st = std::fs::metadata(path)?;
        let k = format!("{}:{}", st.len(), crate::util::mtime(path) as i64);
        let lib = rel.starts_with("library/");
        let store = if lib { &self.library_meta } else { &self.meta };
        if let Some(c) = store.lock().get(rel) {
            if g(c, "key") == k.as_str() {
                return Ok(c.clone());
            }
        }
        let kind = kind_of(rel);
        let mut entry = json!({"key": k});
        if kind == "font" {
            merge(&mut entry, &fontnames::names(path));
        } else if kind == "video" {
            let info = media::probe(path);
            merge(&mut entry, &info);
            entry["playable"] = json!(media::playable(path, Some(&info)));
        } else if kind == "image" && !rel.to_lowercase().ends_with(".svg") {
            if let Ok((w, h)) = image::image_dimensions(path) {
                entry["width"] = json!(w);
                entry["height"] = json!(h);
            }
        }
        let mut s = store.lock();
        s.insert(rel.to_string(), entry.clone());
        let dir = if lib { self.library_dir.clone().unwrap() } else { self.ws.assets_dir.clone() };
        media::save_meta(&dir, &s);
        Ok(entry)
    }

    pub fn list(&self) -> Vec<Value> {
        let mut out = vec![];
        let mut roots = vec![(self.ws.assets_dir.clone(), "assets")];
        if let Some(l) = &self.library_dir {
            roots.push((l.clone(), "library"));
        }
        for (root, prefix) in roots {
            for path in crate::util::walk_files(&root, &|d| d.starts_with('.')) {
                let f = file_name(&path);
                if f.starts_with('.') || f.ends_with(".part") {
                    continue;
                }
                if prefix == "assets" && fontnames::is_font(&f) && self.library_dir.is_some() {
                    continue; // (fonts are in the library)
                }
                let rel = format!("{}/{}", prefix, crate::util::rel_slash(&path, &root));
                let dir = rel.rsplit_once('/').map(|x| x.0).unwrap_or("");
                let folder_name = dir[prefix.len().min(dir.len())..].trim_start_matches('/').to_string();
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                let mut entry = json!({"path": rel, "name": f, "kind": kind_of(&f), "size": size,
                                       "folder": if prefix == "library" { "fonts (every workspace)".to_string() } else { folder_name },
                                       "shared": prefix == "library"});
                match self.meta_of(&rel, &path) {
                    Ok(meta) => {
                        if let Some(o) = meta.as_object() {
                            for (k, v) in o {
                                if k != "key" {
                                    entry[k] = v.clone();
                                }
                            }
                        }
                    }
                    Err(_) => continue,
                }
                out.push(entry);
            }
        }
        out
    }

    /// [{"postscript", "family", "style", "path", "aliases"}] for every font.
    pub fn fonts(&self) -> Vec<Value> {
        self.list()
            .into_iter()
            .filter(|a| g(a, "kind") == "font")
            .map(|a| {
                let aliases = if py::truthy(g(&a, "aliases")) { a["aliases"].clone() } else { json!([g(&a, "postscript")]) };
                json!({"postscript": g(&a, "postscript"), "family": g(&a, "family"), "style": g(&a, "style"),
                       "path": a["path"], "aliases": aliases})
            })
            .collect()
    }

    // --- adding --------------------------------------------------------

    /// Takes in an uploaded file (already saved at src_path, which this moves or removes).
    pub fn add(self: &Arc<Self>, name: &str, src_path: &Path, fps: Option<f64>, graphic: bool, comp: Option<&str>, then: Then) -> R<Value> {
        let ext = py::ext_lower(&name.to_lowercase());
        if let Some(msg) = refused(&ext) {
            if !graphic {
                let _ = std::fs::remove_file(src_path);
                return Err(val(msg));
            }
        }
        let kind = kind_of(name);
        let mut res = result();
        if ext == crate::share::EXT || (ext == ".zip" && crate::share::is_package(src_path)) {
            // Graphics exported from a GFX Engine (or an Export HTML zip), with their files.
            let r = crate::share::import_package(src_path, &self.ws, self);
            if src_path.exists() {
                let _ = std::fs::remove_file(src_path);
            }
            return r.map_err(|e| match e {
                Error::Value(m) if !m.is_empty() => Error::Value(m),
                _ => val(format!("{} isn't a GFX Engine graphics file", py::basename(name))),
            });
        }
        if kind == "aep" {
            return self.aep(name, src_path, graphic, comp);
        }
        let importers = crate::importers::get();
        let mut graphic = graphic;
        if ext == ".gtzip" || (graphic && ext == ".zip" && importers.is_gt(src_path)) {
            graphic = true; // a vMix title is always a graphic
        } else if graphic && (kind == "video" || kind == "lottie" || ext == ".zip") {
            // Composer's Import of moving pictures: added as usual, then a graphic of each.
            let me = self.clone();
            let then: Then = Some(Arc::new(move |rel: &str| me.graphic_of(rel)));
            let mut r = self.add(name, src_path, fps, false, None, then)?;
            let made: Vec<Value> = list(&r["assets"]).iter().flat_map(|rel| self.graphic_of(&py::pystr(rel))).collect();
            for c in made {
                push(&mut r, "comps", c);
            }
            if r["job"].is_null() && list(&r["comps"]).is_empty() {
                return Err(val(format!("{} has no video or Lottie animation in it", py::basename(name))));
            }
            return Ok(r);
        }
        if kind == "psd" || graphic || ext == ".fig" {
            let folder = crate::importers::Folder(self.ws.assets_dir.clone());
            let made = importers.import_file(src_path, &folder, py::basename(name));
            if src_path.exists() {
                let _ = std::fs::remove_file(src_path);
            }
            let made = made?;
            for c in made.comps {
                let c = self.ws.add_comp(Some(c), None);
                push(&mut res, "comps", c);
            }
            if !made.notes.is_empty() {
                res["notes"] = json!(made.notes);
            }
            let mut have = std::collections::HashSet::new();
            for f in self.fonts() {
                for a in [g(&f, "postscript"), g(&f, "family")].into_iter().chain(list(g(&f, "aliases")).iter()) {
                    if py::truthy(a) {
                        have.insert(py::pystr(a));
                    }
                }
            }
            let mut missing: Vec<String> = made.fonts.into_iter().filter(|f| !have.contains(f)).collect();
            if !missing.is_empty() && self.library_dir.is_some() {
                let kit = crate::adobefonts::Kit::new(self.library_dir.as_deref());
                let adobe = crate::adobefonts::known_names(&crate::adobefonts::all_fonts(Some(&kit)));
                missing.retain(|f| !adobe.contains(&crate::adobefonts::norm(f)));
            }
            if !missing.is_empty() {
                let installed = crate::sysfonts::known_names(&crate::sysfonts::shared(self.library_dir.as_deref()).fonts());
                missing.retain(|f| !installed.contains(&f.to_lowercase()));
            }
            if !missing.is_empty() {
                crate::log().warn(format!("{} uses fonts that aren't added yet: {}", py::basename(name), missing.join(", ")));
            }
            res["missing_fonts"] = json!(missing);
            return Ok(res);
        }
        if ext == ".zip" || ext == ".lottie" {
            return self.zip(name, src_path, fps, then);
        }
        if kind == "video" {
            let info = media::probe(src_path);
            if !media::playable(src_path, Some(&info)) {
                return Ok(self.convert(name, src_path, info, then));
            }
        }
        let (rel, dest) = if kind == "font" && self.library_dir.is_some() {
            self.library_file(name)
        } else {
            self.ws.unique_asset(name, if kind == "font" { "fonts" } else { "" })
        };
        crate::util::move_path(src_path, &dest)?;
        push(&mut res, "assets", json!(rel));
        if kind == "data" {
            push(&mut res, "sources", json!({"name": py::stem(name), "type": "file", "path": rel}));
        }
        Ok(res)
    }

    /// library/fonts/<name> (replacing a font of the same name).
    fn library_file(&self, name: &str) -> (String, PathBuf) {
        let base: String = py::basename(name).chars().map(|ch| if ch.is_alphanumeric() || " -_.()".contains(ch) { ch } else { '_' }).collect();
        let base = base.trim();
        let base = if base.is_empty() { "font" } else { base };
        (format!("library/fonts/{}", base), self.library_dir.as_ref().unwrap().join("fonts").join(base))
    }

    pub fn delete(&self, rel: &str) -> R<()> {
        let path = self.path_of(rel).filter(|p| p.exists()).ok_or_else(|| key("No such file"))?;
        if path.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
        Ok(())
    }

    fn convert(self: &Arc<Self>, name: &str, src_path: &Path, info: Value, then: Then) -> Value {
        let alpha = py::truthy(g(&info, "alpha"));
        let (rel, dest) = self.ws.unique_asset(&format!("{}{}", py::stem(name), if alpha { ".webm" } else { ".mp4" }), "");
        let dest_base = PathBuf::from(crate::py::splitext(&dest.to_string_lossy()).0);
        let src = src_path.to_path_buf();
        let ws = self.ws.clone();
        let nm = name.to_string();
        let rel2 = rel.clone();
        crate::log().info(format!(
            "Converting {} ({}, {}) ...",
            name,
            if alpha { "see-through" } else { "video" },
            py::pystr(g(&info, "codec"))
        ));
        let job = self.jobs.start(
            &format!("Converting {}", name),
            Box::new(move |progress| {
                let out = media::convert(&src, &dest_base, Some(alpha), None, progress, false);
                let _ = std::fs::remove_file(&src);
                let out = out?;
                ws.touch_assets();
                crate::log().info(format!("Converted {} to {}", nm, file_name(&out)));
                let comps = then.map(|t| t(&rel2)).unwrap_or_default();
                Ok(json!({"assets": [rel2], "comps": comps}))
            }),
        );
        json!({"assets": [], "comps": [], "sources": [], "job": job})
    }

    // --- After Effects ----------------------------------------------------------

    fn aep(self: &Arc<Self>, name: &str, src_path: &Path, graphic: bool, comp: Option<&str>) -> R<Value> {
        if crate::aerender::aerender_path().is_none() {
            let _ = std::fs::remove_file(src_path);
            return Err(val(crate::aerender::NOT_INSTALLED));
        }
        let folder = self.ws.folder.join(".aep");
        std::fs::create_dir_all(&folder)?;
        let re = regex::Regex::new(r"[^\w\- ().]+").unwrap();
        let base = re.replace_all(py::basename(name), "_").trim().to_string();
        let base = if base.is_empty() { "project.aep".to_string() } else { base };
        let (stem, ext) = py::splitext(&base);
        let (mut n, mut file) = (1, base.clone());
        while folder.join(&file).exists() {
            n += 1;
            file = format!("{}-{}{}", stem, n, ext);
        }
        crate::util::move_path(src_path, &folder.join(&file))?;
        let found = crate::aerender::comps(&folder.join(&file));
        if comp.is_none() && found.len() > 1 {
            return Ok(json!({"assets": [], "comps": [], "sources": [], "job": null, "aep": {"file": file, "comps": found}}));
        }
        let pick = comp.map(String::from).or_else(|| found.first().cloned());
        self.render_aep(&file, pick.as_deref(), graphic)
    }

    /// Renders a composition of a kept After Effects project as see-through video, in the background.
    pub fn render_aep(self: &Arc<Self>, file: &str, comp: Option<&str>, graphic: bool) -> R<Value> {
        let folder = self.ws.folder.join(".aep");
        let aep = folder.join(py::basename(file));
        if !aep.is_file() {
            return Err(val("That After Effects project isn't here any more: add it again"));
        }
        if crate::aerender::aerender_path().is_none() {
            return Err(val(crate::aerender::NOT_INSTALLED));
        }
        let label = comp.map(String::from).unwrap_or_else(|| py::stem(file));
        let me = self.clone();
        let comp = comp.map(String::from);
        let lbl = label.clone();
        let job = self.jobs.start(
            &format!("Rendering {} in After Effects", label),
            Box::new(move |progress| {
                let out_dir = crate::util::mkdtemp("gfx-aep-", Some(&folder))?;
                let r = (|| -> R<String> {
                    let mov = crate::aerender::render(&aep, &out_dir, comp.as_deref(), &|p| progress(p * 0.7))?;
                    let info = media::probe(&mov);
                    let alpha = py::truthy(g(&info, "alpha"));
                    let (rel, dest) = me.ws.unique_asset(&format!("{}{}", lbl, if alpha { ".webm" } else { ".mp4" }), "");
                    let base = PathBuf::from(py::splitext(&dest.to_string_lossy()).0);
                    media::convert(&mov, &base, Some(alpha), None, &|p| progress(70.0 + p * 0.3), false)?;
                    Ok(rel)
                })();
                crate::util::rmtree(&out_dir);
                let rel = r?;
                me.ws.touch_assets();
                crate::log().info(format!("Rendered {} from After Effects to {}", lbl, rel));
                let comps = if graphic { me.graphic_of(&rel) } else { vec![] };
                Ok(json!({"assets": [rel], "comps": comps}))
            }),
        );
        Ok(json!({"assets": [], "comps": [], "sources": [], "job": job}))
    }

    /// A new graphic playing one video or Lottie file (Composer's Import).
    pub fn graphic_of(&self, rel: &str) -> Vec<Value> {
        let kind = kind_of(rel);
        let Some(path) = self.path_of(rel).filter(|p| p.is_file()) else { return vec![] };
        if kind != "video" && kind != "lottie" {
            return vec![];
        }
        let (w, h, alpha) = if kind == "video" {
            let info = media::probe(&path);
            (py::f64_of(g(&info, "width")), py::f64_of(g(&info, "height")), py::truthy(g(&info, "alpha")))
        } else {
            let (w, h) = lottie_size(&path);
            (w as f64, h as f64, true)
        };
        let comp = crate::importers::get().media_comp(&py::stem(rel), kind, rel, w, h, !alpha);
        vec![self.ws.add_comp(Some(comp), None)]
    }

    fn zip(self: &Arc<Self>, name: &str, src_path: &Path, fps: Option<f64>, then: Then) -> R<Value> {
        let mut res = result();
        let tmp = crate::util::mkdtemp("gfx-zip-", None)?;
        let unpacked = (|| -> R<()> {
            let f = std::fs::File::open(src_path)?;
            let mut z = zip::ZipArchive::new(f)?;
            for member in ziputil_names(&z) {
                let ok = scc_core::paths::safe_join_any(&tmp, &member).is_some_and(|t| t.starts_with(&tmp) && t != tmp);
                if !ok {
                    return Err(val(format!("Unexpected file in the zip: {}", member)));
                }
            }
            crate::ziputil::extract_all(&mut z, &tmp)?;
            Ok(())
        })();
        let _ = std::fs::remove_file(src_path);
        if let Err(e) = unpacked {
            crate::util::rmtree(&tmp);
            return Err(e);
        }
        let files: Vec<PathBuf> = crate::util::walk_files(&tmp, &|d| d.starts_with("__MACOSX") || d.starts_with('.'))
            .into_iter()
            .filter(|p| {
                let n = file_name(p);
                !n.starts_with("._") && !n.starts_with('.')
            })
            .collect();
        // A PNG sequence (frame_00001.png ...) becomes one see-through video.
        let seq_re = regex::RegexBuilder::new(r"^(.*?)(\d{3,})\.(png|tga|tif|tiff)$").case_insensitive(true).build().unwrap();
        type Seq = ((PathBuf, String, usize, String), Vec<PathBuf>);
        let mut seqs: Vec<Seq> = vec![];
        for f in &files {
            if let Some(m) = seq_re.captures(&file_name(f)) {
                let k = (f.parent().unwrap().to_path_buf(), m[1].to_string(), m[2].len(), m[3].to_string());
                match seqs.iter_mut().find(|(x, _)| *x == k) {
                    Some((_, v)) => v.push(f.clone()),
                    None => seqs.push((k, vec![f.clone()])),
                }
            }
        }
        seqs.retain(|(_, v)| v.len() >= 10);
        let mut in_seq: std::collections::HashSet<PathBuf> = seqs.iter().flat_map(|(_, v)| v.iter().cloned()).collect();
        let lottie = files.iter().find(|f| f.to_string_lossy().to_lowercase().ends_with(".json") && is_lottie(f)).cloned();
        if let (Some(lottie), true) = (&lottie, name.to_lowercase().ends_with(".lottie")) {
            // dotLottie: animations/<id>.json, its pictures beside that folder.
            let (rel_dir, dest_dir) = self.ws.unique_asset(&py::stem(name), "");
            crate::util::copy_tree_filtered(&tmp, &dest_dir, &|n| !(n == "__MACOSX" || n.starts_with('.') || n.to_lowercase().ends_with(".json")))?;
            let dest = dest_dir.join(file_name(lottie));
            std::fs::copy(lottie, &dest)?;
            relink_dotlottie(&dest);
            for sub in ["animations", "a"] {
                let d = dest_dir.join(sub);
                if d.is_dir() && crate::util::listdir(&d).is_empty() {
                    let _ = std::fs::remove_dir(&d);
                }
            }
            push(&mut res, "assets", json!(format!("{}/{}", rel_dir, file_name(lottie))));
            crate::util::rmtree(&tmp);
            return Ok(res);
        }
        if let Some(lottie) = &lottie {
            // Keep the animation's folder together: it refers to its images by path.
            let (rel_dir, dest_dir) = self.ws.unique_asset(&py::stem(name), "");
            let dir = lottie.parent().unwrap();
            crate::util::copy_tree(dir, &dest_dir)?;
            push(&mut res, "assets", json!(format!("{}/{}", rel_dir, file_name(lottie))));
            for f in &files {
                if f.starts_with(dir) && f != dir {
                    in_seq.insert(f.clone());
                }
            }
        }
        for ((_, prefix, _, ext), frames) in seqs.iter_mut() {
            frames.sort();
            let label = prefix.trim_matches([' ', '_', '-']).to_string();
            let label = if label.is_empty() { py::stem(name) } else { label };
            let (rel, dest) = self.ws.unique_asset(&format!("{}.webm", label), "");
            let seq_tmp = crate::util::mkdtemp("gfx-seq-", None)?;
            // Number the frames from 0 with no gaps, as FFmpeg reads them.
            for (i, f) in frames.iter().enumerate() {
                std::fs::copy(f, seq_tmp.join(format!("f{:06}.{}", i, ext)))?;
            }
            let ws = self.ws.clone();
            let count = frames.len();
            let then = then.clone();
            let ext = ext.clone();
            let fps_v = fps.filter(|f| *f != 0.0);
            let job_rel = rel.clone();
            let job = self.jobs.start(
                &format!("Making video from {} frames", frames.len()),
                Box::new(move |progress| {
                    let base = PathBuf::from(py::splitext(&dest.to_string_lossy()).0);
                    let r = media::convert(&seq_tmp.join(format!("f%06d.{}", ext)), &base, Some(true), fps_v, progress, true);
                    crate::util::rmtree(&seq_tmp);
                    r?;
                    ws.touch_assets();
                    crate::log().info(format!("Made {} from {} frames", job_rel, count));
                    let comps = then.map(|t| t(&job_rel)).unwrap_or_default();
                    Ok(json!({"assets": [job_rel], "comps": comps}))
                }),
            );
            res["job"] = json!(job);
        }
        for f in &files {
            if in_seq.contains(f) {
                continue;
            }
            let fname = file_name(f);
            let kind = kind_of(&fname);
            if ["image", "font", "video", "audio", "lottie", "data"].contains(&kind) {
                let (rel, dest) = if kind == "font" && self.library_dir.is_some() {
                    self.library_file(&fname)
                } else {
                    self.ws.unique_asset(&fname, if kind == "font" { "fonts" } else { "" })
                };
                std::fs::copy(f, &dest)?;
                push(&mut res, "assets", json!(rel));
            }
        }
        crate::util::rmtree(&tmp);
        Ok(res)
    }
}

fn ziputil_names<R: std::io::Read + std::io::Seek>(z: &zip::ZipArchive<R>) -> Vec<String> {
    crate::ziputil::names(z)
}

fn merge(entry: &mut Value, from: &Value) {
    if let Some(o) = from.as_object() {
        for (k, v) in o {
            entry[k] = v.clone();
        }
    }
}

fn is_lottie(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut buf = vec![0u8; 4096 * 4];
    let n = std::io::Read::read(&mut f, &mut buf).unwrap_or(0);
    let head: String = match std::str::from_utf8(&buf[..n]) {
        Ok(s) => s.chars().take(4096).collect(),
        Err(e) if e.valid_up_to() > 0 && n == buf.len() => std::str::from_utf8(&buf[..e.valid_up_to()]).unwrap().chars().take(4096).collect(),
        Err(_) => return false,
    };
    head.contains("\"layers\"") || (head.contains("\"v\"") && head.contains("\"fr\""))
}

/// (width, height) a Lottie animation was made at.
pub fn lottie_size(path: &Path) -> (i64, i64) {
    let Some(d) = std::fs::read_to_string(path).ok().and_then(|t| scc_core::pyjson::loads(&t).ok()) else { return (0, 0) };
    if !d.is_object() {
        return (0, 0);
    }
    let w = py::int_or(g(&d, "w"), 0).unwrap_or(0);
    let h = py::int_or(g(&d, "h"), 0).unwrap_or(0);
    (w, h)
}

/// A dotLottie's animation names its pictures from the package's root ("/images/"): made relative.
fn relink_dotlottie(anim: &Path) {
    let Some(mut d) = std::fs::read_to_string(anim).ok().and_then(|t| scc_core::pyjson::loads(&t).ok()) else { return };
    let mut changed = false;
    if let Some(a) = d.get_mut("assets").and_then(Value::as_array_mut) {
        for x in a.iter_mut() {
            if x.is_object() && py::truthy(g(x, "p")) && !py::truthy(g(x, "e")) {
                if let Some(u) = x["u"].as_str().filter(|u| u.starts_with('/')) {
                    x["u"] = json!(u.trim_start_matches('/'));
                    changed = true;
                }
            }
        }
    }
    if changed {
        let _ = std::fs::write(anim, scc_core::pyjson::dumps_compact(&d));
    }
}
