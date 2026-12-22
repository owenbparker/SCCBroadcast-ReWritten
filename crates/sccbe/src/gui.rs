//! Port of sccbe/gui.py: the desktop app: one window with the top bar, and
//! every part of SCC Broadcast Engine running inside it.
//!
//! The window loop (tao + wry, i.e. WebView2) runs on the main thread and is
//! also the app's [`scc_core::window::WindowHost`]: parts ask it for their
//! windows (the HUD over the game: borderless, colour-keyed see-through,
//! click-through, always on top, never takes focus, not in the taskbar; and
//! normal extra windows such as HUD Builder's Custom design).
//!
//! The window code is Windows-only (`cfg(windows)`); elsewhere
//! [`window_loop_available`] is false and the app runs as with `--no-window`.

use scc_core::pyjson;
use std::time::Duration;

pub const TITLE: &str = "SCC Broadcast Engine";
/// The main window's minimum size.
pub const MIN_SIZE: (u32, u32) = (1100, 680);
/// The HUD window's background: painted in this colour and then cut out, so
/// only the HUD shows. Nearly black, so any soft edges blend in.
pub const KEY_RGB: (u8, u8, u8) = (1, 0, 1);
/// The app's background (`#0c0c0e`).
pub const APP_BG: (u8, u8, u8) = (0x0c, 0x0c, 0x0e);

/// `message_box(text, title, error)`.
pub fn message_box(text: &str, title: &str, error: bool) {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION};
        unsafe {
            MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), if error { MB_ICONERROR } else { MB_ICONINFORMATION });
        }
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        println!("{}: {}", title, text);
    }
}

/// `already_running(port)`: is SCC Broadcast Engine already answering there?
pub fn already_running(port: u16) -> bool {
    match crate::net::get_json(&format!("http://127.0.0.1:{}/api/state", port), 2.0) {
        Ok(v) => v.get("app").and_then(|a| a.get("name")).and_then(|n| n.as_str()) == Some(TITLE),
        Err(_) => false,
    }
}

/// `webbrowser.open(url)`.
pub fn open_browser(url: &str) {
    #[cfg(windows)]
    let r = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).creation_flags(0x0800_0000).spawn()
    };
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = r {
        crate::log::log(format!("Couldn't open the web browser: {}", e), "warn");
    }
}

/// Can this build open windows (Windows with WebView2's library)?
pub fn window_loop_available() -> bool {
    cfg!(windows)
}

/// The JavaScript that gives the main window's page `window.pywebview.api`
/// (pywebview's js_api: each `win_*` method returns a Promise) and fires
/// `pywebviewready`.
pub fn api_script(methods: &[&str]) -> String {
    let names = pyjson::dumps(&serde_json::json!(methods));
    format!(
        r#"(function () {{
  if (window.pywebview) return;
  var n = 0, wait = {{}};
  window.__sccbe_reply = function (id, ok, v) {{
    var w = wait[id]; if (!w) return; delete wait[id];
    if (ok) w[0](v); else w[1](new Error(v));
  }};
  var api = {{}};
  {names}.forEach(function (m) {{
    api[m] = function () {{
      var a = Array.prototype.slice.call(arguments);
      return new Promise(function (res, rej) {{
        var id = ++n; wait[id] = [res, rej];
        window.ipc.postMessage(JSON.stringify({{id: id, m: m, a: a}}));
      }});
    }};
  }});
  window.pywebview = {{api: api, token: ""}};
  var ready = function () {{ window.dispatchEvent(new CustomEvent("pywebviewready")); }};
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", ready); else setTimeout(ready, 0);
}})();"#
    )
}

/// The script that answers call `id` in the page.
pub fn reply_script(id: i64, result: &Result<serde_json::Value, String>) -> String {
    match result {
        Ok(v) => format!("window.__sccbe_reply({}, true, {})", id, pyjson::dumps(v)),
        Err(e) => format!("window.__sccbe_reply({}, false, {})", id, pyjson::dumps(&serde_json::json!(e))),
    }
}

/// How long the HUD-over-the-game windows wait between putting themselves
/// back on top (the game comes to the front whenever it's clicked).
pub const ON_TOP_EVERY: Duration = Duration::from_secs(2);

