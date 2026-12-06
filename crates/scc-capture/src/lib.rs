//! Screen and window capture for the SCC Broadcast Engine readers.
//!
//! - [`grab_box`]: an area of the desktop copied with GDI `BitBlt` (only that
//!   area; what `reader._gdi_grab` does in Python).
//! - [`print_window`]: a window's client area as Windows composes it
//!   (`PrintWindow`, `PW_CLIENTONLY | PW_RENDERFULLCONTENT`), even when it is
//!   covered (`reader._print_window`).
//! - [`grab_window`]: Windows Graphics Capture (WGC) of one window. A capture
//!   session is kept alive per window; each call takes the newest frame the
//!   GPU has and copies only the requested regions off the GPU.
//!
//! All coordinates are real (physical) pixels: each call runs with the
//! thread set to per-monitor DPI awareness (like `scc_shared.dpi.real_pixels`).
//!
//! On other operating systems every function returns
//! [`CaptureError::Unsupported`].

pub use scc_vision::Rect;

/// A packed RGB picture (height, width, 3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RgbImage {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

impl RgbImage {
    pub fn black(width: usize, height: usize) -> Self {
        RgbImage { width, height, rgb: vec![0; width * height * 3] }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    /// Not on Windows.
    #[error("Windows only")]
    Unsupported,
    /// Windows Graphics Capture can't be used here (old Windows, no
    /// Direct3D, capture refused): use another way to capture.
    #[error("Windows Graphics Capture unavailable: {0}")]
    WgcUnavailable(String),
    /// The window is closed, minimised or has no size.
    #[error("{0}")]
    Window(String),
    /// Anything else (a Windows call failed).
    #[error("{0}")]
    Failed(String),
}

pub type Result<T> = std::result::Result<T, CaptureError>;

/// A window frame's regions: the regions asked for, in order, and the size of
/// the window's client area the frame was taken at.
#[derive(Clone, Debug, Default)]
pub struct WindowGrab {
    pub regions: Vec<RgbImage>,
    pub client_width: usize,
    pub client_height: usize,
    /// Milliseconds since the frame used was delivered by Windows (WGC only
    /// sends a frame when the window's picture changes, so a still window
    /// gives an old frame, which is still its current picture).
    pub frame_age_ms: f64,
}

#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::{
    grab_box, grab_window, print_window, release_all, release_window, wgc_borderless_supported, wgc_supported,
};

#[cfg(not(windows))]
mod other {
    use super::*;

    pub fn grab_box(_left: i32, _top: i32, _right: i32, _bottom: i32) -> Result<RgbImage> {
        Err(CaptureError::Unsupported)
    }
    pub fn print_window(_hwnd: isize) -> Result<Option<RgbImage>> {
        Err(CaptureError::Unsupported)
    }
    pub fn grab_window(_hwnd: isize, _regions: Option<&[Rect]>, _timeout_ms: u32) -> Result<WindowGrab> {
        Err(CaptureError::Unsupported)
    }
    pub fn release_window(_hwnd: isize) -> bool {
        false
    }
    pub fn release_all() -> usize {
        0
    }
    pub fn wgc_supported() -> bool {
        false
    }
    pub fn wgc_borderless_supported() -> bool {
        false
    }
}

#[cfg(not(windows))]
pub use other::*;

#[cfg(test)]
mod tests {
    #[cfg(not(windows))]
    #[test]
    fn unsupported_elsewhere() {
        assert!(matches!(super::grab_box(0, 0, 1, 1), Err(super::CaptureError::Unsupported)));
        assert!(!super::wgc_supported());
    }
}
