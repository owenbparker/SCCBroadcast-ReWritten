//! Port of sccbe/winframe.py: the main window has no Windows title bar (it
//! showed the Windows accent colour above the app's own top bar). The page
//! draws minimise / maximise / close in a glass capsule next to the top bar
//! and calls these through `window.pywebview.api.win_*` (gui.rs gives the
//! page that object, as pywebview's js_api did).
//!
//! On Windows the window gets the styles of a normal window back (sizing
//! frame, caption, maximise box) and its window procedure is subclassed so
//! the frame takes no space (WM_NCCALCSIZE). Dragging the top bar or an edge
//! then hands the mouse to Windows' own move / size loop (WM_NCLBUTTONDOWN
//! with HTCAPTION or an edge), so Windows Snap works like any app: drag to
//! the top to maximise, to a side for half the screen, Snap Layouts,
//! Win+arrows, and dragging a maximised window down restores it. Maximised
//! fills the monitor's work area (the taskbar stays visible). If that set-up
//! fails the page falls back to moving the window itself (the old way, no
//! Snap). Elsewhere the window library's own calls are used.

use crate::eyedrop::{Eyedropper, TIMEOUT};
use serde_json::{json, Value};
use std::sync::Arc;

pub const GWL_STYLE: i32 = -16;
pub const GWLP_WNDPROC: i32 = -4;
pub const WS_MINIMIZEBOX: u32 = 0x0002_0000;
pub const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
pub const WS_THICKFRAME: u32 = 0x0004_0000;
pub const WS_SYSMENU: u32 = 0x0008_0000;
pub const WS_CAPTION: u32 = 0x00C0_0000;
/// The styles Windows looks for before it snaps, maximises or animates a window.
pub const SNAP_STYLES: u32 = WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MAXIMIZEBOX | WS_MINIMIZEBOX;
pub const WM_NCCALCSIZE: u32 = 0x0083;
pub const WM_NCDESTROY: u32 = 0x0082;
pub const WM_STYLECHANGING: u32 = 0x007C;
pub const WM_NCLBUTTONDOWN: u32 = 0x00A1;
/// Ours: wParam 1 = start a drag/size (lParam = hit-test code), 2 = maximise/restore.
pub const WM_APP_WIN: u32 = 0x8000 + 0x5C;
pub const HTCAPTION: i32 = 2;

/// A window rectangle no smaller than the minimum size.
pub fn clamp_rect(x: f64, y: f64, w: f64, h: f64, min_w: f64, min_h: f64) -> (i32, i32, i32, i32) {
    (x as i32, y as i32, (w as i32).max(min_w as i32), (h as i32).max(min_h as i32))
}

/// Windows' hit-test code for a drag from this part of the window:
/// "" / "caption" = the title bar, else an edge name like "n" or "se".
pub fn hit_code(edge: &str) -> Option<i32> {
    if edge.is_empty() || edge == "caption" {
        return Some(HTCAPTION);
    }
    Some(match edge.to_lowercase().as_str() {
        "w" => 10,
        "e" => 11,
        "n" => 12,
        "nw" => 13,
        "ne" => 14,
        "s" => 15,
        "sw" => 16,
        "se" => 17,
        _ => return None,
    })
}

/// A screen point packed the way WM_NCLBUTTONDOWN wants it (signed 16-bit
/// x and y, so monitors left of / above the main one work).
pub fn points_lparam(x: i32, y: i32) -> isize {
    (((y as i64 & 0xFFFF) << 16) | (x as i64 & 0xFFFF)) as isize
}

/// Where the window goes when it's dragged out of maximised: its old size,
/// with the cursor at the same place across the bar as it grabbed it.
pub fn restore_rect_for_drag(saved: (i32, i32, i32, i32), cursor_x: f64, cursor_y: f64, ratio: f64) -> (i32, i32, i32, i32) {
    let (_, _, w, h) = saved;
    let nx = (cursor_x - w as f64 * ratio.clamp(0.0, 1.0)) as i32;
    (nx, (cursor_y - 20.0) as i32, w, h)
}

