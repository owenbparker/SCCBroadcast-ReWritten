//! Port of apps/valhud/valhud/reader.py's "capturing the game window"
//! section: which window is read (`PICK`, `set_pick`), every window a game
//! could be in (`game_windows`), the window found kept and only checked on
//! each capture (`_find_window`, `_window_now`, `_look_for_window`), and the
//! capture itself (`capture_valorant`: Windows Graphics Capture first, else a
//! screen copy of just the game's area while it's on top, else PrintWindow
//! while it's covered), with the black-capture checks and their reasons.
//!
//! The pixel copies are crates/scc-capture's (GDI BitBlt, PrintWindow, WGC:
//! written for this reader). Everything is in real pixels (per-monitor DPI
//! aware while it runs, scc_shared::dpi).
//!
//! Not ported: `_dxgi_grab` (DXGI desktop duplication through Python's
//! dxcam, the last resort when even the screen copy comes out black):
//! scc-capture has no desktop duplication; Windows Graphics Capture (which
//! the Python app also tries first) takes the game's picture off the
//! graphics card instead. `_gdi_grab`'s ImageGrab fallback is the same GDI
//! copy here.

use crate::pil::{Filter, Image, Mode};
use crate::reader::{Captured, REF_H, WINDOW_TITLE};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::OnceLock;

/// Which window is read (`PICK`): {"title", "exe"} finds VALORANT by itself
/// when both are ""; a title (and its program) reads that window; screen n
/// (1, 2, ...) reads that whole screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pick {
    pub title: String,
    pub exe: String,
    pub screen: i64,
}

fn pick_cell() -> &'static Mutex<Pick> {
    static P: OnceLock<Mutex<Pick>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(Pick::default()))
}

pub const VALORANT_EXE: &str = "valorant-win64-shipping.exe";

/// The window picked now.
pub fn pick() -> Pick {
    pick_cell().lock().clone()
}

/// `set_pick(capture)`: from the Control page's "Game window" (config "capture").
pub fn set_pick(capture: &Value) {
    let s = |k: &str| match capture.get(k) {
        Some(v) if scc_core::pyjson::truthy(v) => scc_core::pyjson::py_str(v),
        _ => String::new(),
    };
    let screen = match capture.get("screen") {
        Some(v) if scc_core::pyjson::truthy(v) => scc_core::util::int(v, 0),
        _ => 0,
    };
    *pick_cell().lock() = Pick { title: s("title"), exe: s("exe"), screen };
}

/// A window a game could be in (`game_windows()`'s dicts), in real pixels.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameWindow {
    pub hwnd: isize,
    pub title: String,
    pub width: i64,
    pub height: i64,
    pub x: i64,
    pub y: i64,
    pub minimised: bool,
    pub exe: String,
    pub screen: usize,
    pub valorant: bool,
}

impl GameWindow {
    /// The Python dict (same keys, same order).
    pub fn to_json(&self) -> Value {
        json!({"hwnd": self.hwnd, "title": self.title, "width": self.width, "height": self.height, "x": self.x,
               "y": self.y, "minimised": self.minimised, "exe": self.exe, "screen": self.screen, "valorant": self.valorant})
    }
}

/// `game_windows()`: every window a game could be in: visible, titled, and
/// (unless it's VALORANT) not minimised and at least 200x200; VALORANT first,
/// then biggest first. Empty elsewhere than Windows.
pub fn game_windows() -> Vec<GameWindow> {
    let mut out = win::list_windows();
    out.retain(|w| !w.title.is_empty() && w.title != "Program Manager" && (w.valorant || (!w.minimised && w.width >= 200 && w.height >= 200)));
    // (sorted: stable, like Python's sort)
    out.sort_by_key(|w| (!w.valorant, -(w.width * w.height)));
    out
}

/// Is this window VALORANT? (its program, or its title)
pub fn is_valorant(exe: &str, title: &str) -> bool {
    exe.to_lowercase() == VALORANT_EXE || title == WINDOW_TITLE
}

/// Seconds between full looks through every window (each capture checks the
/// one found is still there).
pub const FIND_EVERY: f64 = 2.0;

