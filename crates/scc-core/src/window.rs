//! Windows a part opens (the HUD over the game, Multistream's chat, the
//! eyedropper): the app's window loop owns them (one per process, on the
//! main thread), so parts ask through here. With no window loop (the app run
//! with `--no-window`, tests, a part as its own program) [`host`] is None
//! and the part carries on without windows.

use parking_lot::RwLock;
use std::sync::{Arc, OnceLock};

/// A screen: (x, y, width, height) in physical pixels, the main one first.
pub type Rect = (i32, i32, i32, i32);

#[derive(Clone, Debug, PartialEq)]
pub struct WindowSpec {
    /// Unique per window ("valhud-overlay").
    pub id: String,
    pub title: String,
    pub url: String,
    /// Where (None: centred, `size`).
    pub rect: Option<Rect>,
    pub size: (u32, u32),
    /// Borderless, see-through, always on top, mouse passes through, never
    /// takes focus, not in the taskbar (the HUD over the game).
    pub overlay: bool,
    /// Click-through even when not an overlay.
    pub click_through: bool,
    pub resizable: bool,
    pub on_top: bool,
    /// Page background colour behind the web page (None: transparent for
    /// overlays, the app's colour otherwise).
    pub background: Option<(u8, u8, u8)>,
}

impl Default for WindowSpec {
    fn default() -> Self {
        WindowSpec {
            id: String::new(),
            title: String::new(),
            url: String::new(),
            rect: None,
            size: (1280, 800),
            overlay: false,
            click_through: false,
            resizable: true,
            on_top: false,
            background: None,
        }
    }
}

/// The app's window loop.
pub trait WindowHost: Send + Sync {
    /// Opens (or moves/reloads, when the id is open) a window.
    fn open(&self, spec: WindowSpec);
    fn close(&self, id: &str);
    fn is_open(&self, id: &str) -> bool;
    /// The screens, main first.
    fn monitors(&self) -> Vec<Rect>;
    /// Runs JavaScript in a window's page.
    fn eval(&self, id: &str, js: &str);
    /// Closes the app (an update is about to restart it).
    fn quit(&self);
}

fn slot() -> &'static RwLock<Option<Arc<dyn WindowHost>>> {
    static H: OnceLock<RwLock<Option<Arc<dyn WindowHost>>>> = OnceLock::new();
    H.get_or_init(|| RwLock::new(None))
}

/// The window loop, when the app has one.
pub fn host() -> Option<Arc<dyn WindowHost>> {
    slot().read().clone()
}

/// The app sets this once its window loop runs.
pub fn set_host(h: Option<Arc<dyn WindowHost>>) {
    *slot().write() = h;
}
