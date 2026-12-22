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
    /// Overlays: which screen (as in [`WindowHost::monitors`]) `rect` is, so
    /// the window follows it when the screens change ([`follow_screen`]).
    /// None: it stays where `rect` says.
    pub screen: Option<i64>,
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
            screen: None,
            size: (1280, 800),
            overlay: false,
            click_through: false,
            resizable: true,
            on_top: false,
            background: None,
        }
    }
}

/// The screen numbered `index`: the last one when there are fewer, counted
/// from the end when negative. None without screens.
pub fn pick_screen(screens: &[Rect], index: i64) -> Option<Rect> {
    let n = screens.len() as i64;
    let i = index.min(n - 1);
    let i = if i < 0 { (n + i).max(0) } else { i };
    screens.get(i as usize).copied()
}

/// Where a window opened over `home` (screen number `index` then) belongs
/// now: on the same screen, also at its new size (the game or Windows
/// changed the resolution); when that screen has moved or is unplugged, on
/// screen `index`. Back at `home` once it's there again.
pub fn follow_screen(home: Rect, index: i64, screens: &[Rect]) -> Rect {
    screens
        .iter()
        .find(|s| **s == home)
        .or_else(|| screens.iter().find(|s| (s.0, s.1) == (home.0, home.1)))
        .copied()
        .or_else(|| pick_screen(screens, index))
        .unwrap_or(home)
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

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Rect = (0, 0, 1920, 1080);
    const RIGHT: Rect = (1920, 0, 1920, 1080);

    #[test]
    fn screens_by_number() {
        assert_eq!(pick_screen(&[MAIN, RIGHT], 1), Some(RIGHT));
        assert_eq!(pick_screen(&[MAIN, RIGHT], 5), Some(RIGHT));
        assert_eq!(pick_screen(&[MAIN, RIGHT], -1), Some(RIGHT));
        assert_eq!(pick_screen(&[MAIN], -3), Some(MAIN));
        assert_eq!(pick_screen(&[], 0), None);
    }

    #[test]
    fn a_window_follows_its_screen() {
        assert_eq!(follow_screen(RIGHT, 1, &[MAIN, RIGHT]), RIGHT);
        // the game changes the resolution
        assert_eq!(follow_screen(MAIN, 0, &[(0, 0, 1280, 960), RIGHT]), (0, 0, 1280, 960));
        // the main screen got wider, so the one on its right moved
        assert_eq!(follow_screen(RIGHT, 1, &[(0, 0, 2560, 1440), (2560, 0, 1920, 1080)]), (2560, 0, 1920, 1080));
        // unplugged: on the screen that's left; plugged in again: back
        assert_eq!(follow_screen(RIGHT, 1, &[MAIN]), MAIN);
        assert_eq!(follow_screen(RIGHT, 1, &[MAIN, RIGHT]), RIGHT);
        // one plugged in on the left (it's number 2 now) doesn't move the HUD
        assert_eq!(follow_screen(RIGHT, 1, &[MAIN, (-1920, 0, 1920, 1080), RIGHT]), RIGHT);
        // no screens for a moment (locked, remote desktop): stays
        assert_eq!(follow_screen(MAIN, 0, &[]), MAIN);
    }
}
