//! The GFX Engine's design-file importers, in pure Rust (no Python, no
//! psd-tools / Pillow): ports of apps/gfxengine/gfxengine/{docimport,
//! psdimport, gtimport, figimport, figkiwi}.py.
//!
//! Placeholder: module docs are completed below.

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
