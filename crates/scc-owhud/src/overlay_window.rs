//! Port of apps/owhud/owhud/overlay_window.py: the HUD in its own window
//! over the game (desktop app, Windows): "Show HUD on game".
//!
//! The window is borderless and covers one whole screen. Only the HUD is
//! drawn; everything else is see-through, and the mouse passes straight
//! through it to Overwatch underneath. It stays on top, so run Overwatch in
//! Borderless Windowed or Windowed mode.
//!
//! The window itself (cut-out background, click-through, no focus, always on
//! top, no Mica backdrop, square corners) is the app's window loop's
//! (`scc_core::window::host()`: `WindowSpec { overlay: true }`), which does
//! what the Python's `make_click_through`, `paint_background`, `no_backdrop`,
//! `place` and `_keep_on_top` did; this keeps the rest: which screen and
//! whose HUD.

use crate::net;
use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::pyjson::truthy;
use scc_core::store::JsonStore as Config;
use scc_core::window::{self, Rect, WindowSpec};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const TITLE: &str = "SCC Overwatch HUD - on top of the game";
pub const WINDOW_ID: &str = "owhud-overlay";

/// Each screen's (x, y, width, height), the main screen first.
pub fn monitors() -> Vec<Rect> {
    if !cfg!(windows) {
        return vec![];
    }
    window::host().map(|h| h.monitors()).unwrap_or_default()
}

/// The GFX PC's address as http://host:port from whatever was typed:
/// "192.168.2.40", "192.168.2.40:8785" or "http://192.168.2.40:8785/overlay".
pub fn gfx_base_url(text: &str) -> Result<String, String> {
    let mut text = text.trim().to_string();
    if text.is_empty() {
        return Err("Enter the GFX PC's address, e.g. http://192.168.2.40:8785/overlay".into());
    }
    if !text.contains("://") {
        text = format!("http://{}", text);
    }
    let bad = || format!("That doesn't look like an address: {}", text);
    let (scheme, rest) = text.split_once("://").unwrap();
    let scheme = scheme.to_ascii_lowercase();
    // (urlparse: the netloc runs to the first / ? or #)
    let netloc = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = netloc.rsplit_once('@').map(|x| x.1).unwrap_or(netloc);
    let (host, port): (String, Option<&str>) = if let Some(r) = hostport.strip_prefix('[') {
        let Some((h, after)) = r.split_once(']') else { return Err(bad()) };
        (h.to_ascii_lowercase(), after.strip_prefix(':'))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_ascii_lowercase(), Some(p)),
            None => (hostport.to_ascii_lowercase(), None),
        }
    };
    let port: u32 = match port {
        None | Some("") => 8785,
        Some(p) => match p.parse::<u32>() {
            Ok(n) if n <= 65535 && p.chars().all(|c| c.is_ascii_digit()) => {
                if n == 0 {
                    8785
                } else {
                    n
                }
            }
            _ => return Err(bad()),
        },
    };
    if (scheme != "http" && scheme != "https") || host.is_empty() {
        return Err(bad());
    }
    let host = if host.contains(':') { format!("[{}]", host) } else { host };
    Ok(format!("{}://{}:{}", scheme, host, port))
}

/// The https address a GFX PC's HUD is also served on, or None (an older
/// version, or https unavailable there).
pub fn secure_base(base: &str) -> Option<String> {
    let body = net::request(net::direct(false), "GET", &format!("{}/api/state", base), &[], None, 3.0).ok()?;
    let v: Value = serde_json::from_slice(&body).ok()?;
    let port = v.get("app")?.get("https_port").cloned().unwrap_or(Value::Null);
    if !truthy(&port) {
        return None;
    }
    let port = port.as_i64().or_else(|| port.as_f64().map(|f| f as i64))?;
    let host = base.split_once("://").map(|x| x.1).unwrap_or(base);
    let host = if let Some(r) = host.strip_prefix('[') {
        format!("[{}]", r.split(']').next().unwrap_or(""))
    } else {
        host.rsplit_once(':').map(|x| x.0).unwrap_or(host).to_string()
    };
    Some(format!("https://{}:{}", host, port))
}

pub struct OverlayWindow {
    config: Arc<Config>,
    pub port: u16,
    pub title: String,
    /// another PC's HUD (Observer Client); None for this PC's
    pub url: Mutex<Option<String>>,
    /// the same over https, when that PC serves it
    pub secure_url: Mutex<Option<String>>,
    pub available: bool,
    open: AtomicBool,
    log: Arc<Log>,
}

impl OverlayWindow {
    pub fn new(config: Arc<Config>, port: u16, log: Arc<Log>) -> Arc<OverlayWindow> {
        Self::new_with(config, port, log, cfg!(windows) && window::host().is_some())
    }

    /// `new`, saying whether the window can open (the tests' `ow.available = True`).
    pub fn new_with(config: Arc<Config>, port: u16, log: Arc<Log>, available: bool) -> Arc<OverlayWindow> {
        Arc::new(OverlayWindow {
            config,
            port,
            title: TITLE.into(),
            url: Mutex::new(None),
            secure_url: Mutex::new(None),
            available,
            open: AtomicBool::new(false),
            log,
        })
    }