#[derive(Default)]
struct Found {
    key: Option<(String, String)>,
    win: Option<GameWindow>,
    reason: String,
    at: f64,
}

fn found() -> &'static Mutex<Found> {
    static F: OnceLock<Mutex<Found>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(Found::default()))
}

/// Forget the window found (looked for again at the next capture).
pub fn forget_window() {
    *found().lock() = Found::default();
}

/// `_find_window()`: the window to read, or why there's none.
pub fn find_window() -> Result<GameWindow, String> {
    find_window_with(&game_windows, &window_now)
}

/// `_find_window` with the window list and the "where is it now" check
/// given (tests).
pub fn find_window_with(list: &dyn Fn() -> Vec<GameWindow>, now_of: &dyn Fn(&GameWindow) -> Option<GameWindow>) -> Result<GameWindow, String> {
    let p = pick();
    let key = (p.title.clone(), p.exe.clone());
    {
        let mut f = found().lock();
        let age = crate::now() - f.at;
        if f.key.as_ref() == Some(&key) {
            match f.win.clone() {
                Some(win) if age < FIND_EVERY => {
                    if let Some(now) = now_of(&win) {
                        if (now.x, now.y, now.width, now.height) != (win.x, win.y, win.width, win.height) {
                            f.win = Some(now.clone());
                        }
                        return Ok(now);
                    }
                }
                None if age < FIND_EVERY / 2.0 => return Err(f.reason.clone()),
                _ => {}
            }
        }
    }
    let got = look_for_window(&list(), &p);
    let mut f = found().lock();
    f.key = Some(key);
    f.at = crate::now();
    match &got {
        Ok(w) => {
            f.win = Some(w.clone());
            f.reason = String::new();
        }
        Err(r) => {
            f.win = None;
            f.reason = r.clone();
        }
    }
    got
}

/// `_window_now(win)`: the kept window with where it is now, or None (gone or hidden).
pub fn window_now(win: &GameWindow) -> Option<GameWindow> {
    let (x, y, width, height, minimised) = win::window_place(win.hwnd)?;
    let mut now = GameWindow { x, y, width, height, minimised, ..win.clone() };
    if (now.x, now.y, now.width, now.height) != (win.x, win.y, win.width, win.height) {
        now.screen = scc_shared::dpi::screen_of((now.x + now.width / 2) as i32, (now.y + now.height / 2) as i32, None);
    }
    Some(now)
}

/// `_look_for_window()` over a window list.
pub fn look_for_window(found: &[GameWindow], pick: &Pick) -> Result<GameWindow, String> {
    if !pick.title.is_empty() {
        let (title, exe) = (&pick.title, pick.exe.to_lowercase());
        let mut hits: Vec<&GameWindow> =
            found.iter().filter(|w| &w.title == title && (exe.is_empty() || w.exe.to_lowercase() == exe)).collect();
        if hits.is_empty() {
            let t = casefold(title);
            hits = found.iter().filter(|w| casefold(&w.title).contains(&t)).collect();
        }
        return match hits.first() {
            Some(w) => Ok((*w).clone()),
            None => Err(format!(
                "The game window you picked (\u{201c}{title}\u{201d}) isn't open: open it, or pick another window under Game window"
            )),
        };
    }
    let mut hits: Vec<&GameWindow> = found.iter().filter(|w| w.valorant).collect();
    if hits.is_empty() {
        return Err("VALORANT window not found (if it's open, pick it under Game window)".into());
    }
    // The biggest (a game can have small helper windows with the same name).
    hits.sort_by_key(|w| (w.minimised, -(w.width * w.height)));
    Ok(hits[0].clone())
}

fn casefold(s: &str) -> String {
    s.to_lowercase().replace('ß', "ss")
}

/// How the game's being captured (`CAPTURE`: for the status line and the log).
#[derive(Clone, Debug)]
pub struct CaptureState {
    pub gdi_black: bool,
    pub method: String,
    pub dxgi_error: Option<String>,
    pub dxgi_failed_at: f64,
    pub black_logged: bool,
    pub window: String,
}

fn state() -> &'static Mutex<CaptureState> {
    static S: OnceLock<Mutex<CaptureState>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(CaptureState {
            gdi_black: false,
            method: "screen".into(),
            dxgi_error: None,
            dxgi_failed_at: 0.0,
            black_logged: false,
            window: String::new(),
        })
    })
}

