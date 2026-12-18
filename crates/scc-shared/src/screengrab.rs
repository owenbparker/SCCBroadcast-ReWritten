//! Port of scc_shared/screengrab.py: grabbing a game's picture on Windows,
//! for a HUD that reads the game's own scoreboard off the screen (the
//! Overwatch HUD), with the scc-capture crate.
//!
//! [`grab`]`(title, screen)` -> (picture or None, a status line): the game's
//! window (its title contains `title`), read even while other windows cover
//! it; else, or with title "", a whole screen (0 = the main one).

pub use scc_capture::RgbImage;

/// A window title as matched: format/control characters and "®" dropped,
/// spaces tidied, case folded.
pub fn norm(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter(|c| {
            let u = *c as u32;
            let format = matches!(u, 0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E
                | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0xE0001 | 0xE0020..=0xE007F);
            !c.is_control() && !format && *c != '®'
        })
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().replace('ß', "ss")
}

/// The biggest visible window whose title contains `title`, or None.
pub fn find_window(title: &str) -> Option<isize> {
    #[cfg(windows)]
    {
        use windows::core::BOOL;
        use windows::Win32::Foundation::{HWND, LPARAM, RECT};
        use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClientRect, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible};
        if title.is_empty() {
            return None;
        }
        struct Ctx {
            want: String,
            found: Vec<(i64, isize)>,
        }
        unsafe extern "system" fn each(h: HWND, data: LPARAM) -> BOOL {
            let ctx = &mut *(data.0 as *mut Ctx);
            if !IsWindowVisible(h).as_bool() {
                return BOOL(1);
            }
            let n = GetWindowTextLengthW(h);
            if n == 0 {
                return BOOL(1);
            }
            let mut buf = vec![0u16; n as usize + 1];
            let got = GetWindowTextW(h, &mut buf);
            let text = String::from_utf16_lossy(&buf[..got.max(0) as usize]);
            if norm(&text).contains(&ctx.want) {
                let mut r = RECT::default();
                let _ = GetClientRect(h, &mut r);
                ctx.found.push((r.right as i64 * r.bottom as i64, h.0 as isize));
            }
            BOOL(1)
        }
        let mut ctx = Ctx { want: norm(title), found: vec![] };
        let _g = crate::dpi::RealPixels::new();
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&mut ctx as *mut _ as isize));
        }
        ctx.found.into_iter().filter(|f| f.0 > 0).max().map(|f| f.1)
    }
    #[cfg(not(windows))]
    {
        let _ = title;
        None
    }
}

/// Each screen's (x, y, width, height), the main screen first.
pub fn monitors() -> Vec<(i32, i32, i32, i32)> {
    crate::dpi::monitors().into_iter().map(|(l, t, r, b)| (l, t, r - l, b - t)).collect()
}

/// (picture or None, status).
pub fn grab(title: &str, screen: i64) -> (Option<RgbImage>, String) {
    #[cfg(not(windows))]
    {
        let _ = (title, screen);
        (None, "Reading the game needs Windows".into())
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{HWND, POINT, RECT};
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic};
        let _g = crate::dpi::RealPixels::new();
        let hwnd = if title.is_empty() { None } else { find_window(title) };
        if let Some(h) = hwnd {
            let hw = HWND(h as *mut core::ffi::c_void);
            if unsafe { IsIconic(hw).as_bool() } {
                return (None, "The game window is minimised".into());
            }
            let img = match scc_capture::print_window(h) {
                Ok(Some(img)) => Some(img),
                _ => {
                    // (the window as it shows on screen)
                    let mut r = RECT::default();
                    let mut pt = POINT { x: 0, y: 0 };
                    unsafe {
                        let _ = GetClientRect(hw, &mut r);
                        let _ = ClientToScreen(hw, &mut pt);
                    }
                    scc_capture::grab_box(pt.x, pt.y, pt.x + r.right, pt.y + r.bottom).ok()
                }
            };
            return match img {
                Some(img) => {
                    let s = format!("The {} window ({}x{})", title, img.width, img.height);
                    (Some(img), s)
                }
                None => (None, format!("The {} window couldn't be read", title)),
            };
        }
        let screens = monitors();
        if screens.is_empty() {
            return (None, "No screens found".into());
        }
        let i = (screen.max(0) as usize).min(screens.len() - 1);
        let (x, y, w, h) = screens[i];
        let img = scc_capture::grab_box(x, y, x + w, y + h).ok();
        let what = if title.is_empty() { format!("Screen {}", i + 1) } else { format!("No {} window: screen {}", title, i + 1) };
        (img, format!("{} ({}x{})", what, w, h))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles() {
        assert_eq!(super::norm("Overwatch®\u{200b}  2 "), "overwatch 2");
        #[cfg(not(windows))]
        assert_eq!(super::grab("Overwatch", 0).1, "Reading the game needs Windows");
    }
}
