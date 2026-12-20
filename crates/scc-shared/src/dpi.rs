//! Port of scc_shared/dpi.py: real screen pixels while finding and copying a
//! game window (Windows).
//!
//! The app window makes the process "system DPI aware"; then Windows gives
//! scaled window positions on a screen whose scaling differs from the main
//! one's, while screen copies work in real pixels. Inside [`real_pixels`] this
//! thread is per-monitor aware, so positions, sizes and copies all agree.
//! Elsewhere than Windows it does nothing ([`monitors`] is empty).

/// A screen's (left, top, right, bottom) in real pixels.
pub type Bounds = (i32, i32, i32, i32);

/// This thread per-monitor DPI aware while the guard lives.
pub struct RealPixels {
    #[cfg(windows)]
    old: windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT,
}

impl RealPixels {
    #[allow(clippy::new_without_default)]
    pub fn new() -> RealPixels {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::UI::HiDpi::{
                SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            };
            let mut old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            if old.0.is_null() {
                old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
            }
            RealPixels { old }
        }
        #[cfg(not(windows))]
        RealPixels {}
    }
}

impl Drop for RealPixels {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if !self.old.0.is_null() {
                windows::Win32::UI::HiDpi::SetThreadDpiAwarenessContext(self.old);
            }
        }
    }
}

/// Runs `f` with real pixels (`with dpi.real_pixels(): ...`).
pub fn real_pixels<R>(f: impl FnOnce() -> R) -> R {
    let _g = RealPixels::new();
    f()
}

/// Each screen's bounds in real pixels: the main screen first, then left to
/// right (Screen 1, Screen 2, ...). Empty elsewhere than Windows.
pub fn monitors() -> Vec<Bounds> {
    #[cfg(windows)]
    {
        use windows::core::BOOL;
        use windows::Win32::Foundation::{LPARAM, RECT};
        use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
        unsafe extern "system" fn each(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
            let found = &mut *(data.0 as *mut Vec<(bool, i32, i32, i32, i32)>);
            let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(h, &mut info);
            let r = info.rcMonitor;
            found.push((info.dwFlags & 1 == 0, r.left, r.top, r.right, r.bottom));
            BOOL(1)
        }
        let mut found: Vec<(bool, i32, i32, i32, i32)> = Vec::new();
        let _g = RealPixels::new();
        unsafe {
            let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut found as *mut _ as isize));
        }
        found.sort_by_key(|m| (m.0, m.1, m.2));
        found.into_iter().map(|m| (m.1, m.2, m.3, m.4)).collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// The number (1, 2, ...) of the screen holding the point, or 0.
pub fn screen_of(x: i32, y: i32, screens: Option<&[Bounds]>) -> usize {
    let owned;
    let screens = match screens {
        Some(s) => s,
        None => {
            owned = monitors();
            &owned
        }
    };
    for (i, (l, t, r, b)) in screens.iter().enumerate() {
        if *l <= x && x < *r && *t <= y && y < *b {
            return i + 1;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    #[test]
    fn screens() {
        let s = [(0, 0, 1920, 1080), (1920, 0, 5760, 2160)];
        assert_eq!(super::screen_of(10, 10, Some(&s)), 1);
        assert_eq!(super::screen_of(2000, 10, Some(&s)), 2);
        assert_eq!(super::screen_of(-5, 10, Some(&s)), 0);
        assert_eq!(super::real_pixels(|| 3), 3);
    }
}