/// What the window library does for a window (pywebview's window object:
/// `maximize`, `restore`, `minimize`, `destroy`, `move`).
pub trait FrameWindow: Send + Sync {
    fn maximize(&self);
    fn restore(&self);
    fn minimize(&self);
    fn destroy(&self);
    fn move_to(&self, x: i32, y: i32);
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Saved {
    None,
    /// Maximised by the window library (no rectangle known).
    Flag,
    Rect((i32, i32, i32, i32)),
}

/// js_api for the main window: only the `win_*` methods ([`WindowApi::call`]).
pub struct WindowApi {
    window: Box<dyn FrameWindow>,
    min: (f64, f64),
    saved: parking_lot::Mutex<Saved>,
    /// The main window's HWND (None off Windows).
    hwnd: Option<isize>,
    /// Windows' own move/size/maximise (Snap) is set up.
    snap: std::sync::atomic::AtomicBool,
    dropper: Arc<Eyedropper>,
}

/// The methods the page may call (pywebview exposes only these).
pub const METHODS: &[&str] = &[
    "win_eyedrop",
    "win_eyedrop_peek",
    "win_eyedrop_cancel",
    "win_eyedrop_ok",
    "win_state",
    "win_begin",
    "win_minimize",
    "win_close",
    "win_toggle_max",
    "win_rect",
    "win_move",
    "win_drag_out",
    "win_set_rect",
];

fn num(a: &[Value], i: usize) -> f64 {
    match a.get(i) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        Some(Value::Bool(b)) => *b as i32 as f64,
        _ => 0.0,
    }
}

impl WindowApi {
    pub fn new(window: Box<dyn FrameWindow>, hwnd: Option<isize>, min_size: (u32, u32)) -> WindowApi {
        WindowApi {
            window,
            min: (min_size.0 as f64, min_size.1 as f64),
            saved: parking_lot::Mutex::new(Saved::None),
            hwnd,
            snap: std::sync::atomic::AtomicBool::new(false),
            dropper: Arc::new(Eyedropper::new()),
        }
    }

    pub fn eyedropper(&self) -> Arc<Eyedropper> {
        self.dropper.clone()
    }

