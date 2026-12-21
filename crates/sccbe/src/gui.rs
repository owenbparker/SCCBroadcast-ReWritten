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
pub use imp::{quit, run_hidden_loop, run_main};

#[cfg(not(windows))]
pub fn quit() {}
#[cfg(not(windows))]
pub fn run_hidden_loop() {}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::winframe::{FrameWindow, WindowApi, METHODS};
    use parking_lot::Mutex;
    use scc_core::window::{Rect, WindowHost, WindowSpec};
    use serde_json::Value;
    use std::collections::{HashMap, HashSet};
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

    /// The HUD window's styles: cut out the background colour, clicks pass
    /// through, not in the taskbar / Alt+Tab, never takes focus; no dark
    /// Mica backdrop (Windows 11 draws it behind the cut-out); topmost over
    /// the screen; square corners.
    fn make_overlay(hwnd: isize, click_through: bool, rect: Rect) {
        use windows::Win32::Foundation::{COLORREF, HWND};
        use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
        use windows::Win32::UI::WindowsAndMessaging::*;
        let h = HWND(hwnd as *mut _);
        unsafe {
            for (attr, value) in [(38, 1i32), (20, 0), (33, 1)] {
                // SYSTEMBACKDROP_TYPE = none, IMMERSIVE_DARK_MODE = off, square corners
                let v = value;
                let _ = DwmSetWindowAttribute(h, DWMWINDOWATTRIBUTE(attr), &v as *const i32 as *const _, 4);
            }
            let style = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            let mut want = style | WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
            if click_through {
                want |= WS_EX_TRANSPARENT.0;
            }
            if style != want {
                SetWindowLongW(h, GWL_EXSTYLE, want as i32);
                let key = KEY_RGB.0 as u32 | (KEY_RGB.1 as u32) << 8 | (KEY_RGB.2 as u32) << 16;
                let _ = SetLayeredWindowAttributes(h, COLORREF(key), 255, LWA_COLORKEY | LWA_ALPHA);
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
        /// Minimised: the page was hidden (shown again when the window comes back).
        hidden: bool,
    }

    impl Entry {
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
            let bg = spec.background.unwrap_or(if spec.overlay { KEY_RGB } else { APP_BG });
            let proxy = self.proxy.clone();
            let mut b = WebViewBuilder::new_with_web_context(&mut self.ctx)
                .with_url(&spec.url)
                .with_devtools(self.debug)
                .with_background_color((bg.0, bg.1, bg.2, 255))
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
                .with_skip_taskbar(spec.overlay)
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
            self.entries.insert(spec.id.clone(), Entry { window, webview, spec, hidden: false });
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

        /// Keep the HUD windows above the game.
        fn keep_on_top(&mut self) {
            let mut any = false;
            for e in self.entries.values() {
                if e.spec.overlay {
                    any = true;
                    let rect = e.spec.rect.unwrap_or_else(|| monitors().first().copied().unwrap_or((0, 0, 1920, 1080)));
                    place_on_top(e.window.hwnd(), rect);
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
        lp.entries.insert(MAIN.into(), Entry { window, webview, spec, hidden: false });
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