/// A copy of the capture state.
pub fn capture_state() -> CaptureState {
    state().lock().clone()
}

/// `CAPTURE["window"]`: which window (or screen) is being read, for the status line.
pub fn capture_window() -> String {
    state().lock().window.clone()
}

/// `_region_box(left, top, width, height, region)`: the screen box of region
/// (clipped to the window), and the region clipped.
pub fn region_box(left: i64, top: i64, width: i64, height: i64, region: (i64, i64, i64, i64)) -> ((i64, i64, i64, i64), (i64, i64, i64, i64)) {
    let (x0, y0, x1, y1) = region;
    let x0 = 0.max((width - 1).min(x0));
    let y0 = 0.max((height - 1).min(y0));
    let x1 = (x0 + 1).max(width.min(x1));
    let y1 = (y0 + 1).max(height.min(y1));
    ((left + x0, top + y0, left + x1, top + y1), (x0, y0, x1, y1))
}

/// `_is_black(image)`: shrunk to 64x36 (box), made grey, every pixel under 8.
/// (Pillow shrinks with reducing_gap=2.0 first: the averages can be a level
/// apart, which only matters for a picture right at the threshold.)
pub fn is_black(image: &Image) -> bool {
    if image.width == 0 || image.height == 0 {
        return true;
    }
    let small = image.resize(64, 36, Filter::Box).convert(Mode::L);
    small.data.iter().all(|&v| v < 8)
}

pub fn rows_of(top: Option<f64>, height: i64) -> i64 {
    match top {
        None => height,
        Some(t) => height.min(1.max(crate::np::round_i(t * height as f64 / REF_H))),
    }
}

fn from_rgb(img: scc_capture::RgbImage) -> Image {
    Image::from_raw(Mode::RGB, img.width, img.height, img.rgb)
}

/// `capture_valorant(top, region)`: the VALORANT window's client area (only
/// its top `top` rows, in 1080p terms, if given), or why not.
///
/// region: just this box of it (x0, y0, x1, y1 in the window's own pixels;
/// see the region frame): the capture says where it is (`origin`) and how big
/// the whole window is (`full_width`, `full_height`); while another window
/// covers VALORANT it's the whole window. A whole capture says
/// `full_height` too.
pub fn capture_valorant(top: Option<f64>, region: Option<(i64, i64, i64, i64)>) -> Result<Captured, String> {
    if let Some(source) = source_cell().lock().clone() {
        return source(top, region);
    }
    let _real = scc_shared::dpi::RealPixels::new();
    capture(top, region)
}

/// A stand-in for the game window: `capture_valorant(top, region)` asks it
/// instead of the screen (tests, replays and the parity harness, which feed
/// recorded frames to the reader's own loops).
pub type Source = std::sync::Arc<dyn Fn(Option<f64>, Option<(i64, i64, i64, i64)>) -> Result<Captured, String> + Send + Sync>;

fn source_cell() -> &'static Mutex<Option<Source>> {
    static S: OnceLock<Mutex<Option<Source>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// Sets (Some) or clears (None) the stand-in for the game window, for the
/// whole process.
pub fn set_source(source: Option<Source>) {
    *source_cell().lock() = source;
}

/// What `capture_valorant(top, region)` hands over for a window showing
/// `image` (no black check, as for a region): the top rows, or the region
/// (clipped to the window) with where it is and the window's size.
pub fn window_capture(image: &Image, top: Option<f64>, region: Option<(i64, i64, i64, i64)>) -> Captured {
    let (w, h) = (image.width as i64, image.height as i64);
    if let Some(region) = region {
        let (_, (x0, y0, x1, y1)) = region_box(0, 0, w, h, region);
        return Captured {
            image: image.crop(x0, y0, x1, y1),
            origin: (x0, y0),
            full_width: Some(image.width),
            full_height: Some(image.height),
        };
    }
    let rows = rows_of(top, h);
    let img = if rows != h { image.crop(0, 0, w, rows) } else { image.clone() };
    Captured { image: img, origin: (0, 0), full_width: None, full_height: Some(image.height) }
}