    fn snapping(&self) -> bool {
        self.snap.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `_on_shown`: the window is on screen: Snap set-up (Windows).
    pub fn on_shown(&self) {
        let Some(hwnd) = self.hwnd else { return };
        let snap = win::subclass(hwnd);
        self.snap.store(snap, std::sync::atomic::Ordering::SeqCst);
        // Without the Snap set-up, still give the borderless window a
        // minimise box (its taskbar button minimises it) and a system menu
        // (Alt+Space). They don't draw anything.
        win::add_styles(hwnd, if snap { SNAP_STYLES } else { WS_MINIMIZEBOX | WS_SYSMENU });
    }

    /// Does this call block (wait for the user)? Then gui.rs runs it on a
    /// thread of its own.
    pub fn blocks(method: &str) -> bool {
        method == "win_eyedrop"
    }

    /// One call from the page; Err = no such method.
    pub fn call(&self, method: &str, a: &[Value]) -> Result<Value, String> {
        Ok(match method {
            // The eyedropper (eyedrop.rs): waits for a click anywhere on the
            // screen, gives {"color": "#rrggbb", ...} or None.
            "win_eyedrop" => self.dropper.pick(TIMEOUT),
            "win_eyedrop_peek" => self.dropper.peek(),
            "win_eyedrop_cancel" => {
                self.dropper.cancel();
                json!(true)
            }
            "win_eyedrop_ok" => json!(self.dropper.available()),
            "win_state" => self.win_state(),
            "win_begin" => {
                // The mouse went down on the top bar ("caption") or an edge:
                // Windows takes over the drag, with Snap. False = the old way.
                let edge = a.first().and_then(Value::as_str).unwrap_or("");
                match (self.hwnd.filter(|_| self.snapping()), hit_code(edge)) {
                    (Some(h), Some(code)) => json!(win::post(h, WM_APP_WIN, 1, code as isize)),
                    _ => json!(false),
                }
            }
            "win_minimize" => {
                self.window.minimize();
                Value::Null
            }
            "win_close" => {
                self.window.destroy();
                Value::Null
            }
            "win_toggle_max" => self.win_toggle_max(),
            "win_rect" => match self.hwnd {
                // The window's rectangle in physical pixels (None off Windows).
                Some(h) => {
                    let (x, y, w, hh) = win::rect(h);
                    json!([x, y, w, hh])
                }
                None => Value::Null,
            },
            "win_move" => {
                let (x, y) = (num(a, 0) as i32, num(a, 1) as i32);
                match self.hwnd {
                    Some(h) => win::place(h, x, y, 0, 0, false),
                    None => self.window.move_to(x, y),
                }
                Value::Null
            }
            "win_drag_out" => {
                // The bar was dragged while maximised: back to the old size
                // under the cursor; the new rectangle, so the page carries on.
                let mut saved = self.saved.lock();
                match (self.hwnd, *saved) {
                    (Some(h), Saved::Rect(r)) => {
                        let rect = restore_rect_for_drag(r, num(a, 0), num(a, 1), num(a, 2));
                        *saved = Saved::None;
                        win::place(h, rect.0, rect.1, rect.2, rect.3, true);
                        json!([rect.0, rect.1, rect.2, rect.3])
                    }
                    _ => {
                        *saved = Saved::None;
                        Value::Null
                    }
                }
            }
            "win_set_rect" => {
                let scale = match a.get(4) {
                    None => 1.0,
                    Some(_) => {
                        let s = num(a, 4);
                        if s == 0.0 {
                            1.0
                        } else {
                            s
                        }
                    }
                };
                let (x, y, w, h) = clamp_rect(num(a, 0), num(a, 1), num(a, 2), num(a, 3), self.min.0 * scale, self.min.1 * scale);
                if let Some(hw) = self.hwnd {
                    *self.saved.lock() = Saved::None;
                    win::place(hw, x, y, w, h, true);
                }
                Value::Null
            }
            _ => return Err(format!("No method {}", method)),
        })
    }

    pub fn win_state(&self) -> Value {
        if let Some(h) = self.hwnd.filter(|_| self.snapping()) {
            return json!({"native": true, "snap": true, "maximized": win::zoomed(h)});
        }
        json!({"native": true, "snap": false, "maximized": *self.saved.lock() != Saved::None})
    }

    pub fn win_toggle_max(&self) -> Value {
        match self.hwnd {
            Some(h) if self.snapping() => {
                // Windows' own maximise: Win+Down, the restore size and Snap all agree with it.
                let was = win::zoomed(h);
                win::post(h, WM_APP_WIN, 2, 0);
                json!({"native": true, "snap": true, "maximized": !was})
            }
            None => {
                {
                    let mut s = self.saved.lock();
                    if *s == Saved::None {
                        *s = Saved::Flag;
                        drop(s);
                        self.window.maximize();
                    } else {
                        *s = Saved::None;
                        drop(s);
                        self.window.restore();
                    }
                }
                self.win_state()
            }
            Some(h) => {
                {
                    let mut s = self.saved.lock();
                    if let Saved::Rect(r) = *s {
                        win::place(h, r.0, r.1, r.2, r.3, true);
                        *s = Saved::None;
                    } else if *s != Saved::None {
                        *s = Saved::None;
                    } else {
                        *s = Saved::Rect(win::rect(h));
                        let (x, y, w, hh) = win::work_area(h);
                        win::place(h, x, y, w, hh, true);
                    }
                }
                self.win_state()
            }
        }
    }
}

#[cfg(windows)]
pub mod win {
    //! The Win32 side: the subclassed window procedure and the calls.
    use super::{points_lparam, SNAP_STYLES, WM_APP_WIN};
    use std::collections::HashMap;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{RedrawWindow, RDW_ALLCHILDREN, RDW_INVALIDATE, RDW_UPDATENOW, GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::WindowsAndMessaging::*;

    fn hw(h: isize) -> HWND {
        HWND(h as *mut _)
    }

    /// The window procedures we put ourselves in front of (hwnd -> old).
    fn olds() -> &'static parking_lot::Mutex<HashMap<isize, isize>> {
        static M: OnceLock<parking_lot::Mutex<HashMap<isize, isize>>> = OnceLock::new();
        M.get_or_init(Default::default)
    }

    fn old_of(h: HWND) -> Option<isize> {
        olds().lock().get(&(h.0 as isize)).copied()
    }