#[cfg(windows)]
pub use imp::{overlay_self_test, quit, run_hidden_loop, run_main};

#[cfg(not(windows))]
pub fn quit() {}
#[cfg(not(windows))]
pub fn run_hidden_loop() {}
#[cfg(not(windows))]
pub fn overlay_self_test(_out_dir: &std::path::Path) -> Result<String, String> {
    Err("The HUD window needs Windows".into())
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::winframe::{FrameWindow, WindowApi, METHODS};
    use parking_lot::Mutex;
    use scc_core::window::{follow_screen, Rect, WindowHost, WindowSpec};
    use serde_json::Value;
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::time::Instant;
    use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
    use tao::event::{Event, StartCause, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
    use tao::platform::run_return::EventLoopExtRunReturn;
    use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows, WindowExtWindows};
    use tao::window::{Icon, Window, WindowBuilder, WindowId};

    /// The exe's own icon (resource 1, see build.rs): none in a build without it.
    fn app_icon() -> Option<Icon> {
        Icon::from_resource(1, None).ok()
    }
    use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows};

    pub enum Ev {
        Open(WindowSpec),
        Close(String),
        Eval(String, String),
        Frame(&'static str),
        Quit,
    }

    struct Host {
        proxy: Mutex<EventLoopProxy<Ev>>,
        open: Mutex<HashSet<String>>,
    }

    impl Host {
        fn send(&self, e: Ev) {
            let _ = self.proxy.lock().send_event(e);
        }
    }

    impl WindowHost for Host {
        fn open(&self, spec: WindowSpec) {
            self.open.lock().insert(spec.id.clone());
            self.send(Ev::Open(spec));
        }
        fn close(&self, id: &str) {
            self.open.lock().remove(id);
            self.send(Ev::Close(id.to_string()));
        }
        fn is_open(&self, id: &str) -> bool {
            self.open.lock().contains(id)
        }
        fn monitors(&self) -> Vec<Rect> {
            monitors()
        }
        fn eval(&self, id: &str, js: &str) {
            self.send(Ev::Eval(id.to_string(), js.to_string()));
        }
        fn quit(&self) {
            self.send(Ev::Quit);
        }
    }

    static HOST: OnceLock<Arc<Host>> = OnceLock::new();

    /// Closes the window loop (and so the app's windows).
    pub fn quit() {
        if let Some(h) = HOST.get() {
            h.send(Ev::Quit);
        }
    }

    /// Each screen's (x, y, width, height), the main screen first, then left
    /// to right (overlay_window.py `monitors`).
    pub fn monitors() -> Vec<Rect> {
        use windows::core::BOOL;
        use windows::Win32::Foundation::{LPARAM, RECT};
        use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
        unsafe extern "system" fn each(h: HMONITOR, _dc: HDC, _r: *mut RECT, data: LPARAM) -> BOOL {
            let found = &mut *(data.0 as *mut Vec<(bool, i32, i32, i32, i32)>);
            let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(h, &mut info);
            let r = info.rcMonitor;
            found.push((info.dwFlags & 1 == 0, r.left, r.top, r.right - r.left, r.bottom - r.top));
            BOOL(1)
        }
        let mut found: Vec<(bool, i32, i32, i32, i32)> = Vec::new();
        unsafe {
            let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut found as *mut _ as isize));
        }
        found.sort_by_key(|m| (m.0, m.1, m.2));
        found.into_iter().map(|m| (m.1, m.2, m.3, m.4)).collect()
    }

    /// How the HUD window is made see-through. "alpha" (the default): a
    /// see-through window and page (per pixel), layered for click-through
    /// with full opacity. "colorkey": the old way, the background painted in
    /// [`KEY_RGB`] and cut out; WebView2's GPU drawing isn't part of a
    /// colour-keyed window, so the HUD window showed all black (v3.0.8).
    /// SCCBE_OVERLAY_METHOD picks one (for the self-test).
    fn overlay_method() -> String {
        std::env::var("SCCBE_OVERLAY_METHOD").unwrap_or_else(|_| "alpha".into())
    }

    /// The HUD window's styles: clicks pass through, not in the taskbar /
    /// Alt+Tab, never takes focus; no dark Mica backdrop (Windows 11 draws
    /// it behind the page); topmost over the screen; square corners.
    fn make_overlay(hwnd: isize, click_through: bool, rect: Rect) {
        use windows::Win32::Foundation::{COLORREF, HWND};
        use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
        use windows::Win32::UI::WindowsAndMessaging::*;
        let h = HWND(hwnd as *mut _);
        let method = overlay_method();
        unsafe {
            for (attr, value) in [(38, 1i32), (20, 0), (33, 1)] {
                // SYSTEMBACKDROP_TYPE = none, IMMERSIVE_DARK_MODE = off, square corners
                let v = value;
                let _ = DwmSetWindowAttribute(h, DWMWINDOWATTRIBUTE(attr), &v as *const i32 as *const _, 4);
            }
            let style = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            let mut want = style | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
            if click_through {
                // (clicks pass through only a layered window)
                want |= WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
            }
            if method == "colorkey" {
                want |= WS_EX_LAYERED.0;
            }
            if style == want {
                // (all set already: this also runs every few seconds, to put
                // back styles the window library rewrote)
                place_on_top(hwnd, rect);
                return;
            }
            SetWindowLongW(h, GWL_EXSTYLE, want as i32);
            if want & WS_EX_LAYERED.0 != 0 {
                if method == "colorkey" {
                    let key = KEY_RGB.0 as u32 | (KEY_RGB.1 as u32) << 8 | (KEY_RGB.2 as u32) << 16;
                    let _ = SetLayeredWindowAttributes(h, COLORREF(key), 255, LWA_COLORKEY | LWA_ALPHA);
                } else {
                    let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
                }
            }
        }
        place_on_top(hwnd, rect);
    }

    fn place_on_top(hwnd: isize, rect: Rect) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let (x, y, w, h) = rect;
        unsafe {
            let _ = SetWindowPos(HWND(hwnd as *mut _), Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    fn click_through(hwnd: isize) {
        use windows::Win32::Foundation::{COLORREF, HWND};
        use windows::Win32::UI::WindowsAndMessaging::*;
        let h = HWND(hwnd as *mut _);
        unsafe {
            let style = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            SetWindowLongW(h, GWL_EXSTYLE, (style | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as i32);
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
        }
    }

    struct Entry {
        window: Window,
        webview: WebView,
        spec: WindowSpec,
        /// The page couldn't be loaded (the part wasn't answering yet, the
        /// GFX PC is off): the browser shows its error page. Tried again.
        failed: Arc<AtomicBool>,
        /// Minimised: the page was hidden (shown again when the window comes back).
        hidden: bool,
    }

    impl Entry {
        /// Where a HUD window belongs now (its screen can change size, move
        /// or go away while it's open).
        fn overlay_rect(&self, screens: &[Rect]) -> Rect {
            match (self.spec.rect, self.spec.screen) {
                (Some(home), Some(index)) => follow_screen(home, index, screens),
                (Some(home), None) => home,
                (None, _) => screens.first().copied().unwrap_or((0, 0, 1920, 1080)),
            }
        }

        /// Loads the page again when the last look found the browser's error
        /// page, then looks again (the answer comes back later, on this thread).
        fn retry_page(&self) {
            if self.failed.swap(false, Ordering::SeqCst) {
                let _ = self.webview.load_url(&self.spec.url);
                return;
            }
            let failed = self.failed.clone();
            let _ = self.webview.evaluate_script_with_callback("location.protocol", move |v| {
                failed.store(v.contains("chrome-error:"), Ordering::SeqCst);
            });
        }

        /// The window was minimised (a 0 x 0 size) or came back from it.
        ///
        /// Coming back from minimised to maximised (or full screen), WebView2
        /// kept drawing the old, stale picture and took no clicks until the
        /// window was moved. So: the page is hidden while minimised (WebView2's
        /// advice, and it saves the drawing), and afterwards shown, fitted to
        /// the whole window again and told where the window is now (what
        /// moving the window did).
        fn sized(&mut self, size: PhysicalSize<u32>) {
            if self.spec.overlay {
                return;
            }
            if size.width == 0 || size.height == 0 {
                if !self.hidden {
                    self.hidden = true;
                    let _ = self.webview.set_visible(false);
                }
                return;
            }
            let was_hidden = std::mem::replace(&mut self.hidden, false);
            if was_hidden {
                let _ = self.webview.set_visible(true);
            }
            self.fit(size);
            if was_hidden {
                let _ = self.webview.focus();
            }
        }

        fn fit(&self, size: PhysicalSize<u32>) {
            let _ = self.webview.set_bounds(wry::Rect {
                position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                size: wry::dpi::PhysicalSize::new(size.width, size.height).into(),
            });
            crate::winframe::win::moved(self.window.hwnd() as isize);
        }
    }

    /// The main window's frame calls (minimise, close...) go through the loop.
    struct FrameOps(Mutex<EventLoopProxy<Ev>>);
    impl FrameWindow for FrameOps {
        fn maximize(&self) {
            let _ = self.0.lock().send_event(Ev::Frame("maximize"));
        }
        fn restore(&self) {
            let _ = self.0.lock().send_event(Ev::Frame("restore"));
        }
        fn minimize(&self) {
            let _ = self.0.lock().send_event(Ev::Frame("minimize"));
        }
        fn destroy(&self) {
            let _ = self.0.lock().send_event(Ev::Frame("destroy"));
        }
        fn move_to(&self, _x: i32, _y: i32) {}
    }

    const MAIN: &str = "main";

    fn browser_args() -> &'static str {
        // (wry's own, plus: the Observer Client shows the GFX PC's HUD over
        // https, with the certificate that PC made for itself)
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --ignore-certificate-errors"
    }

    fn webview_data_dir() -> std::path::PathBuf {
        let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        base.join("SCC Broadcast Engine RS").join("WebView2")
    }

    struct Loop {
        entries: HashMap<String, Entry>,
        ids: HashMap<WindowId, String>,
        ctx: WebContext,
        proxy: EventLoopProxy<Ev>,
        debug: bool,
        api: Option<Arc<WindowApi>>,
        next_top: Option<Instant>,
        /// Closing this window closes the app (None: the hidden loop of a part
        /// run as its own program).
        main: Option<String>,
    }

    impl Loop {
        fn build_webview(&mut self, window: &Window, spec: &WindowSpec, main_url: Option<&str>) -> wry::Result<WebView> {
            let bg = spec.background.unwrap_or(APP_BG);
            let proxy = self.proxy.clone();
            let mut b = WebViewBuilder::new_with_web_context(&mut self.ctx)
                .with_url(&spec.url)
                .with_devtools(self.debug)
                // The HUD over the game: a see-through page in a see-through
                // window (per-pixel, so soft edges and shadows blend with the game).
                .with_transparent(spec.overlay && spec.background.is_none() && overlay_method() != "colorkey")
                .with_background_color(if spec.overlay && spec.background.is_none() { (KEY_RGB.0, KEY_RGB.1, KEY_RGB.2, 255) } else { (bg.0, bg.1, bg.2, 255) })
                .with_additional_browser_args(browser_args())
                .with_focused(!spec.overlay)
                .with_new_window_req_handler(|url, _features| {
                    // (links that open a new window go to the web browser, as pywebview did)
                    open_browser(&url);
                    NewWindowResponse::Deny
                });
            if let (Some(origin), Some(api)) = (main_url, self.api.clone()) {
                let origin = origin.trim_end_matches('/').to_string();
                b = b.with_initialization_script_for_main_only(api_script(METHODS), true).with_ipc_handler(move |req| {
                    let from = req.uri().to_string();
                    if !(from == origin || from.starts_with(&format!("{}/", origin))) {
                        return; // (only the app's own page, not frames from other ports)
                    }
                    let Ok(msg) = serde_json::from_str::<Value>(req.body()) else { return };
                    let id = msg.get("id").and_then(Value::as_i64).unwrap_or(0);
                    let m = msg.get("m").and_then(Value::as_str).unwrap_or("").to_string();
                    let a: Vec<Value> = msg.get("a").and_then(Value::as_array).cloned().unwrap_or_default();
                    let api = api.clone();
                    let proxy = proxy.clone();
                    let answer = move || {
                        let r = api.call(&m, &a);
                        let _ = proxy.send_event(Ev::Eval(MAIN.to_string(), reply_script(id, &r)));
                    };
                    if WindowApi::blocks(msg.get("m").and_then(Value::as_str).unwrap_or("")) {
                        std::thread::spawn(answer);
                    } else {
                        answer();
                    }
                });
            }
            b.build(window)
        }

        fn open(&mut self, target: &EventLoopWindowTarget<Ev>, spec: WindowSpec) {
            if let Some(e) = self.entries.get_mut(&spec.id) {
                // Open already: move it / load the new address.
                if e.spec.url != spec.url {
                    let _ = e.webview.load_url(&spec.url);
                }
                if let Some((x, y, w, h)) = spec.rect {
                    e.window.set_outer_position(PhysicalPosition::new(x, y));
                    e.window.set_inner_size(PhysicalSize::new(w as u32, h as u32));
                }
                e.spec = spec;
                return;
            }
            let mut wb = WindowBuilder::new()
                .with_title(&spec.title)
                .with_window_icon(app_icon())
                .with_decorations(!spec.overlay)
                .with_resizable(spec.resizable && !spec.overlay)
                .with_always_on_top(spec.on_top || spec.overlay)
                .with_focused(!spec.overlay)
                .with_focusable(!spec.overlay)
                .with_skip_taskbar(spec.overlay)
                .with_transparent(spec.overlay && overlay_method() != "colorkey")
                .with_undecorated_shadow(!spec.overlay);
            match spec.rect {
                Some((x, y, w, h)) => {
                    wb = wb.with_position(PhysicalPosition::new(x, y)).with_inner_size(PhysicalSize::new(w as u32, h as u32));
                }
                None => wb = wb.with_inner_size(LogicalSize::new(spec.size.0, spec.size.1)),
            }
            let window = match wb.build(target) {
                Ok(w) => w,
                Err(e) => {
                    crate::log::log(format!("Couldn't open the window {}: {}", spec.title, e), "warn");
                    self.forget(&spec.id);
                    return;
                }
            };
            let webview = match self.build_webview(&window, &spec, None) {
                Ok(v) => v,
                Err(e) => {
                    crate::log::log(format!("Couldn't open the window {}: {}", spec.title, e), "warn");
                    self.forget(&spec.id);
                    return;
                }
            };
            if spec.overlay {
                let rect = spec.rect.unwrap_or_else(|| monitors().first().copied().unwrap_or((0, 0, 1920, 1080)));
                make_overlay(window.hwnd(), true, rect);
                self.next_top.get_or_insert(Instant::now() + ON_TOP_EVERY);
            } else if spec.click_through {
                click_through(window.hwnd());
            }
            self.ids.insert(window.id(), spec.id.clone());
            self.entries.insert(spec.id.clone(), Entry { window, webview, spec, failed: Default::default(), hidden: false });
        }

        fn forget(&mut self, id: &str) {
            if let Some(h) = HOST.get() {
                h.open.lock().remove(id);
            }
        }

        fn close(&mut self, id: &str) {
            if let Some(e) = self.entries.remove(id) {
                self.ids.remove(&e.window.id());
            }
            self.forget(id);
        }

        fn close_all(&mut self) {
            let ids: Vec<String> = self.entries.keys().cloned().collect();
            for id in ids {
                self.close(&id);
            }
        }

        /// Keep the HUD windows above the game, over the whole of their
        /// screen, with their page loaded.
        fn keep_on_top(&mut self) {
            let mut any = false;
            let screens = monitors();
            for e in self.entries.values() {
                if e.spec.overlay {
                    any = true;
                    make_overlay(e.window.hwnd(), true, e.overlay_rect(&screens));
                    e.retry_page();
                }
            }
            self.next_top = if any { Some(Instant::now() + ON_TOP_EVERY) } else { None };
        }

        fn run(mut self, mut event_loop: tao::event_loop::EventLoop<Ev>) {
            event_loop.run_return(move |event, target, flow| {
                match event {
                    Event::NewEvents(StartCause::ResumeTimeReached { .. }) => self.keep_on_top(),
                    Event::UserEvent(Ev::Open(spec)) => self.open(target, spec),
                    Event::UserEvent(Ev::Close(id)) => self.close(&id),
                    Event::UserEvent(Ev::Eval(id, js)) => {
                        if let Some(e) = self.entries.get(&id) {
                            let _ = e.webview.evaluate_script(&js);
                        }
                    }
                    Event::UserEvent(Ev::Frame(op)) => {
                        if let Some(e) = self.entries.get(MAIN) {
                            match op {
                                "maximize" => e.window.set_maximized(true),
                                "restore" => e.window.set_maximized(false),
                                "minimize" => e.window.set_minimized(true),
                                _ => {
                                    self.close_all();
                                    *flow = ControlFlow::Exit;
                                    return;
                                }
                            }
                        }
                    }
                    Event::UserEvent(Ev::Quit) => {
                        self.close_all();
                        *flow = ControlFlow::Exit;
                        return;
                    }
                    Event::WindowEvent { window_id, event: WindowEvent::Resized(size), .. } => {
                        if let Some(e) = self.ids.get(&window_id).and_then(|id| self.entries.get_mut(id)) {
                            e.sized(size);
                        }
                    }
                    Event::WindowEvent { window_id, event: WindowEvent::Focused(true), .. } => {
                        // (Also on coming back with Alt+Tab or the taskbar: refit if
                        // the page's size no longer matches the window.)
                        if let Some(e) = self.ids.get(&window_id).and_then(|id| self.entries.get_mut(id)) {
                            let size = e.window.inner_size();
                            e.sized(size);
                        }
                    }
                    Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } => {
                        if let Some(id) = self.ids.get(&window_id).cloned() {
                            if Some(&id) == self.main.as_ref() {
                                // Closing the main window closes the app: the HUD-over-the-game
                                // windows and any chat windows go with it.
                                self.close_all();
                                *flow = ControlFlow::Exit;
                                return;
                            }
                            self.close(&id);
                        }
                    }
                    _ => {}
                }
                *flow = match self.next_top {
                    Some(t) => ControlFlow::WaitUntil(t),
                    None => ControlFlow::Wait,
                };
            });
        }
    }

    fn new_loop(debug: bool) -> (tao::event_loop::EventLoop<Ev>, Loop) {
        let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
        let proxy = event_loop.create_proxy();
        let host = HOST.get_or_init(|| Arc::new(Host { proxy: Mutex::new(proxy.clone()), open: Mutex::new(HashSet::new()) }));
        scc_core::window::set_host(Some(host.clone() as Arc<dyn WindowHost>));
        let dir = webview_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let lp = Loop {
            entries: HashMap::new(),
            ids: HashMap::new(),
            ctx: WebContext::new(Some(dir)),
            proxy,
            debug,
            api: None,
            next_top: None,
            main: None,
        };
        (event_loop, lp)
    }


    /// Points (fractions of the screen) the self-test's HUD page leaves empty,
    /// and one it draws on (the white box).
    const EMPTY_POINTS: [(f64, f64); 5] = [(0.5, 0.6), (0.3, 0.75), (0.7, 0.75), (0.5, 0.45), (0.1, 0.3)];
    const HUD_POINT: (f64, f64) = (0.5, 0.2);
    const TEST_PAGE: &str = "<html><body style='margin:0;background:transparent'>\
        <div style='position:fixed;left:40%;top:10%;width:20%;height:20%;background:#ffffff'></div></body></html>";

    /// Serves [`TEST_PAGE`] at `addr` until the program ends.
    fn serve_test_page(addr: std::net::SocketAddr) {
        use std::io::{Read, Write};
        std::thread::spawn(move || {
            let Ok(l) = std::net::TcpListener::bind(addr) else { return };
            for mut c in l.incoming().flatten() {
                std::thread::spawn(move || {
                    let _ = c.read(&mut [0u8; 4096]);
                    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", TEST_PAGE.len(), TEST_PAGE);
                });
            }
        });
    }

    /// The whole of one screen, as 32-bit BGRA rows (top first).
    fn grab_screen(r: Rect) -> Vec<u8> {
        use windows::Win32::Graphics::Gdi::*;
        let (x, y, w, h) = r;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp.into());
            let _ = BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY | CAPTUREBLT);
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            GetDIBits(mem, bmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
        }
        buf
    }

    fn save_bmp(path: &std::path::Path, w: i32, h: i32, bgra: &[u8]) {
        let size = 54 + bgra.len() as u32;
        let mut f = Vec::with_capacity(size as usize);
        f.extend_from_slice(b"BM");
        f.extend_from_slice(&size.to_le_bytes());
        f.extend_from_slice(&[0, 0, 0, 0]);
        f.extend_from_slice(&54u32.to_le_bytes());
        f.extend_from_slice(&40u32.to_le_bytes());
        f.extend_from_slice(&w.to_le_bytes());
        f.extend_from_slice(&(-h).to_le_bytes());
        f.extend_from_slice(&1u16.to_le_bytes());
        f.extend_from_slice(&32u16.to_le_bytes());
        f.extend_from_slice(&[0u8; 24]);
        f.extend_from_slice(bgra);
        let _ = std::fs::write(path, f);
    }

    fn click_at(x: i32, y: i32) {
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;
        unsafe {
            let _ = SetCursorPos(x, y);
            let mk = |f| INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: f, ..Default::default() } },
            };
            SendInput(&[mk(MOUSEEVENTF_LEFTDOWN), mk(MOUSEEVENTF_LEFTUP)], std::mem::size_of::<INPUT>() as i32);
        }
    }

    /// The build's check of the HUD window (as the Python's
    /// overlay_window.self_test): a red window fills the main screen, the HUD
    /// window goes over it with a page that draws one white box (and that only
    /// starts answering once the window has tried it: it must try again); then the red
    /// must show through the empty parts, the box must be drawn, and a click
    /// on an empty part must reach the red window. Saves overlay-test.bmp in
    /// `out_dir`. Ok: what was seen (all passed); Err: what failed.
    pub fn overlay_self_test(out_dir: &std::path::Path) -> Result<String, String> {
        use std::sync::atomic::AtomicI64;
        let (mut event_loop, mut lp) = new_loop(false);
        // (a port nothing listens on yet)
        let addr = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?;
        let mut kept = Instant::now();
        let (mut next_look, mut clicked) = (24.0, 0.0);
        let screen = monitors().first().copied().unwrap_or((0, 0, 1920, 1080));
        let start = Instant::now();
        let clicks = Arc::new(AtomicI64::new(-1));
        let mut step = 0;
        let mut result: Result<String, String> = Err("didn't finish".into());
        let mut seen = String::new();
        let out = out_dir.to_path_buf();
        event_loop.run_return(|event, target, flow| {
            *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(250));
            if let Event::UserEvent(Ev::Quit) = event {
                *flow = ControlFlow::Exit;
                return;
            }
            let t = start.elapsed().as_secs_f64();
            let (x, y, w, h) = screen;
            let at = |fx: f64, fy: f64| ((fx * w as f64) as i32, (fy * h as f64) as i32);
            // (as the app's loop does)
            if kept.elapsed() > ON_TOP_EVERY {
                kept = Instant::now();
                lp.keep_on_top();
            }
            match step {
                0 => {
                    lp.open(target, WindowSpec {
                        id: "overlay-test-red".into(),
                        title: "overlay-test-red".into(),
                        url: "data:text/html,<body style='margin:0;background:%23ff0000;height:100vh' onmousedown='window.clicks=(window.clicks||0)+1'></body>".into(),
                        rect: Some(screen),
                        background: Some((255, 0, 0)),
                        ..Default::default()
                    });
                    step = 1;
                }
                1 if t > 4.0 => {
                    lp.open(target, WindowSpec {
                        id: "overlay-test-hud".into(),
                        title: "overlay-test-hud".into(),
                        url: format!("http://{addr}/"),
                        rect: Some(screen),
                        screen: Some(0),
                        overlay: true,
                        ..Default::default()
                    });
                    step = 2;
                }
                2 if t > 12.0 => {
                    serve_test_page(addr);
                    step = 21;
                }
                21 if t > next_look => {
                    next_look = t + 2.0;
                    let shot = grab_screen(screen);
                    save_bmp(&out.join("overlay-test.bmp"), w, h, &shot);
                    let px = |fx: f64, fy: f64| {
                        let (px, py) = at(fx, fy);
                        let i = ((py * w + px) * 4) as usize;
                        (shot[i + 2], shot[i + 1], shot[i])
                    };
                    let red = |p: (u8, u8, u8)| p.0 > 200 && p.1 < 60 && p.2 < 60;
                    let empties: Vec<_> = EMPTY_POINTS.iter().map(|&(fx, fy)| px(fx, fy)).collect();
                    let hud = px(HUD_POINT.0, HUD_POINT.1);
                    seen = format!("method {}: empty parts {:?}, HUD box {:?}", overlay_method(), empties, hud);
                    if (!empties.iter().all(|&p| red(p)) || red(hud)) && t < 70.0 {
                        // Not drawn yet: WebView2 can take long to start on a busy
                        // machine, so it's looked at again until it is.
                    } else if !empties.iter().all(|&p| red(p)) {
                        result = Err(format!("the HUD window isn't see-through ({seen})"));
                        step = 9;
                    } else if red(hud) {
                        result = Err(format!("the HUD isn't drawn ({seen})"));
                        step = 9;
                    } else {
                        let (cx, cy) = at(0.5, 0.6);
                        click_at(x + cx, y + cy);
                        clicked = t;
                        step = 3;
                    }
                }
                3 if t > clicked + 2.0 => {
                    if let Some(e) = lp.entries.get("overlay-test-red") {
                        let c = clicks.clone();
                        let _ = e.webview.evaluate_script_with_callback("window.clicks||0", move |v| {
                            c.store(v.trim().parse().unwrap_or(0), Ordering::SeqCst);
                        });
                    }
                    step = 4;
                }
                4 if t > clicked + 4.0 => {
                    let n = clicks.load(Ordering::SeqCst);
                    result = if n > 0 { Ok(format!("{seen}; the click reached the window underneath")) } else { Err(format!("a click on the HUD window didn't reach the window underneath ({seen}; clicks {n})")) };
                    step = 9;
                }
                9 => {
                    lp.close_all();
                    *flow = ControlFlow::Exit;
                }
                _ if t > 90.0 => {
                    lp.close_all();
                    *flow = ControlFlow::Exit;
                }
                _ => {}
            }
        });
        result
    }

    /// The app window (frameless, its own title bar: winframe.rs) on `url`;
    /// returns when it's closed. Err: no window could be opened (no
    /// WebView2): the caller uses the web browser instead.
    pub fn run_main(title: &str, url: &str, debug: bool, on_ready: impl FnOnce()) -> Result<(), String> {
        let (event_loop, mut lp) = new_loop(debug);
        let window = WindowBuilder::new()
            .with_title(title)
            .with_window_icon(app_icon())
            .with_decorations(false)
            .with_inner_size(LogicalSize::new(1600, 940))
            .with_min_inner_size(LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1))
            .build(&event_loop)
            .map_err(|e| e.to_string())?;
        let frame = FrameOps(Mutex::new(lp.proxy.clone()));
        let api = Arc::new(WindowApi::new(Box::new(frame), Some(window.hwnd()), MIN_SIZE));
        lp.api = Some(api.clone());
        let spec = WindowSpec { id: MAIN.into(), title: title.into(), url: url.into(), background: Some(APP_BG), ..Default::default() };
        let webview = lp.build_webview(&window, &spec, Some(url)).map_err(|e| e.to_string())?;
        // No Windows title bar: the page draws its own window buttons.
        api.on_shown();
        lp.ids.insert(window.id(), MAIN.into());
        lp.entries.insert(MAIN.into(), Entry { window, webview, spec, failed: Default::default(), hidden: false });
        lp.main = Some(MAIN.into());
        if let Some(h) = HOST.get() {
            h.open.lock().insert(MAIN.into());
        }
        on_ready();
        lp.run(event_loop);
        scc_core::window::set_host(None);
        Ok(())
    }

    /// A part as its own program with a HUD-over-the-game window: the window
    /// loop with no window until the part opens one; [`quit`] ends it.
    pub fn run_hidden_loop() {
        let (event_loop, lp) = new_loop(false);
        lp.run(event_loop);
        scc_core::window::set_host(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn api_script_has_every_method() {
        let js = api_script(crate::winframe::METHODS);
        assert!(js.contains("\"win_toggle_max\""));
        assert!(js.contains("pywebviewready"));
        assert_eq!(reply_script(3, &Ok(json!({"a": 1}))), "window.__sccbe_reply(3, true, {\"a\": 1})");
        assert_eq!(reply_script(4, &Err("x".into())), "window.__sccbe_reply(4, false, \"x\")");
    }
}