fn capture(top: Option<f64>, region: Option<(i64, i64, i64, i64)>) -> Result<Captured, String> {
    let p = pick();
    if p.screen != 0 {
        let screens = scc_shared::dpi::monitors();
        let n = p.screen;
        if !(1 <= n && n as usize <= screens.len()) {
            return Err(format!("Screen {n} isn't connected: pick another under Game window"));
        }
        let (left, top_, right, bottom) = screens[n as usize - 1];
        let (left, top_, right, bottom) = (left as i64, top_ as i64, right as i64, bottom as i64);
        let height = bottom - top_;
        state().lock().window = format!("Screen {n} ({}x{height}), whole screen", right - left);
        if let Some(region) = region {
            let (bx, region) = region_box(left, top_, right - left, height, region);
            let image = grab_box(bx, false)?;
            return Ok(Captured { image, origin: (region.0, region.1), full_width: Some((right - left) as usize), full_height: Some(height as usize) });
        }
        let rows = rows_of(top, height);
        let image = grab_box((left, top_, right, top_ + rows), true)?;
        if is_black(&image) {
            return Err(black_reason(None));
        }
        return Ok(Captured { image, origin: (0, 0), full_width: None, full_height: Some(height as usize) });
    }
    let win = match find_window() {
        Ok(w) => w,
        Err(reason) => {
            state().lock().window = String::new();
            return Err(reason);
        }
    };
    let hwnd = win.hwnd;
    state().lock().window = format!(
        "\u{201c}{}\u{201d}{} ({}x{})",
        win.title,
        if win.screen != 0 { format!(" on screen {}", win.screen) } else { String::new() },
        win.width,
        win.height
    );
    if win::is_iconic(hwnd) {
        return Err("VALORANT is minimised: set its Display Mode to Windowed Fullscreen so it keeps drawing while you're in another window".into());
    }
    let (width, height) = (win.width, win.height);
    if width < 200 || height < 200 {
        return Err("VALORANT window is too small".into());
    }
    let (x, y) = (win.x, win.y);
    if let Some(got) = wgc_grab(hwnd, width, height, top, region) {
        return Ok(got);
    }
    if let Some(region) = region {
        let (bx, region) = region_box(x, y, width, height, region);
        let (image, origin) = if win::uncovered(hwnd, bx.0, bx.1, bx.2 - bx.0, bx.3 - bx.1) {
            (grab_box(bx, false)?, (region.0, region.1))
        } else {
            // (covered: the game's own picture, all of it; the next areas
            // this look needs are cropped off it)
            match print_window(hwnd) {
                Some(img) => (img, (0, 0)),
                None => (grab_box(bx, false)?, (region.0, region.1)),
            }
        };
        return Ok(Captured { image, origin, full_width: Some(width as usize), full_height: Some(height as usize) });
    }
    let rows = rows_of(top, height);
    let uncovered = win::uncovered(hwnd, x, y, width, rows);
    let image = if uncovered { None } else { print_window(hwnd) };
    let image = match image {
        Some(img) if rows < height => img.crop(0, 0, width, rows),
        Some(img) => img,
        None => grab_box((x, y, x + width, y + rows), uncovered)?,
    };
    if uncovered && is_black(&image) {
        return Err(black_reason(Some(hwnd)));
    }
    Ok(Captured { image, origin: (0, 0), full_width: None, full_height: Some(height as usize) })
}

