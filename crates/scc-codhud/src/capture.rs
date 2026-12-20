//! Port of apps/codhud/codhud/capture.py: getting the game's picture
//! (Windows), scaled to 1920x1080 RGB.
//!
//! "window" reads the Call of Duty window's own content (PrintWindow, with
//! crates/scc-capture), so it keeps working while another window covers the
//! game. "screen" grabs a whole screen, for when the window can't be read.

use scc_valreader::pil::{Filter, Image, Mode};
use std::sync::Arc;

pub const REF_W: usize = 1920;
pub const REF_H: usize = 1080;

/// `make_dpi_aware()`: window sizes and screen grabs in real pixels. (Each
/// grab here runs inside `scc_shared::dpi::real_pixels`, as the Python's
/// `Capture.grab` does; the app sets the process's awareness itself.)
pub fn make_dpi_aware() {}

/// `normalise_title(text)`: Call of Duty pads its window title with
/// invisible characters ("C\u{200b}a\u{200b}l\u{200b}l..."): titles are
/// compared without them (and without "®"), spaces tidied, case folded.
pub fn normalise_title(text: &str) -> String {
    scc_shared::screengrab::norm(text)
}

/// Python's `str.title()`: each run of letters capitalised.
pub fn py_title(text: &str) -> String {
    let mut out = String::new();
    let mut prev_cased = false;
    for c in text.chars() {
        if c.is_alphabetic() {
            if prev_cased {
                out.extend(c.to_lowercase());
            } else {
                out.extend(c.to_uppercase());
            }
            prev_cased = true;
        } else {
            out.push(c);
            prev_cased = false;
        }
    }
    out
}

/// Pillow's `resize(size, Image.NEAREST)` (`ImagingScaleAffine`: each
/// output pixel takes the source pixel at `int(box + scale * (i + 0.5))`,
/// the position added up step by step in doubles, as Pillow does).
pub fn resize_nearest(img: &Image, w: usize, h: usize) -> Image {
    if img.size() == (w, h) {
        return img.clone();
    }
    let ch = img.channels();
    let ax = img.width as f64 / w as f64;
    let ay = img.height as f64 / h as f64;
    let coord = |v: f64| if v < 0.0 { -1i64 } else { v as i64 };
    let mut xin = vec![usize::MAX; w];
    let mut xo = ax * 0.5;
    for slot in xin.iter_mut() {
        let x = coord(xo);
        if x >= 0 && (x as usize) < img.width {
            *slot = x as usize;
        }
        xo += ax;
    }
    let mut out = vec![0u8; w * h * ch];
    let mut yo = ay * 0.5;
    for y in 0..h {
        let yi = coord(yo);
        if yi >= 0 && (yi as usize) < img.height {
            let src = &img.data[yi as usize * img.width * ch..(yi as usize + 1) * img.width * ch];
            let dst = &mut out[y * w * ch..(y + 1) * w * ch];
            for (x, &sx) in xin.iter().enumerate() {
                if sx != usize::MAX {
                    dst[x * ch..x * ch + ch].copy_from_slice(&src[sx * ch..sx * ch + ch]);
                }
            }
        }
        yo += ay;
    }
    Image::from_raw(img.mode, w, h, out)
}

fn rgb(img: &Image) -> std::borrow::Cow<'_, Image> {
    if img.mode == Mode::RGB {
        std::borrow::Cow::Borrowed(img)
    } else {
        std::borrow::Cow::Owned(img.convert(Mode::RGB))
    }
}

/// `to_reference(image)`: a picture as 1920x1080 RGB. Nearest neighbour:
/// colours stay exact for the pixel checks.
pub fn to_reference(img: &Image) -> Image {
    let img = rgb(img);
    if img.size() == (REF_W, REF_H) {
        return img.into_owned();
    }
    resize_nearest(&img, REF_W, REF_H)
}

/// `smooth_reference(image)`: like to_reference, but a bigger or smaller
/// picture is scaled by averaging its pixels: numbers keep their shape at
/// 1440p, 4K or 900p, for the end-of-game scoreboard reader.
pub fn smooth_reference(img: &Image) -> Image {
    let img = rgb(img);
    if img.size() == (REF_W, REF_H) {
        return img.into_owned();
    }
    let f = if img.width > REF_W { Filter::Box } else { Filter::Bilinear };
    img.resize(REF_W, REF_H, f)
}

/// A captured picture as an RGB image.
pub fn from_capture(img: scc_capture::RgbImage) -> Image {
    Image::from_raw(Mode::RGB, img.width, img.height, img.rgb)
}

/// The visible window whose title contains `title` (ignoring invisible
/// characters and case; not this app's own "CoD HUD" windows), the biggest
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
        if name.contains(&ctx.want) && !name.contains("cod hud") {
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
    /// The last picture as grabbed, before scaling to 1080p.
    pub raw: Option<Arc<Image>>,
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
                Ok(img) => {
                    let raw = Arc::new(from_capture(img));
                    let frame = to_reference(&raw);
                    self.raw = Some(raw);
                    (Some(frame), format!("Screen {} ({}x{})", i + 1, w, h))
                }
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
        let raw = Arc::new(from_capture(img));
        let out = to_reference(&raw);
        self.raw = Some(raw);
        (Some(out), format!("{} \u{2014} {}x{} ({})", py_title(&normalise_title(&self.title)), r.right, r.bottom, how))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        let title = "C\u{200b}a\u{200b}l\u{200b}l\u{200b} \u{200b}o\u{200b}f\u{200b} \u{200b}D\u{200b}u\u{200b}t\u{200b}y\u{200b}®\u{200b}\u{200b}\u{200b}";
        assert_eq!(normalise_title(title), "call of duty");
        assert!(normalise_title(title).contains(&normalise_title("Call of Duty")));
        assert_eq!(py_title("call of duty® hq"), "Call Of Duty® Hq");
    }

    #[test]
    fn nearest_upscale_and_down() {
        let img = Image::from_raw(Mode::RGB, 2, 1, vec![1, 1, 1, 2, 2, 2]);
        let up = resize_nearest(&img, 4, 2);
        assert_eq!(up.data, vec![1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2]);
    }
}
