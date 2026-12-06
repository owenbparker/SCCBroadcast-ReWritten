//! Pure-Rust vision helpers for the SCC Broadcast Engine screen readers.
//!
//! Everything here is platform independent and has no Python dependency: the
//! `scc-native-py` crate wraps it for the current Python app, and the future
//! all-Rust readers will call it directly.

pub mod ncc;
pub mod pixels;

pub use ncc::{
    ncc, ncc_many, pixel_sums, templates, windows, windows_from_image, windows_from_image_into, Bank, Prepared,
    ShapeError, Windows,
};
pub use pixels::{bgrx_to_rgb, is_black, to_bgra, Rect};
