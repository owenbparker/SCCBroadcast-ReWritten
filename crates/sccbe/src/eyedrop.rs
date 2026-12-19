//! Port of sccbe/eyedrop.py: the eyedropper: a colour from anywhere on the
//! screen.
//!
//! The app window is WebView2, where the browser's own eyedropper doesn't
//! pick anything. So the page asks the app (`window.pywebview.api.win_eyedrop`,
//! winframe.rs) and this does it with Windows itself: the next left click
//! anywhere on any monitor is taken (it doesn't reach the window under it)
//! and the colour of the pixel under the cursor is read off the screen.
//! Right-click, Esc or 60 s without a click cancels. While it waits, `peek`
//! gives the colour under the cursor so the page can show it.
//!
//! Only one pick at a time. Off Windows nothing here does anything (None).

use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

pub const TIMEOUT: f64 = 60.0;
pub const CLR_INVALID: u32 = 0xFFFF_FFFF;

/// Windows' COLORREF (0x00BBGGRR) -> "#rrggbb"; None for CLR_INVALID.
pub fn colorref_hex(r: u32) -> Option<String> {
    if r == CLR_INVALID {
        return None;
    }
    Some(format!("#{:02x}{:02x}{:02x}", r & 0xFF, (r >> 8) & 0xFF, (r >> 16) & 0xFF))
}

pub struct Eyedropper {
    busy: AtomicBool,
    live: Mutex<Option<Value>>,
    cancel: AtomicBool,
}

impl Default for Eyedropper {
    fn default() -> Self {
        Self::new()
    }
}

impl Eyedropper {
    pub fn new() -> Eyedropper {
        Eyedropper { busy: AtomicBool::new(false), live: Mutex::new(None), cancel: AtomicBool::new(false) }
    }

    pub fn available(&self) -> bool {
        cfg!(windows)
    }

    /// The colour under the cursor while a pick waits (None otherwise).
    pub fn peek(&self) -> Value {
        self.live.lock().clone().unwrap_or(Value::Null)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Blocks until the next click: {"color": "#rrggbb", "x", "y"}, or None
    /// (cancelled, timed out, another pick running, not Windows).
    pub fn pick(&self, timeout: f64) -> Value {
        if !cfg!(windows) {
            return Value::Null;
        }
        if self.busy.swap(true, Ordering::SeqCst) {
            return Value::Null;
        }
        self.cancel.store(false, Ordering::SeqCst);
        let r = win::pick(self, timeout);
        *self.live.lock() = None;
        self.busy.store(false, Ordering::SeqCst);
        r.unwrap_or(Value::Null)
    }

    #[allow(dead_code)]
    fn set_live(&self, color: String, x: i32, y: i32) {
        *self.live.lock() = Some(json!({"color": color, "x": x, "y": y}));
    }

    #[allow(dead_code)]
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::sync::atomic::{AtomicI32, AtomicU8};
    use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::WindowsAndMessaging::*;

    // (one pick at a time: the hook's state)
    static DOWN: AtomicBool = AtomicBool::new(false);
    static DOWN_X: AtomicI32 = AtomicI32::new(0);
    static DOWN_Y: AtomicI32 = AtomicI32::new(0);
    static CANCEL: AtomicBool = AtomicBool::new(false);
    static UP_PENDING: AtomicU8 = AtomicU8::new(0);

    unsafe extern "system" fn hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 {
            let msg = wp.0 as u32;
            if msg == WM_LBUTTONDOWN && !DOWN.load(Ordering::SeqCst) && !CANCEL.load(Ordering::SeqCst) {
                let info = &*(lp.0 as *const MSLLHOOKSTRUCT);
                DOWN_X.store(info.pt.x, Ordering::SeqCst);
                DOWN_Y.store(info.pt.y, Ordering::SeqCst);
                DOWN.store(true, Ordering::SeqCst);
                UP_PENDING.store(1, Ordering::SeqCst);
                return LRESULT(1); // the click is ours: it doesn't reach the window under it
            }
            if msg == WM_RBUTTONDOWN {
                CANCEL.store(true, Ordering::SeqCst);
                UP_PENDING.store(1, Ordering::SeqCst);
                return LRESULT(1);
            }
            if (msg == WM_LBUTTONUP || msg == WM_RBUTTONUP) && UP_PENDING.load(Ordering::SeqCst) == 1 {
                UP_PENDING.store(0, Ordering::SeqCst);
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }

    fn pixel(x: i32, y: i32) -> Option<String> {
        unsafe {
            let dc = GetDC(None);
            if dc.is_invalid() {
                return None;
            }
            let c = GetPixel(dc, x, y);
            ReleaseDC(None, dc);
            colorref_hex(c.0)
        }
    }

    fn cursor() -> (i32, i32) {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        (pt.x, pt.y)
    }

    fn key_down(vk: i32) -> bool {
        unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
    }

    fn pump() {
        let mut msg = MSG::default();
        unsafe { while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {} }
    }

    pub fn pick(me: &Eyedropper, timeout: f64) -> Option<Value> {
        // (screen pixels, not scaled ones, on this thread)
        unsafe {
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        DOWN.store(false, Ordering::SeqCst);
        CANCEL.store(false, Ordering::SeqCst);
        UP_PENDING.store(0, Ordering::SeqCst);
        let module = unsafe { GetModuleHandleW(None) }.ok();
        let hk = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(hook), module.map(|m| m.into()), 0) }.ok();
        let mut was_down = key_down(0x01);
        let end = std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout);
        let result = (|| {
            while std::time::Instant::now() < end {
                // A low-level hook runs on the thread that set it, while that thread reads messages.
                pump();
                if me.cancelled() || CANCEL.load(Ordering::SeqCst) || key_down(0x1B) {
                    return None;
                }
                let (x, y) = cursor();
                if let Some(c) = pixel(x, y) {
                    me.set_live(c, x, y);
                }
                if hk.is_none() {
                    // Without the hook (blocked by policy): watch the mouse button instead.
                    let down = key_down(0x01);
                    if down && !was_down {
                        DOWN_X.store(x, Ordering::SeqCst);
                        DOWN_Y.store(y, Ordering::SeqCst);
                        DOWN.store(true, Ordering::SeqCst);
                    }
                    if key_down(0x02) {
                        return None;
                    }
                    was_down = down;
                }
                if DOWN.load(Ordering::SeqCst) {
                    let (px, py) = (DOWN_X.load(Ordering::SeqCst), DOWN_Y.load(Ordering::SeqCst));
                    let c = pixel(px, py);
                    // (let the button come back up while still hooked, so it's eaten too)
                    let t = std::time::Instant::now() + std::time::Duration::from_millis(400);
                    while hk.is_some() && UP_PENDING.load(Ordering::SeqCst) == 1 && std::time::Instant::now() < t {
                        pump();
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    return c.map(|c| json!({"color": c, "x": px, "y": py}));
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            None
        })();
        if let Some(h) = hk {
            unsafe {
                let _ = UnhookWindowsHookEx(h);
            }
        }
        result
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;
    pub fn pick(_me: &Eyedropper, _timeout: f64) -> Option<Value> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref() {
        assert_eq!(colorref_hex(0x00332211).as_deref(), Some("#112233"));
        assert_eq!(colorref_hex(0).as_deref(), Some("#000000"));
        assert_eq!(colorref_hex(CLR_INVALID), None);
    }

    #[test]
    fn off_windows_nothing() {
        let e = Eyedropper::new();
        if !cfg!(windows) {
            assert!(e.pick(0.1).is_null());
            assert!(!e.available());
        }
        assert!(e.peek().is_null());
    }
}
