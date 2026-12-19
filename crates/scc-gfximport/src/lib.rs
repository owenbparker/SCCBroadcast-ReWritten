//! The GFX Engine's design-file importers, in pure Rust (no Python, no
//! psd-tools / Pillow): ports of apps/gfxengine/gfxengine/{docimport,
//! psdimport, gtimport, figimport, figkiwi}.py. They make the same graphic
//! JSON (key for key, in the same order, ints and floats as Python wrote
//! them) and write the same asset files (SVGs byte for byte, pictures pixel
//! for pixel) as the Python modules.
//!
//! # What the GFX Engine calls (Python `assets.py`)
//!
//! Every importer takes the uploaded file, a [`Workspace`] (where to put the
//! assets: [`AssetFolder::new`]`(workspace folder)` names files exactly as
//! `project.Workspace.unique_asset`, or implement the trait on the engine's
//! own workspace) and the graphic's name, and returns
//! [`Result`]`<_>` = `Result<_, `[`ImportError`]`>`, where
//! `ImportError::Value(text)` is Python's `ValueError` (shown to the user as
//! it is) and `ImportError::Other(text)` any other exception.
//!
//! ```text
//! docimport::import_file(path: &Path, ws: &dyn Workspace, name: &str) -> Result<docimport::Imported>
//!     = docimport.import_file(path, workspace, name): Imported::One(comp, fonts) or, for a .fig,
//!       Imported::Many(comps, fonts, notes); .to_json() gives the Python tuple
//! docimport::importable(name: &str) -> bool                       = docimport.importable
//! docimport::media_comp(name, kind, rel, w: f64, h: f64, looped: bool) -> Value   (w/h 0 = unknown)
//! docimport::import_ora(path, ws, name) -> Result<Value>
//! docimport::import_picture(path, ws, name, ext) -> Result<Value>  (moves the file into the assets)
//! psdimport::import_psd(path, ws, name) -> Result<(Value, Vec<String>)>
//! gtimport::import_gtzip(path, ws, name) -> Result<(Value, Vec<String>)>
//! gtimport::is_gt(path: &Path) -> bool
//! figimport::import_fig(path, ws, name) -> Result<(Vec<Value>, Vec<String>, Vec<String>)>
//! figkiwi::read_fig(canvas: &[u8]) -> Result<KVal, FigError>        (the decoded kiwi message)
//! common::guess_kind(&[Value]) / common::auto_animate(&mut [Value], w, h)
//! project::tidy_groups(&mut Vec<Value>, keep_order)
//! common::set_log("gfxengine")  where the importers' log lines go (default "gfxengine")
//! ```
//!
//! [`pil`] has the Pillow operations (open as RGBA, Lanczos resize, fit,
//! bicubic affine transform, rounded/elliptical masks) ported from Pillow
//! 13's C code; HUD Builder's Figma import uses them too.
//!
//! # Pictures and Pillow
//!
//! PNG layers are kept in their own mode as Pillow keeps them (see [`pic`]).
//! JPEGs are decoded with zune-jpeg (through `image`), which gave the same
//! pixels as Pillow's libjpeg-turbo on every photo tried; a JPEG from another
//! encoder could differ by a level in places (IDCT rounding). AVIF pictures
//! (Pillow reads them with libavif) are not decoded: inside a Figma file such
//! a picture is left out ("layer that couldn't be read"), as a picture Pillow
//! can't open is.

pub mod adobefonts;
pub mod common;
pub mod docimport;
pub mod figimport;
pub mod figkiwi;
pub mod gtimport;
pub mod pil;
pub mod pic;
pub mod png_out;
pub mod project;
pub mod psd;
pub mod psdimport;
pub mod sysfonts;
pub mod xml;

pub use project::{AssetFolder, Workspace};

/// What an importer raises. `Value` is Python's `ValueError` (a message the
/// Composer shows the user as it is); `Other` is any other exception (the
/// GFX Engine words those itself).
#[derive(Debug, Clone, PartialEq)]
pub enum ImportError {
    Value(String),
    Other(String),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::Value(s) | ImportError::Other(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for ImportError {}

impl From<std::io::Error> for ImportError {
    fn from(e: std::io::Error) -> Self {
        ImportError::Other(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, ImportError>;
