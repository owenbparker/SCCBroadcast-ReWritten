//! Port of apps/r6hud/r6hud/capture.py: getting the game's picture
//! (Windows), scaled to 1920x1080 RGB.
//!
//! "window" reads the Rainbow Six Siege window's own content (PrintWindow,
//! with crates/scc-capture), so it keeps working while another window covers
//! the game. "screen" grabs a whole screen, for when the window can't be
//! read. The helpers the CoD HUD's capture.py has the same (`normalise_title`,
//! `to_reference`, Pillow's nearest resize) are `scc_codhud::capture`'s.

use scc_valreader::pil::Image;

pub use scc_codhud::capture::{from_capture, make_dpi_aware, normalise_title, py_title, resize_nearest, to_reference, REF_H, REF_W};

/// The visible window whose title contains `title` (ignoring invisible
/// characters and case; not this app's own "R6 HUD" windows), the biggest
/// if several: (handle, its title).
#[cfg(windows)]
pub fn find_window(title: &str) -> Option<(isize, String)> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClientRect, GetWindowTextLengthW, GetWindowTextW, IsIconic, IsWindowVisible};
    if title.is_empty() {
        return None;
    }
    struct Ctx {
        want: String,
        found: Vec<(i64, isize, String)>,
    }
    unsafe extern "system" fn each(h: HWND, data: LPARAM) -> BOOL {
        let ctx = &mut *(data.0 as *mut Ctx);
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return BOOL(1);
        }
        let n = GetWindowTextLengthW(h);
        if n == 0 {
            return BOOL(1);
        }
        let mut buf = vec![0u16; n as usize + 1];
        let got = GetWindowTextW(h, &mut buf);
        let text = String::from_utf16_lossy(&buf[..got.max(0) as usize]);
        let name = normalise_title(&text);
        if name.contains(&ctx.want) && !name.contains("r6 hud") {
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            ctx.found.push((r.right as i64 * r.bottom as i64, h.0 as isize, text));
        }
        BOOL(1)
    }
    let mut ctx = Ctx { want: normalise_title(title), found: vec![] };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut ctx as *mut _ as isize));
    }
    // (sorted biggest first, stable: the first of equal sizes)
    let mut best: Option<(i64, isize, String)> = None;
    for f in ctx.found {
        if best.as_ref().map(|b| f.0 > b.0).unwrap_or(true) {
            best = Some(f);
        }
    }
    best.map(|b| (b.1, b.2))
}

#[cfg(not(windows))]
pub fn find_window(_title: &str) -> Option<(isize, String)> {
    None
}

/// `Capture`: grab() -> (1920x1080 RGB picture or None, a status line).
#[derive(Default)]
pub struct Capture {
    hwnd: Option<isize>,
    title: String,
    look_after: f64,
}

impl Capture {
    pub fn new() -> Capture {
        Capture::default()
    }

    /// In real pixels on every screen, whatever its display scaling.
    pub fn grab(&mut self, cap: &serde_json::Value, now: f64) -> (Option<Image>, String) {
        scc_shared::dpi::real_pixels(|| self.grab_inner(cap, now))
    }

    #[cfg(not(windows))]
    fn grab_inner(&mut self, _cap: &serde_json::Value, _now: f64) -> (Option<Image>, String) {
        let _ = (&self.hwnd, &self.title, self.look_after);
        (None, "Reading the game needs Windows".into())
    }

    #[cfg(windows)]
    fn grab_inner(&mut self, cap: &serde_json::Value, now: f64) -> (Option<Image>, String) {
        use scc_core::util::{get, int, s};
        use windows::Win32::Foundation::{HWND, POINT, RECT};
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindow};
        let title = s(get(cap, "window_title"));
        if get(cap, "mode") == "screen" {
            let screens = scc_shared::screengrab::monitors();
            let i = int(get(cap, "screen"), 0);
            if screens.is_empty() {
                return (None, "No screens found".into());
            }
            let (x, y, w, h) = screens[i.clamp(0, screens.len() as i64 - 1) as usize];
            return match scc_capture::grab_box(x, y, x + w, y + h) {
                Ok(img) => (Some(to_reference(&from_capture(img))), format!("Screen {} ({}x{})", i + 1, w, h)),
                Err(e) => (None, format!("Screen {} couldn't be read ({})", i + 1, e)),
            };
        }
        let hw = |h: isize| HWND(h as *mut core::ffi::c_void);
        if let Some(h) = self.hwnd {
            if !unsafe { IsWindow(Some(hw(h))).as_bool() } {
                self.hwnd = None;
            }
        }
        if self.hwnd.is_none() {
            let looking = format!("Looking for the \u{201c}{}\u{201d} window", title);
            if now < self.look_after {
                return (None, looking);
            }
            self.look_after = now + 1.0;
            match find_window(&title) {
                Some((h, t)) => {
                    self.hwnd = Some(h);
                    self.title = t;
                }
                None => return (None, looking),
            }
        }
        let h = self.hwnd.unwrap();
        if unsafe { IsIconic(hw(h)).as_bool() } {
            return (None, "The game window is minimised".into());
        }
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(hw(h), &mut r);
        }
        let mut how = "window";
        let mut frame = match scc_capture::print_window(h) {
            Ok(Some(img)) if img.rgb.iter().any(|&b| b != 0) => Some(img),
            _ => None,
        };
        if frame.is_none() {
            // PrintWindow fails for a moment around alt-tab; the on-screen
            // picture is right as long as the game isn't covered.
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                let _ = ClientToScreen(hw(h), &mut pt);
            }
            frame = scc_capture::grab_box(pt.x, pt.y, pt.x + r.right, pt.y + r.bottom).ok();
            how = "on screen";
        }
        let Some(img) = frame else {
            return (None, "The game window couldn't be read".into());
        };
        let out = to_reference(&from_capture(img));
        (Some(out), format!("{} \u{2014} {}x{} ({})", py_title(&normalise_title(&self.title)), r.right, r.bottom, how))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        assert!(normalise_title("Tom Clancy's Rainbow Six\u{ae} Siege").contains(&normalise_title("Rainbow Six")));
        assert_eq!(py_title("rainbow six siege x"), "Rainbow Six Siege X");
    }
}
