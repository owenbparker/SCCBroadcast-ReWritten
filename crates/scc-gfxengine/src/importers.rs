//! The boundary to the document importers (psdimport, docimport, gtimport,
//! figimport, figkiwi), which are another crate's (`scc-gfximport`). The app
//! puts them in with [`set`]; until then they say they aren't available yet.
//!
//! The Python signatures they mirror:
//!
//! * `docimport.import_file(path, workspace, name)` -> `(comp or [comps],
//!   [fonts used], [notes]?)`: here [`Importers::import_file`] gets the
//!   uploaded file, the workspace's assets folder (for `unique_asset`) and the
//!   file's name, and gives `(comps, fonts, notes)`.
//! * `gtimport.is_gt(path)` -> bool: [`Importers::is_gt`].
//! * `docimport.media_comp(name, kind, rel, w, h, loop)` -> comp:
//!   [`Importers::media_comp`] (ported here as the default: it needs no
//!   importer).

use crate::error::{val, R};
use crate::py::{self, g, list};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `workspace.unique_asset(name, sub)`: what an importer may ask of the workspace.
pub trait AssetFolder {
    fn unique_asset(&self, name: &str, sub: &str) -> (String, PathBuf);
}

/// A workspace folder's assets (`<folder>/assets`).
pub struct Folder(pub PathBuf);

impl AssetFolder for Folder {
    fn unique_asset(&self, name: &str, sub: &str) -> (String, PathBuf) {
        crate::project::unique_asset_in(&self.0, name, sub)
    }
}

pub struct Imported {
    pub comps: Vec<Value>,
    pub fonts: Vec<String>,
    pub notes: Vec<String>,
}

pub const NOT_AVAILABLE: &str = "Design files (Photoshop, Figma, vMix titles, pictures as graphics) can't be imported by this version of the GFX Engine yet";

pub trait Importers: Send + Sync {
    /// `docimport.import_file(path, workspace, name)`.
    fn import_file(&self, _path: &Path, _assets: &dyn AssetFolder, _name: &str) -> R<Imported> {
        Err(val(NOT_AVAILABLE))
    }

    /// `gtimport.is_gt(path)`: a zip with a vMix title's document.xml.
    fn is_gt(&self, path: &Path) -> bool {
        let Ok(f) = std::fs::File::open(path) else { return false };
        match zip::ZipArchive::new(f) {
            Ok(z) => z.file_names().any(|n| n == "document.xml"),
            Err(_) => false,
        }
    }

    /// `docimport.media_comp(name, kind, rel, w, h, loop)`.
    fn media_comp(&self, name: &str, kind: &str, rel: &str, w: f64, h: f64, looped: bool) -> Value {
        media_comp(name, kind, rel, w, h, looped)
    }
}

/// The importers until the app gives the real ones.
pub struct NotYet;
impl Importers for NotYet {}

static CURRENT: RwLock<Option<Arc<dyn Importers>>> = RwLock::new(None);

/// The app's importers (scc-gfximport's).
pub fn set(i: Arc<dyn Importers>) {
    *CURRENT.write() = Some(i);
}

pub fn get() -> Arc<dyn Importers> {
    CURRENT.read().clone().unwrap_or_else(|| Arc::new(Real))
}

/// `psdimport.guess_kind(layers)`.
pub fn guess_kind(layers: &[Value]) -> &'static str {
    let shown: Vec<&Value> = layers.iter().filter(|l| py::not_false(l, "visible")).collect();
    let f = |l: &Value, k: &str| py::f64_of(g(l, k));
    if shown.iter().any(|l| f(l, "w") * f(l, "h") >= 1920.0 * 1080.0 * 0.8) {
        return "board";
    }
    if !shown.is_empty() {
        let min_y = shown.iter().map(|l| f(l, "y")).fold(f64::INFINITY, f64::min);
        let max_r = shown.iter().map(|l| f(l, "x") + f(l, "w")).fold(f64::NEG_INFINITY, f64::max);
        let min_x = shown.iter().map(|l| f(l, "x")).fold(f64::INFINITY, f64::min);
        if min_y >= 1080.0 * 0.55 && max_r - min_x < 1920.0 * 0.8 {
            return "lower third";
        }
    }
    "overlay"
}

/// A graphic playing one video or Lottie animation (docimport.media_comp).
pub fn media_comp(name: &str, kind: &str, rel: &str, w: f64, h: f64, looped: bool) -> Value {
    let mut comp = crate::project::blank_comp(name);
    let (mut w, mut h) = if w == 0.0 || h == 0.0 { (1920.0, 1080.0) } else { (w, h) };
    let mut scale = (1920.0 / w).min(1080.0 / h);
    if scale > 1.0 && (w / h - 16.0 / 9.0).abs() > 0.02 {
        scale = 1.0;
    }
    w *= scale;
    h *= scale;
    let layer = json!({"id": crate::project::new_id("l"), "name": name, "type": kind,
                       "x": py::round0((1920.0 - w) / 2.0), "y": py::round0((1080.0 - h) / 2.0),
                       "w": py::round0(w), "h": py::round0(h), "opacity": 1, "rotation": 0, "visible": true,
                       "blend": "normal", "field": "",
                       "anim": {"in": crate::project::anim_none(), "out": crate::project::anim_none()},
                       "src": rel, "fit": "contain", "loop": looped});
    comp["layers"].as_array_mut().unwrap().push(layer);
    let k = guess_kind(list(&comp["layers"]));
    comp["kind"] = json!(if !looped && k == "board" { "overlay" } else { k });
    crate::log().info(format!("Made the graphic {} from {}", name, rel));
    comp
}


/// The real importers (crate scc-gfximport): what `get()` gives unless a
/// test `set` another.
pub struct Real;

struct Ws<'a>(&'a dyn AssetFolder);

impl scc_gfximport::project::Workspace for Ws<'_> {
    fn unique_asset(&self, name: &str, sub: &str) -> (String, PathBuf) {
        self.0.unique_asset(name, sub)
    }
}

impl Importers for Real {
    fn import_file(&self, path: &Path, assets: &dyn AssetFolder, name: &str) -> R<Imported> {
        let m = scc_gfximport::docimport::import_file(path, &Ws(assets), name).map_err(|e| match e {
            scc_gfximport::ImportError::Value(s) | scc_gfximport::ImportError::Other(s) => val(s),
        })?;
        Ok(Imported { comps: m.comps().into_iter().cloned().collect(), fonts: m.fonts().to_vec(), notes: m.notes().to_vec() })
    }
    fn is_gt(&self, path: &Path) -> bool {
        scc_gfximport::gtimport::is_gt(path)
    }
    fn media_comp(&self, name: &str, kind: &str, rel: &str, w: f64, h: f64, looped: bool) -> Value {
        scc_gfximport::docimport::media_comp(name, kind, rel, w, h, looped)
    }
}