/// `_wgc_grab`: the window's own picture through Windows Graphics Capture
/// (only the area asked for, even while covered), or None (not available,
/// SCC_WGC=0, the window's size changed, or a black whole picture).
fn wgc_grab(hwnd: isize, width: i64, height: i64, top: Option<f64>, region: Option<(i64, i64, i64, i64)>) -> Option<Captured> {
    if matches!(std::env::var("SCC_WGC").as_deref(), Ok("0") | Ok("off")) || !scc_capture::wgc_supported() {
        return None;
    }
    let rect = match region {
        Some(r) => {
            let (_, (x0, y0, x1, y1)) = region_box(0, 0, width, height, r);
            scc_capture::Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
        }
        None => scc_capture::Rect { x: 0, y: 0, w: width, h: rows_of(top, height) },
    };
    let got = scc_capture::grab_window(hwnd, Some(&[rect]), 500).ok()?;
    if (got.client_width as i64, got.client_height as i64) != (width, height) {
        return None; // (the window's size changed under it)
    }
    let image = from_rgb(got.regions.into_iter().next()?);
    if region.is_none() && is_black(&image) {
        return None;
    }
    {
        let mut s = state().lock();
        if s.method != "window capture" {
            s.method = "window capture".into();
        }
    }
    Some(match region {
        Some(_) => Captured { image, origin: (rect.x, rect.y), full_width: Some(width as usize), full_height: Some(height as usize) },
        None => Captured { image, origin: (0, 0), full_width: None, full_height: Some(height as usize) },
    })
}

/// `_grab_box(box, uncovered)`: the screen area as on screen (GDI copy of
/// only that area). (The Python app's DXGI fallback for a black GDI copy is
/// not ported: see the module's docs.)
fn grab_box(bx: (i64, i64, i64, i64), _uncovered: bool) -> Result<Image, String> {
    match scc_capture::grab_box(bx.0 as i32, bx.1 as i32, bx.2 as i32, bx.3 as i32) {
        Ok(img) => Ok(from_rgb(img)),
        Err(e) => {
            crate::log().log_once("gdi-grab", format!("Screen copy of the game's area failed: {e}"), "info", 60.0);
            Err(format!("Screen read failed: {e}"))
        }
    }
}

/// `_print_window(hwnd, ...)`: the window's client area as Windows composes
/// it, even when covered, or None (failed, or black: no picture).
fn print_window(hwnd: isize) -> Option<Image> {
    scc_capture::print_window(hwnd).ok().flatten().map(from_rgb)
}

/// `_black_reason(hwnd)`: why every capture of VALORANT is black, as far as can be told.
pub fn black_reason(hwnd: Option<isize>) -> String {
    let affinity = hwnd.map(win::display_affinity).unwrap_or(0);
    let why = if affinity == 1 || affinity == 0x11 {
        format!("VALORANT is hiding its window from screen capture (display affinity {affinity:#x}): nothing on this PC can copy it")
    } else {
        let s = state().lock();
        format!(
            "VALORANT comes out black when the screen is copied{}. Try: Windows Settings > System > Display > Graphics > turn off 'Optimizations for windowed games', and turn HDR off, then restart VALORANT",
            match &s.dxgi_error {
                Some(e) => format!(" (graphics card capture: {e})"),
                None => " (also off the graphics card)".into(),
            }
        )
    };
    let mut s = state().lock();
    if !s.black_logged {
        s.black_logged = true;
        drop(s);
        crate::log().warn(why.clone());
    }
    why
}

/// `make_dpi_aware()`: the process per-monitor DPI aware (real pixels,
/// whatever the display scaling).
pub fn make_dpi_aware() {
    win::make_dpi_aware();
}