    unsafe fn call_old(old: isize, h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let f: WNDPROC = std::mem::transmute::<isize, WNDPROC>(old);
        CallWindowProcW(f, h, msg, wp, lp)
    }

    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let Some(old) = old_of(h) else { return DefWindowProcW(h, msg, wp, lp) };
        if msg == WM_NCCALCSIZE && wp.0 != 0 {
            // The whole window is the page: no frame, no caption. Maximised,
            // the window hangs over the screen edges by the frame's width, so
            // the page is fitted to the monitor's work area instead.
            if IsZoomed(h).as_bool() {
                let p = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
                let (x, y, w, hh) = work_area(h.0 as isize);
                p.rgrc[0] = RECT { left: x, top: y, right: x + w, bottom: y + hh };
            }
            return LRESULT(0);
        }
        if msg == WM_STYLECHANGING && (wp.0 as u32) == (GWL_STYLE.0 as u32) {
            // If the window library rewrites the styles, keep the Snap ones.
            let ss = &mut *(lp.0 as *mut STYLESTRUCT);
            ss.styleNew |= SNAP_STYLES;
            return call_old(old, h, msg, wp, lp);
        }
        if msg == WM_APP_WIN {
            // Runs on the window's own thread, which is where this has to happen.
            if wp.0 == 1 {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ReleaseCapture();
                let _ = PostMessageW(Some(h), WM_NCLBUTTONDOWN, WPARAM(lp.0 as usize), LPARAM(points_lparam(pt.x, pt.y)));
            } else if wp.0 == 2 {
                let _ = ShowWindowAsync(h, if IsZoomed(h).as_bool() { SW_RESTORE } else { SW_MAXIMIZE });
            }
            return LRESULT(0);
        }
        if msg == WM_NCDESTROY {
            olds().lock().remove(&(h.0 as isize));
            SetWindowLongPtrW(h, GWLP_WNDPROC, old);
            return call_old(old, h, msg, wp, lp);
        }
        call_old(old, h, msg, wp, lp)
    }

    /// Put our window procedure in front of the window's own one.
    pub fn subclass(h: isize) -> bool {
        if olds().lock().contains_key(&h) {
            return true;
        }
        unsafe {
            let old = SetWindowLongPtrW(hw(h), GWLP_WNDPROC, proc as *const () as usize as isize);
            if old == 0 {
                return false;
            }
            olds().lock().insert(h, old);
        }
        true
    }

    pub fn add_styles(h: isize, extra: u32) {
        unsafe {
            let style = GetWindowLongPtrW(hw(h), GWL_STYLE);
            SetWindowLongPtrW(hw(h), GWL_STYLE, style | extra as isize);
            let _ = SetWindowPos(hw(h), None, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        }
    }

    pub fn post(h: isize, msg: u32, wp: usize, lp: isize) -> bool {
        unsafe { PostMessageW(Some(hw(h)), msg, WPARAM(wp), LPARAM(lp)).is_ok() }
    }

    pub fn zoomed(h: isize) -> bool {
        unsafe { IsZoomed(hw(h)).as_bool() }
    }

    pub fn rect(h: isize) -> (i32, i32, i32, i32) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(hw(h), &mut r);
        }
        (r.left, r.top, r.right - r.left, r.bottom - r.top)
    }

    pub fn work_area(h: isize) -> (i32, i32, i32, i32) {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            let _ = GetMonitorInfoW(MonitorFromWindow(hw(h), MONITOR_DEFAULTTONEAREST), &mut mi);
        }
        let w = mi.rcWork;
        (w.left, w.top, w.right - w.left, w.bottom - w.top)
    }

    /// Tell the page the window is somewhere new (WebView2's
    /// NotifyParentWindowPositionChanged, which the web view library does on
    /// WM_MOVE): without it, after a restore, clicks land in the wrong place.
    pub fn moved(h: isize) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(hw(h), &mut r);
            let _ = SendMessageW(hw(h), WM_MOVE, Some(WPARAM(0)), Some(LPARAM(points_lparam(r.left, r.top))));
            let _ = RedrawWindow(Some(hw(h)), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW);
        }
    }

    pub fn place(h: isize, x: i32, y: i32, w: i32, hh: i32, size: bool) {
        unsafe {
            let _ = SetWindowPos(
                hw(h),
                None,
                x,
                y,
                w,
                hh,
                SWP_NOZORDER | SWP_NOACTIVATE | if size { SET_WINDOW_POS_FLAGS(0) } else { SWP_NOSIZE },
            );
        }
    }
}

#[cfg(not(windows))]
pub mod win {
    //! No Win32 here: nothing to set up (the window library's own calls are used).
    pub fn subclass(_h: isize) -> bool {
        false
    }
    pub fn add_styles(_h: isize, _extra: u32) {}
    pub fn post(_h: isize, _msg: u32, _wp: usize, _lp: isize) -> bool {
        false
    }
    pub fn zoomed(_h: isize) -> bool {
        false
    }
    pub fn rect(_h: isize) -> (i32, i32, i32, i32) {
        (0, 0, 0, 0)
    }
    pub fn work_area(_h: isize) -> (i32, i32, i32, i32) {
        (0, 0, 0, 0)
    }
    pub fn place(_h: isize, _x: i32, _y: i32, _w: i32, _hh: i32, _size: bool) {}
    pub fn moved(_h: isize) {}
}