    /// Is the window open? (`self.window is not None`; one closed by its
    /// user is noticed here.)
    pub fn is_open(&self) -> bool {
        if !self.open.load(Ordering::SeqCst) {
            return false;
        }
        let still = window::host().map(|h| h.is_open(WINDOW_ID)).unwrap_or(false);
        if !still && self.open.swap(false, Ordering::SeqCst) {
            self.log.info("HUD window closed");
        }
        still
    }

    fn screen_index(&self) -> i64 {
        let v = self.config.key("overlay_screen");
        if truthy(&v) {
            crate::py::to_int(&v).unwrap_or(0)
        } else {
            0
        }
    }

    pub fn info(&self) -> Value {
        let screens = monitors();
        let names: Vec<String> = screens.iter().enumerate().map(|(i, (_, _, w, h))| format!("Screen {} ({}×{})", i + 1, w, h)).collect();
        let max = (screens.len() as i64 - 1).max(0);
        json!({"available": self.available, "open": self.is_open(), "screens": names,
               "screen": self.screen_index().min(max)})
    }

    /// Open or close the window; url is a GFX PC's address to show its HUD
    /// instead of this PC's ("" for this PC's).
    pub fn set(self: &Arc<Self>, open_it: bool, screen: Option<&Value>, url: Option<&Value>) -> Result<(), crate::py::PyErr> {
        use crate::py::PyErr;
        if !self.available {
            return Err(PyErr::value("The on-screen HUD window needs the Windows desktop app"));
        }
        if let Some(u) = url.filter(|u| !u.is_null()) {
            let target = if truthy(u) {
                let text = match u {
                    Value::String(t) => t.clone(),
                    other => return Err(PyErr::new("AttributeError", format!("'{}' object has no attribute 'strip'", crate::py::type_name(other)))),
                };
                Some(gfx_base_url(&text).map_err(PyErr::value)?)
            } else {
                None
            };
            if target != *self.url.lock() {
                *self.secure_url.lock() = target.as_deref().and_then(secure_base);
                *self.url.lock() = target;
                if self.is_open() {
                    self.load();
                }
            }
        }
        if let Some(sc) = screen.filter(|s| !s.is_null()) {
            let n = crate::py::to_int(sc)?;
            self.config.update(&json!({"overlay_screen": n})).map_err(|e| crate::py::oserror(&e, &self.config.path))?;
            if self.is_open() {
                self.load(); // (moved to the screen now)
            }
        }
        if open_it && !self.is_open() {
            self.open();
        } else if !open_it && self.is_open() {
            self.close();
        }
        Ok(())
    }

    /// The page the window shows (`_target`).
    pub fn target(&self) -> String {
        // Another PC's HUD over https where it can: over plain http from
        // another address the page isn't "secure", and cam links (VDO.Ninja)
        // show blank in it. (This PC's own address counts as secure.)
        let url = self.url.lock().clone();
        if url.is_some() && self.secure_url.lock().is_none() {
            *self.secure_url.lock() = url.as_deref().and_then(secure_base);
        }
        let base = self.secure_url.lock().clone().or(url).unwrap_or_else(|| format!("http://127.0.0.1:{}", self.port));
        format!("{}/overlay?fit=1", base)
    }

    fn screen_rect(&self) -> Rect {
        let mut screens = monitors();
        if screens.is_empty() {
            screens = vec![(0, 0, 1920, 1080)];
        }
        let n = screens.len() as i64;
        let i = self.screen_index().min(n - 1);
        // (a Python list index: negative counts from the end)
        let i = if i < 0 { (n + i).max(0) } else { i };
        screens[i as usize]
    }

    fn spec(&self) -> WindowSpec {
        let rect = self.screen_rect();
        WindowSpec {
            id: WINDOW_ID.into(),
            title: self.title.clone(),
            url: self.target(),
            rect: Some(rect),
            size: (rect.2.max(1) as u32, rect.3.max(1) as u32),
            overlay: true,
            click_through: true,
            resizable: false,
            on_top: true,
            background: None,
        }
    }

    /// (Re)loads the page / moves the window (`window.load_url`, `rect = None`).
    fn load(&self) {
        if let Some(h) = window::host() {
            h.open(self.spec());
        }
    }

    pub fn open(self: &Arc<Self>) {
        let Some(h) = window::host() else { return };
        if self.open.swap(true, Ordering::SeqCst) && h.is_open(WINDOW_ID) {
            return;
        }
        let spec = self.spec();
        let rect = spec.rect.unwrap_or((0, 0, 1920, 1080));
        h.open(spec);
        let from = self.url.lock().clone().map(|u| format!(", showing the HUD from {}", u)).unwrap_or_default();
        self.log.info(format!("HUD window opened over screen {}{}", self.screen_index() + 1, from));
        self.log.info(format!("HUD window ready: {}x{} at {},{}", rect.2, rect.3, rect.0, rect.1));
    }

    pub fn close(&self) {
        if let Some(h) = window::host() {
            h.close(WINDOW_ID);
        }
        if self.open.swap(false, Ordering::SeqCst) {
            self.log.info("HUD window closed");
        }
    }
}