#[cfg(windows)]
mod win {
    use super::GameWindow;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetAncestor, GetClientRect, GetWindowDisplayAffinity, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, WindowFromPoint, GA_ROOT,
    };

    fn h(hwnd: isize) -> HWND {
        HWND(hwnd as *mut core::ffi::c_void)
    }

    /// `_exe_of(hwnd)`: the file name of the window's program ("" if unknown).
    pub fn exe_of(hwnd: HWND) -> String {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
            let mut buf = vec![0u16; 1024];
            let mut size = 1024u32;
            let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut size).is_ok();
            let _ = CloseHandle(handle);
            if !ok {
                return String::new();
            }
            let path = String::from_utf16_lossy(&buf[..size as usize]);
            path.rsplit(['\\', '/']).next().unwrap_or("").to_string()
        }
    }

    pub fn list_windows() -> Vec<GameWindow> {
        struct Ctx {
            own: u32,
            out: Vec<GameWindow>,
        }
        unsafe extern "system" fn each(hw: HWND, data: LPARAM) -> BOOL {
            let ctx = &mut *(data.0 as *mut Ctx);
            let n = GetWindowTextLengthW(hw);
            if n == 0 || !IsWindowVisible(hw).as_bool() {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hw, Some(&mut pid));
            if pid == ctx.own {
                return BOOL(1); // this app's own windows
            }
            let mut buf = vec![0u16; n as usize + 1];
            let got = GetWindowTextW(hw, &mut buf);
            let title = String::from_utf16_lossy(&buf[..got.max(0) as usize]).trim().to_string();
            let mut r = RECT::default();
            let _ = GetClientRect(hw, &mut r);
            let mut pt = POINT { x: 0, y: 0 };
            let _ = ClientToScreen(hw, &mut pt);
            ctx.out.push(GameWindow {
                hwnd: hw.0 as isize,
                title,
                width: r.right as i64,
                height: r.bottom as i64,
                x: pt.x as i64,
                y: pt.y as i64,
                minimised: IsIconic(hw).as_bool(),
                ..Default::default()
            });
            BOOL(1)
        }
        let _g = scc_shared::dpi::RealPixels::new();
        let mut ctx = Ctx { own: std::process::id(), out: vec![] };
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&mut ctx as *mut _ as isize));
        }
        let screens = scc_shared::dpi::monitors();
        for w in &mut ctx.out {
            w.exe = exe_of(h(w.hwnd));
            w.screen = scc_shared::dpi::screen_of((w.x + w.width / 2) as i32, (w.y + w.height / 2) as i32, Some(&screens));
            w.valorant = super::is_valorant(&w.exe, &w.title);
        }
        ctx.out
    }

    pub fn window_place(hwnd: isize) -> Option<(i64, i64, i64, i64, bool)> {
        unsafe {
            let hw = h(hwnd);
            if !IsWindow(Some(hw)).as_bool() || !IsWindowVisible(hw).as_bool() {
                return None;
            }
            let mut r = RECT::default();
            let mut pt = POINT { x: 0, y: 0 };
            if GetClientRect(hw, &mut r).is_err() || !ClientToScreen(hw, &mut pt).as_bool() {
                return None;
            }
            Some((pt.x as i64, pt.y as i64, r.right as i64, r.bottom as i64, IsIconic(hw).as_bool()))
        }
    }

    pub fn is_iconic(hwnd: isize) -> bool {
        unsafe { IsIconic(h(hwnd)).as_bool() }
    }

    /// `_uncovered`: is VALORANT what's on screen across this area? (a grid of points)
    pub fn uncovered(hwnd: isize, x: i64, y: i64, width: i64, height: i64) -> bool {
        unsafe {
            let hw = h(hwnd);
            let root = GetAncestor(hw, GA_ROOT);
            let target = if root.0.is_null() { hw } else { root };
            for fx in [0.02, 0.25, 0.5, 0.75, 0.98] {
                for fy in [0.02, 0.5, 0.98] {
                    let pt = POINT { x: (x + (width as f64 * fx) as i64) as i32, y: (y + (height as f64 * fy) as i64) as i32 };
                    let at = WindowFromPoint(pt);
                    if at.0.is_null() {
                        return false;
                    }
                    let r = GetAncestor(at, GA_ROOT);
                    let r = if r.0.is_null() { at } else { r };
                    if r != target {
                        return false;
                    }
                }
            }
            true
        }
    }

    pub fn display_affinity(hwnd: isize) -> u32 {
        let mut a = 0u32;
        unsafe {
            let _ = GetWindowDisplayAffinity(h(hwnd), &mut a);
        }
        a
    }

    pub fn make_dpi_aware() {
        use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        unsafe {
            if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_err() {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetProcessDPIAware();
            }
        }
    }
}

#[cfg(not(windows))]
mod win {
    use super::GameWindow;
    pub fn list_windows() -> Vec<GameWindow> {
        vec![]
    }
    pub fn window_place(_hwnd: isize) -> Option<(i64, i64, i64, i64, bool)> {
        None
    }
    pub fn is_iconic(_hwnd: isize) -> bool {
        false
    }
    pub fn uncovered(_hwnd: isize, _x: i64, _y: i64, _w: i64, _h: i64) -> bool {
        false
    }
    pub fn display_affinity(_hwnd: isize) -> u32 {
        0
    }
    pub fn make_dpi_aware() {}
}