#[cfg(test)]
mod tests {
    //! Port of tests/test_winframe.py.
    use super::*;
    use parking_lot::Mutex;

    #[derive(Default, Clone)]
    struct Fake(Arc<Mutex<Vec<&'static str>>>);
    impl FrameWindow for Fake {
        fn maximize(&self) {
            self.0.lock().push("maximize")
        }
        fn restore(&self) {
            self.0.lock().push("restore")
        }
        fn minimize(&self) {
            self.0.lock().push("minimize")
        }
        fn destroy(&self) {
            self.0.lock().push("destroy")
        }
        fn move_to(&self, _x: i32, _y: i32) {
            self.0.lock().push("move")
        }
    }

    #[test]
    fn min_size() {
        assert_eq!(clamp_rect(10.0, 20.0, 500.0, 300.0, 1100.0, 680.0), (10, 20, 1100, 680));
        assert_eq!(clamp_rect(10.0, 20.0, 1500.0, 900.0, 1100.0, 680.0), (10, 20, 1500, 900));
    }

    #[test]
    fn drag_out_of_maximised_keeps_cursor_on_bar() {
        let (x, y, w, h) = restore_rect_for_drag((300, 200, 1600, 940), 1000.0, 30.0, 0.5);
        assert_eq!((x, w, h), (200, 1600, 940));
        assert!(y <= 30);
    }

    #[test]
    fn only_win_methods_are_exposed() {
        assert!(METHODS.iter().all(|m| m.starts_with("win_")));
        let api = WindowApi::new(Box::new(Fake::default()), None, (1100, 680));
        assert!(api.call("on_shown", &[]).is_err());
    }

    #[test]
    fn buttons_work_without_win32() {
        let f = Fake::default();
        let api = WindowApi::new(Box::new(f.clone()), None, (1100, 680));
        assert_eq!(api.call("win_state", &[]).unwrap()["native"], json!(true));
        assert_eq!(api.call("win_toggle_max", &[]).unwrap()["maximized"], json!(true));
        assert_eq!(api.call("win_toggle_max", &[]).unwrap()["maximized"], json!(false));
        api.call("win_minimize", &[]).unwrap();
        api.call("win_close", &[]).unwrap();
        assert_eq!(*f.0.lock(), vec!["maximize", "restore", "minimize", "destroy"]);
    }

    #[test]
    fn page_has_the_capsule() {
        let web = scc_core::paths::shell_web();
        let html = std::fs::read_to_string(web.join("index.html")).unwrap();
        assert!(html.contains("id=\"wincaps\""));
        assert!(html.contains("winframe.js"));
        assert!(web.join("winframe.js").exists());
    }

    #[test]
    fn hit_codes() {
        assert_eq!(hit_code("caption"), Some(2));
        assert_eq!(hit_code(""), Some(2));
        assert_eq!(hit_code("n"), Some(12));
        assert_eq!(hit_code("se"), Some(17));
        assert_eq!(hit_code("w"), Some(10));
        assert_eq!(hit_code("bogus"), None);
    }

    #[test]
    fn points_lparam_handles_monitors_left_of_main() {
        let lp = points_lparam(-100, 50);
        assert_eq!(lp & 0xFFFF, (-100isize) & 0xFFFF);
        assert_eq!(lp >> 16, 50);
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn snap_styles_include_frame_and_maximise_box() {
        assert!(SNAP_STYLES & WS_THICKFRAME != 0);
        assert!(SNAP_STYLES & WS_MAXIMIZEBOX != 0);
        assert!(SNAP_STYLES & WS_CAPTION != 0);
    }

    #[test]
    fn no_snap_without_win32_falls_back() {
        let api = WindowApi::new(Box::new(Fake::default()), None, (1100, 680));
        assert_eq!(api.win_state()["snap"], json!(false));
        assert_eq!(api.call("win_begin", &[json!("caption")]).unwrap(), json!(false));
    }

    #[test]
    fn page_hands_drags_to_windows() {
        let js = std::fs::read_to_string(scc_core::paths::shell_web().join("winframe.js")).unwrap();
        assert!(js.contains("native(\"caption\")"));
        assert!(js.contains("native(edge)"));
        assert!(js.contains("addEventListener(\"resize\", syncState)"));
    }
}
