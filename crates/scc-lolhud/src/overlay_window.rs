//! Port of apps/lolhud/lolhud/overlay_window.py: the HUD in its own window
//! over the game (desktop app, Windows).
//!
//! The window is borderless and covers one whole screen. Only the HUD is
//! drawn; everything else is see-through, and the mouse passes straight
//! through it to League underneath. It stays on top, so run League in
//! Borderless or Windowed mode.
//!
//! The window itself (cut-out background, click-through, no focus, always on
//! top, no Mica backdrop, square corners) is the app's window loop's
//! (`scc_core::window::host()`, `WindowSpec { overlay: true }`), which does
//! what the Python's `make_click_through`, `paint_background`, `no_backdrop`,
//! `place` and `_keep_on_top` did; this keeps the rest: which screen, whose
//! HUD. The build's `self_test` is the app's (not ported here).

use crate::config::Config;
use crate::net;
use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::pyjson::truthy;
use scc_core::window::{self, Rect, WindowSpec};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const TITLE: &str = "League HUD - on top of the game";
pub const WINDOW_ID: &str = "lolhud-overlay";

/// `monitors()`: each screen's (x, y, width, height), the main screen first.
pub fn monitors() -> Vec<Rect> {
    if !cfg!(windows) {
        return vec![];
    }
    window::host().map(|h| h.monitors()).unwrap_or_default()
}

/// `gfx_base_url(text)`: the GFX PC's address as http://host:port from
/// whatever was typed: "192.168.2.40", "192.168.2.40:8777" or
/// "http://192.168.2.40:8777/overlay".
pub fn gfx_base_url(text: &str) -> Result<String, String> {
    let mut text = text.trim().to_string();
    if text.is_empty() {
        return Err("Enter the GFX PC's address, e.g. http://192.168.2.40:8777/overlay".into());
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
        None | Some("") => 8777,
        Some(p) => match p.parse::<u32>() {
            Ok(n) if n <= 65535 && p.chars().all(|c| c.is_ascii_digit()) => {
                if n == 0 {
                    8777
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

fn hostname_of(base: &str) -> String {
    let rest = base.split_once("://").map(|x| x.1).unwrap_or(base);
    let netloc = rest.split(['/', '?', '#']).next().unwrap_or("");
    if let Some(r) = netloc.strip_prefix('[') {
        return r.split(']').next().unwrap_or("").to_ascii_lowercase();
    }
    netloc.rsplit_once(':').map(|x| x.0).unwrap_or(netloc).to_ascii_lowercase()
}

fn port_of(url: &str) -> Option<u16> {
    let rest = url.split_once("://").map(|x| x.1).unwrap_or(url);
    let netloc = rest.split(['/', '?', '#']).next().unwrap_or("");
    let after = if let Some(r) = netloc.strip_prefix('[') { r.split_once(']').map(|x| x.1).unwrap_or("") } else { netloc };
    let p = after.rsplit_once(':')?.1;
    p.parse::<u16>().ok().filter(|n| *n != 0)
}

/// `secure_base(base)`: the https address a GFX PC's HUD is also served on,
/// or None (an older version, or https unavailable there).
pub fn secure_base(base: &str) -> Option<String> {
    let state = net::get_json(&format!("{}/api/state", base), 3.0).ok()?;
    let cam_url = state.get("app")?.get("cam_url").filter(|c| truthy(c)).cloned();
    let port = cam_url.and_then(|c| port_of(&scc_core::pyjson::py_str(&c)))?;
    Some(format!("https://{}:{}", hostname_of(base), port))
}

/// `OverlayWindow`.
pub struct OverlayWindow {
    config: Arc<Config>,
    pub port: u16,
    pub title: String,
    /// another PC's HUD (observer client); None for this PC's
    pub url: Mutex<Option<String>>,
    /// the same over https, when that PC serves it
    pub secure_url: Mutex<Option<String>>,
    pub available: bool,
    open: AtomicBool,
    log: Arc<Log>,
}

impl OverlayWindow {
    pub fn new(config: Arc<Config>, port: u16, log: Arc<Log>) -> Arc<OverlayWindow> {
        Arc::new(OverlayWindow {
            config,
            port,
            title: TITLE.into(),
            url: Mutex::new(None),
            secure_url: Mutex::new(None),
            available: cfg!(windows),
            open: AtomicBool::new(false),
            log,
        })
    }

    /// `self.window is not None` (a window closed by its user is noticed here).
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
        crate::py::int(Some(&self.config.key("overlay_screen")))
    }

    pub fn info(&self) -> Value {
        let screens = monitors();
        let names: Vec<String> = screens.iter().enumerate().map(|(i, (_, _, w, h))| format!("Screen {} ({}×{})", i + 1, w, h)).collect();
        let max = (screens.len() as i64 - 1).max(0);
        json!({"available": self.available, "open": self.is_open(), "screens": names, "screen": self.screen_index().min(max)})
    }

    /// `set(open_it, screen, url)`: open or close the window; url is a GFX
    /// PC's address to show its HUD instead of this PC's ("" for this PC's).
    pub fn set(&self, open_it: bool, screen: Option<&Value>, url: Option<&str>) -> Result<(), String> {
        if !self.available {
            return Err("The on-screen HUD window needs the Windows desktop app".into());
        }
        if let Some(u) = url {
            let target = if u.is_empty() { None } else { Some(gfx_base_url(u)?) };
            if target != *self.url.lock() {
                *self.secure_url.lock() = target.as_deref().and_then(secure_base);
                *self.url.lock() = target;
                if self.is_open() {
                    self.load();
                }
            }
        }
        if let Some(sc) = screen.filter(|s| !s.is_null()) {
            let n = crate::py::int_strict(sc)?;
            self.config.update(&json!({"overlay_screen": n})).map_err(|e| e.to_string())?;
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

    /// Forget another PC's HUD (`overlay_window.url = None`).
    pub fn clear_url(&self) {
        *self.url.lock() = None;
    }

    fn target(&self) -> String {
        // Another PC's HUD comes over https where it can: over plain http
        // from another address the page isn't "secure", and cams from links
        // (VDO.Ninja) won't play in it. (This PC's own address counts as secure.)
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

    fn load(&self) {
        if let Some(h) = window::host() {
            h.open(self.spec());
        }
    }

    pub fn open(&self) {
        let Some(h) = window::host() else { return };
        if self.open.swap(true, Ordering::SeqCst) && h.is_open(WINDOW_ID) {
            return;
        }
        let spec = self.spec();
        let rect = spec.rect.unwrap_or((0, 0, 1920, 1080));
        h.open(spec);
        let url = self.url.lock().clone();
        self.log.info(format!(
            "HUD window opened over screen {}{}",
            self.screen_index() + 1,
            url.map(|u| format!(", showing the HUD from {}", u)).unwrap_or_default()
        ));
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

#[cfg(test)]
mod tests {
    use super::*;

    // (test_hud.py ObserverTests)
    #[test]
    fn gfx_address_forms() {
        for typed in ["192.168.2.40", "192.168.2.40:8777", "http://192.168.2.40:8777/overlay", " http://192.168.2.40:8777/overlay?timers=0 "] {
            assert_eq!(gfx_base_url(typed).unwrap(), "http://192.168.2.40:8777", "{}", typed);
        }
        assert_eq!(gfx_base_url("gfx-pc:9000").unwrap(), "http://gfx-pc:9000");
        for bad in ["", "ftp://x", "http://"] {
            assert!(gfx_base_url(bad).is_err(), "{}", bad);
        }
    }
}
