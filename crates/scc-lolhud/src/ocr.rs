//! Port of apps/lolhud/lolhud/ocr.py: reads team gold off the spectator top
//! bar on screen.
//!
//! League's game data doesn't include other players' gold, but the
//! spectator HUD shows each team's total ("8.0k") at the top of the screen.
//! This captures that part of the League window a couple of times a second
//! and reads the numbers with Windows' built-in text recognition
//! (Windows.Media.Ocr, the scc-ocr crate), so there's nothing extra to
//! install.
//!
//! Windows only; elsewhere (or if anything goes wrong) the HUD falls back
//! to its gold estimate.

use crate::config::Config;
use crate::pil::{Filter, Img};
use crate::py::{fnum, repr_str, round0};
use base64::Engine as _;
use parking_lot::Mutex;
use regex::Regex;
use scc_core::log::Log;
use scc_core::pyjson::truthy;
use scc_core::util::now;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// Where the two gold numbers are on a 1920x1080 spectator screen: x, y, w,
/// h. They scale with the window's height and stay centred, like the top bar.
pub const REF_HEIGHT: f64 = 1080.0;

pub fn default_boxes() -> Value {
    json!({"blue": [804, 16, 54, 24], "red": [1106, 16, 54, 24]})
}

/// The objective and tower counters next to their icons (room for two digits).
pub fn counter_boxes() -> Value {
    json!({
        "blue": {"dragons": [517, 16, 26, 24], "heralds": [592, 16, 26, 24], "grubs": [662, 16, 26, 24],
                 "towers": [742, 16, 26, 24]},
        "red": {"towers": [1185, 16, 26, 24], "grubs": [1250, 16, 26, 24], "heralds": [1328, 16, 26, 24],
                "dragons": [1407, 16, 26, 24]},
    })
}

pub const COUNTERS: [&str; 4] = ["dragons", "heralds", "grubs", "towers"];
pub const TEAMS: [&str; 2] = ["blue", "red"];
pub const WINDOW_TITLE: &str = "League of Legends (TM) Client";
pub const WINDOW_CLASS: &str = "RiotWindowClass";

/// Letters OCR sometimes returns for these digits (`_FIXES`).
fn fix(c: char) -> char {
    match c {
        'O' | 'o' | 'D' | 'Q' => '0',
        'l' | 'I' | '|' | 'i' => '1',
        'S' | 's' => '5',
        'B' => '8',
        'Z' | 'z' => '2',
        'g' | 'q' => '9',
        c => c,
    }
}

fn number_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(\d{1,3})(?:[.,](\d))?\s*([kK])?").unwrap())
}

fn digit_value(s: &str) -> i64 {
    s.chars().fold(0i64, |acc, c| acc * 10 + c.to_digit(10).map(i64::from).unwrap_or_else(|| unicode_digit(c)))
}

const DIGIT_ZEROS: [u32; 17] =
    [0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66, 0xE50, 0xED0, 0xF20, 0x1040, 0xFF10];

/// Python's `\d` (a decimal digit, ASCII or not).
fn is_decimal(c: char) -> bool {
    c.is_ascii_digit() || DIGIT_ZEROS.iter().any(|z| (*z..*z + 10).contains(&(c as u32)))
}

/// The value of a non-ASCII decimal digit (Python's int() takes them).
fn unicode_digit(c: char) -> i64 {
    let code = c as u32;
    DIGIT_ZEROS.iter().find(|z| (**z..**z + 10).contains(&code)).map(|z| (code - z) as i64).unwrap_or(0)
}

/// `parse_gold(text)`: "8.0k" -> 8000, "12.4k" -> 12400. None if it doesn't look like gold.
pub fn parse_gold(text: &str) -> Option<i64> {
    if text.is_empty() {
        return None;
    }
    let cleaned: String = text.trim().replace(' ', "");
    // Keep a trailing k/K, translate look-alike letters everywhere else.
    let last = cleaned.chars().last();
    let k = match last {
        Some(c @ ('k' | 'K')) => c.to_string(),
        _ => String::new(),
    };
    let body: String = if !k.is_empty() { cleaned.chars().take(cleaned.chars().count() - 1).collect() } else { cleaned.clone() };
    let body: String = body.chars().map(fix).collect();
    let s = format!("{}{}", body, k);
    let m = number_re().captures(&s)?;
    let whole = m.get(1)?.as_str();
    let tenth = m.get(2).map(|x| x.as_str());
    let has_k = m.get(3).is_some();
    if tenth.is_none() && !has_k {
        return None; // a bare number isn't the "8.0k" format; probably junk
    }
    Some(digit_value(whole) * 1000 + tenth.map(digit_value).unwrap_or(0) * 100)
}

/// `scaled_box(box, width, height)`: map a 1920x1080 box onto a window of
/// this size (centred, scaled by height).
pub fn scaled_box(b: [f64; 4], width: f64, height: f64) -> (i64, i64, i64, i64) {
    let [x, y, w, h] = b;
    let s = height / REF_HEIGHT;
    let left = width / 2.0 + (x - 960.0) * s;
    (round0(left), round0(y * s), round0(left + w * s), round0((y + h) * s))
}

/// A box from the settings ([x, y, w, h]).
pub fn box_of(v: &Value) -> [f64; 4] {
    let mut out = [0.0; 4];
    if let Some(a) = v.as_array() {
        for (i, x) in a.iter().take(4).enumerate() {
            out[i] = crate::py::float(Some(x));
        }
    }
    out
}

/// Ways to prepare a number for text recognition, tried in order until one
/// reads as gold: (scale, sharp edges?, border).
pub const VARIANTS: [(usize, bool, usize); 4] = [(4, false, 24), (4, true, 24), (3, false, 48), (6, true, 32)];

/// `prepare(crop, variant)`: bright coloured text on dark teal -> large black text on white.
pub fn prepare(crop: &Img, variant: usize) -> Img {
    let (scale, sharp, border) = VARIANTS[variant];
    let rgb = to_rgb(crop);
    let (r, g, b) = (rgb.band(0), rgb.band(1), rgb.band(2));
    // Brightest channel: the blue or red digits stand out, the teal bar doesn't.
    let gray = r.lighter(&g).lighter(&b);
    let gray = gray.autocontrast(2);
    let big = gray.resize(gray.w * scale, gray.h * scale, Filter::Lanczos);
    let big = if sharp { big.point(|v| if v > 110 { 0 } else { 255 }) } else { big.invert() };
    big.expand(border, 255)
}

fn to_rgb(img: &Img) -> Img {
    if img.bands == 3 {
        return img.clone();
    }
    let mut px = Vec::with_capacity(img.w * img.h * 3);
    for v in &img.px {
        px.extend_from_slice(&[*v, *v, *v]);
    }
    Img::rgb(img.w, img.h, px)
}

/// What reads text off a picture (`WindowsOcr`; tests give their own).
pub trait Ocr: Send + Sync {
    /// `read(image)`: all the text.
    fn read(&self, image: &Img) -> Result<String, String>;
    /// `read_lines(image)`: [(text, (x, y, w, h)), ...] for every line found.
    fn read_lines(&self, image: &Img) -> Result<Vec<(String, (f64, f64, f64, f64))>, String>;
}

/// `WindowsOcr`: Windows.Media.Ocr (scc-ocr).
pub struct WindowsOcr;

impl WindowsOcr {
    pub fn new() -> Result<WindowsOcr, String> {
        if cfg!(windows) && !scc_ocr::available() {
            return Err("Windows text recognition isn't installed for any of your languages".into());
        }
        if !cfg!(windows) {
            return Err("Windows only".into());
        }
        Ok(WindowsOcr)
    }
}

impl Ocr for WindowsOcr {
    fn read(&self, image: &Img) -> Result<String, String> {
        let lines = scc_ocr::lines(&image.px, image.w, image.h, image.bands, image.w * image.bands).map_err(|e| e.to_string())?;
        Ok(lines.into_iter().map(|(t, _)| t).collect::<Vec<_>>().join(" "))
    }
    fn read_lines(&self, image: &Img) -> Result<Vec<(String, (f64, f64, f64, f64))>, String> {
        let lines = scc_ocr::lines(&image.px, image.w, image.h, image.bands, image.w * image.bands).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for (text, words) in lines {
            if words.is_empty() {
                continue;
            }
            let x0 = words.iter().map(|w| w.1).fold(f64::INFINITY, f64::min);
            let y0 = words.iter().map(|w| w.2).fold(f64::INFINITY, f64::min);
            let x1 = words.iter().map(|w| w.1 + w.3).fold(f64::NEG_INFINITY, f64::max);
            let y1 = words.iter().map(|w| w.2 + w.4).fold(f64::NEG_INFINITY, f64::max);
            out.push((text, (x0, y0, x1 - x0, y1 - y0)));
        }
        Ok(out)
    }
}

// --- capturing the League window -------------------------------------------

/// `capture_league(full, top)`: the League window's client area as an image
/// (just the top bar unless full) and the window's height, or the reason.
/// In real pixels on every screen, whatever its display scaling.
#[cfg(windows)]
pub fn capture_league(full: bool, top: Option<f64>) -> Result<(Img, f64), String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetClientRect, IsIconic};
    let _dpi = scc_shared::dpi::RealPixels::new();
    let title = HSTRING::from(WINDOW_TITLE);
    let class = HSTRING::from(WINDOW_CLASS);
    let hwnd = unsafe {
        FindWindowW(PCWSTR::null(), &title)
            .ok()
            .filter(|h| !h.0.is_null())
            .or_else(|| FindWindowW(&class, PCWSTR::null()).ok().filter(|h| !h.0.is_null()))
    };
    let Some(hwnd) = hwnd else { return Err("League window not found".into()) };
    if unsafe { IsIconic(hwnd).as_bool() } {
        return Err("League window is minimised".into());
    }
    let mut rect = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    let (width, height) = (rect.right as i64, rect.bottom as i64);
    if width < 100 || height < 100 {
        return Err("League window is too small".into());
    }
    // Only the top bar is needed for the gold.
    let mut strip = if full { height } else { 1.max((height as f64 * 0.05) as i64 + 2) };
    if let (Some(t), false) = (top.filter(|t| *t != 0.0), full) {
        // more of the screen, in 1080p rows (e.g. down to the dragon banner)
        strip = height.min(strip.max(round0(t * height as f64 / REF_HEIGHT)));
    }
    // 1) Ask the window to draw itself (works even if other windows cover it).
    let mut image = None;
    if let Ok(Some(whole)) = scc_capture::print_window(hwnd.0 as isize) {
        let img = Img::rgb(whole.width, whole.height, whole.rgb);
        let cut = img.crop(0, 0, width, strip);
        if cut.to_l().extrema().1 >= 16 {
            image = Some(cut);
        }
    }
    // 2) Otherwise copy it from the screen (it must be visible).
    let image = match image {
        Some(i) => i,
        None => {
            let mut p = POINT { x: 0, y: 0 };
            let _ = unsafe { ClientToScreen(hwnd, &mut p) };
            let g = scc_capture::grab_box(p.x, p.y, p.x + width as i32, p.y + strip as i32).map_err(|e| e.to_string())?;
            Img::rgb(g.width, g.height, g.rgb)
        }
    };
    Ok((image, height as f64))
}

#[cfg(not(windows))]
pub fn capture_league(_full: bool, _top: Option<f64>) -> Result<(Img, f64), String> {
    Err("League window not found".into())
}

type CaptureFn = Box<dyn Fn(bool, Option<f64>) -> Result<(Img, f64), String> + Send + Sync>;
static CAPTURE: Mutex<Option<CaptureFn>> = Mutex::new(None);

/// Tests: a stand-in for the screen capture.
pub fn set_capture(f: Option<CaptureFn>) {
    *CAPTURE.lock() = f;
}

/// The capture the readers use (`capture_league`, or a test's stand-in).
pub fn capture(full: bool, top: Option<f64>) -> Result<(Img, f64), String> {
    if let Some(f) = &*CAPTURE.lock() {
        return f(full, top);
    }
    capture_league(full, top)
}

/// One team's gold read: the text, the value, the picture read and which variant.
pub struct GoldRead {
    pub text: String,
    pub value: Option<i64>,
    pub image: Img,
    pub variant: usize,
}

/// `read_image(image, ocr, height, boxes)`: read both teams' gold from a
/// capture of the top of the League window.
pub fn read_image(image: &Img, ocr: &dyn Ocr, height: Option<f64>, boxes: Option<&Value>) -> Result<Vec<(String, GoldRead)>, String> {
    let height = height.unwrap_or(image.h as f64);
    let default = default_boxes();
    let boxes = boxes.filter(|b| truthy(b)).unwrap_or(&default);
    let mut out = Vec::new();
    for (team, b) in boxes.as_object().into_iter().flatten() {
        let placed = scaled_box(box_of(b), image.w as f64, height);
        let (x0, y0, x1, y1) = locate(image, placed, team, height);
        let crop = image.crop(x0, y0, x1, y1);
        let (mut text, mut value, mut ready, mut variant) = (String::new(), None, Img::default(), 0);
        for v in 0..VARIANTS.len() {
            variant = v;
            ready = prepare(&crop, v);
            text = ocr.read(&ready)?;
            value = parse_gold(&text);
            if value.is_some() {
                break;
            }
        }
        out.push((team.clone(), GoldRead { text, value, image: ready, variant }));
    }
    Ok(out)
}

/// `parse_count(text)`: "3" -> 3, "O" -> 0, "l1" -> 11. None if it isn't a small number.
pub fn parse_count(text: &str) -> Option<i64> {
    let digits: String = text.chars().map(fix).filter(|c| is_decimal(*c)).collect();
    let n = digits.chars().count();
    if (1..=2).contains(&n) {
        Some(digit_value(&digits))
    } else {
        None
    }
}

/// ".0k" cut from a real gold number on a 1079px-high spectator screen.
/// Windows OCR won't read a lone digit, but it reads gold values reliably,
/// so each counter digit is read with this stuck on the end: "3" -> "3.0k".
const SUFFIX_HEIGHT: f64 = 1079.0;
const SUFFIX_PNG: &str = concat!(
    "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"
);

/// `_suffix(height)` (made once for each height: the same picture each time).
fn suffix(height: f64) -> Img {
    static CACHE: Mutex<Option<HashMap<u64, Img>>> = Mutex::new(None);
    let key = height.to_bits();
    let mut c = CACHE.lock();
    let map = c.get_or_insert_with(HashMap::new);
    if let Some(i) = map.get(&key) {
        return i.clone();
    }
    let data = base64::engine::general_purpose::STANDARD.decode(SUFFIX_PNG).unwrap_or_default();
    let img = Img::open_rgb(&data).unwrap_or_else(|_| Img::new(27, 24, 3, 0));
    let s = height / SUFFIX_HEIGHT;
    let out = img.resize(1.max(round0(img.w as f64 * s)) as usize, 1.max(round0(img.h as f64 * s)) as usize, Filter::Lanczos);
    map.insert(key, out.clone());
    out
}

/// `_team_mask(img, team, strength)`: white where a pixel is clearly the
/// team's text colour (blue or red).
pub fn team_mask(img: &Img, team: &str, strength: u8) -> Img {
    let rgb = to_rgb(img);
    let (r, g, b) = (rgb.band(0), rgb.band(1), rgb.band(2));
    let diff = if team == "blue" { b.subtract(&r.lighter(&g)) } else { r.subtract(&g.lighter(&b)) };
    diff.point(|v| if v > strength { 255 } else { 0 })
}

fn strength(team: &str) -> u8 {
    if team == "blue" {
        30
    } else {
        80
    }
}

/// `_text_only(img, team)`: keep the team-coloured text, blank everything else.
pub fn text_only(img: &Img, team: &str) -> Img {
    let rgb = to_rgb(img);
    // Red digits are ~160 redder than green/blue, beige bounty text only ~40.
    let mask = team_mask(&rgb, team, strength(team)).max_filter3(); // keep the soft edges of each digit
    rgb.composite(&Img::new(rgb.w, rgb.h, 3, 0), &mask)
}

/// `locate(image, box, team, height)`: where the text in this box actually
/// is this frame (objective bounties move a side's counters up).
pub fn locate(image: &Img, b: (i64, i64, i64, i64), team: &str, height: f64) -> (i64, i64, i64, i64) {
    let s = height / REF_HEIGHT;
    let (x0, y0, x1, y1) = b;
    let top = 0.max(y0 - round0(14.0 * s));
    let bottom = (image.h as i64).min(y1 + round0(6.0 * s));
    let mask = team_mask(&image.crop(x0, top, x1, bottom), team, strength(team));
    let need = 4.max(round0(5.0 * s));
    let mut run = 0;
    let mut start = None;
    for y in 0..mask.h {
        let hit = mask.px[y * mask.w..(y + 1) * mask.w].iter().any(|v| *v != 0);
        run = if hit { run + 1 } else { 0 };
        if run >= need {
            start = Some(y as i64 - run + 1);
            break;
        }
    }
    let Some(start) = start else { return b };
    let text_top = top + start;
    let dy = text_top - (y0 + round0(6.0 * s)); // normally the digits start 6px into the box
    (x0, y0 + dy, x1, y1 + dy)
}

/// `counter_image(crop, height, team)`: the counter's digit(s) followed by
/// ".0k", or None if there's no digit.
pub fn counter_image(crop: &Img, height: f64, team: &str) -> Option<Img> {
    let text = text_only(crop, team);
    let (_, _, bx1, _) = text.to_l().point(|v| if v > 60 { 255 } else { 0 }).getbbox()?;
    let digits = text.crop(0, 0, bx1 as i64, text.h as i64);
    let suf = text_only(&suffix(height), "blue"); // cut from blue's gold
    let gap = 1.max(round0(height / 1080.0)) as usize;
    let mut out = Img::new(digits.w + gap + suf.w, digits.h.max(suf.h), 3, 0);
    out.paste(&digits, 0, 0);
    out.paste(&suf, (digits.w + gap) as i64, 0);
    Some(out)
}

/// One team's counters read.
pub struct CounterRead {
    pub values: Vec<(String, Option<i64>)>,
    pub text: String,
    pub image: Img,
}

/// `read_counters(image, ocr, height, boxes)`: read each team's dragon /
/// herald / grub counters.
pub fn read_counters(image: &Img, ocr: &dyn Ocr, height: Option<f64>, boxes: Option<&Value>) -> Result<Vec<(String, CounterRead)>, String> {
    let height = height.unwrap_or(image.h as f64);
    let default = counter_boxes();
    let boxes = boxes.filter(|b| truthy(b)).unwrap_or(&default);
    let mut out = Vec::new();
    for (team, slots) in boxes.as_object().into_iter().flatten() {
        let (mut values, mut texts, mut shown) = (Vec::new(), Vec::new(), Vec::new());
        for (name, b) in slots.as_object().into_iter().flatten() {
            let (x0, y0, x1, y1) = locate(image, scaled_box(box_of(b), image.w as f64, height), team, height);
            let combined = counter_image(&image.crop(x0, y0, x1, y1), height, team);
            let (mut value, mut text) = (None, String::new());
            if let Some(combined) = combined {
                let mut ready = Img::default();
                for v in 0..VARIANTS.len() {
                    ready = prepare(&combined, v);
                    text = ocr.read(&ready)?;
                    if let Some(gold) = parse_gold(&text) {
                        if gold % 1000 == 0 {
                            value = Some(gold / 1000);
                            break;
                        }
                    }
                }
                shown.push(ready);
            }
            values.push((name.clone(), value));
            texts.push(format!("{}={}", name, repr_str(&text)));
        }
        out.push((team.clone(), CounterRead { values, text: texts.join(" "), image: stack(&shown) }));
    }
    Ok(out)
}

/// `_stack(images)`.
fn stack(images: &[Img]) -> Img {
    if images.is_empty() {
        return Img::new(1, 1, 1, 255);
    }
    let w: usize = images.iter().map(|i| i.w).sum::<usize>() + 8 * images.len();
    let h = images.iter().map(|i| i.h).max().unwrap_or(1);
    let mut out = Img::new(w, h, 1, 255);
    let mut x = 0;
    for i in images {
        out.paste(i, x, 0);
        x += i.w as i64 + 8;
    }
    out
}

/// The picture as a data: URL (PNG).
pub fn data_url(image: &Img) -> String {
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(image.png()))
}

/// What `read_once` read (`result`): the gold per team and the counters (or why not).
pub struct ScreenRead {
    pub gold: Vec<(String, GoldRead)>,
    pub counters: Result<Vec<(String, CounterRead)>, String>,
}

struct SgState {
    values: [Option<i64>; 2],
    read_at: f64,
    counts: [[Option<i64>; 4]; 2],
    counts_at: HashMap<(usize, usize), f64>,
    dragon_spawned: (Option<String>, f64),
    pending_counts: HashMap<(usize, usize), i64>,
    last_missed: Vec<String>,
    bars: Option<Value>,
    bars_at: f64,
    status: String,
    pending: [Option<i64>; 2],
}

impl SgState {
    fn new() -> SgState {
        SgState {
            values: [None; 2],
            read_at: 0.0,
            counts: [[None; 4]; 2],
            counts_at: HashMap::new(),
            dragon_spawned: (None, 0.0),
            pending_counts: HashMap::new(),
            last_missed: vec![],
            bars: None,
            bars_at: 0.0,
            status: "starting".into(),
            pending: [None; 2],
        }
    }
}

fn team_i(team: &str) -> Option<usize> {
    TEAMS.iter().position(|t| *t == team)
}

fn counter_i(name: &str) -> Option<usize> {
    COUNTERS.iter().position(|c| *c == name)
}

/// `ScreenGold`: keeps reading the gold and objective counters in the
/// background and keeps the last good values.
pub struct ScreenGold {
    config: Arc<Config>,
    st: Mutex<SgState>,
    ocr: Option<Box<dyn Ocr>>,
    stop: Arc<AtomicBool>,
    /// observer client: the GFX PC reads the screen
    pub paused: AtomicBool,
    pub available: bool,
    pub reason: String,
    log: Arc<Log>,
    banner_dir: PathBuf,
}

/// seconds without a good read before the estimate takes over
pub const STALE_AFTER: f64 = 5.0;

impl ScreenGold {
    pub fn new(config: Arc<Config>, log: Arc<Log>, data_dir: &std::path::Path) -> ScreenGold {
        let (ocr, available, reason): (Option<Box<dyn Ocr>>, bool, String) = if !cfg!(windows) {
            (None, false, "Reading the screen only works on Windows".into())
        } else {
            match WindowsOcr::new() {
                Ok(o) => (Some(Box::new(o)), true, String::new()),
                Err(e) => (None, false, format!("Windows text recognition unavailable: {}", e)),
            }
        };
        ScreenGold::with_ocr(config, log, data_dir, ocr, available, reason)
    }

    pub fn with_ocr(config: Arc<Config>, log: Arc<Log>, data_dir: &std::path::Path, ocr: Option<Box<dyn Ocr>>, available: bool, reason: String) -> ScreenGold {
        ScreenGold {
            config,
            st: Mutex::new(SgState::new()),
            ocr,
            stop: Arc::new(AtomicBool::new(false)),
            paused: AtomicBool::new(false),
            available,
            reason,
            log,
            banner_dir: data_dir.join("dragon-banners"),
        }
    }

    pub fn status(&self) -> String {
        self.st.lock().status.clone()
    }

    pub fn read_at(&self) -> f64 {
        self.st.lock().read_at
    }

    pub fn dragon_spawned(&self) -> (Option<String>, f64) {
        self.st.lock().dragon_spawned.clone()
    }

    pub fn start(self: &Arc<Self>) {
        if self.available {
            let me = Arc::downgrade(self);
            let stop = self.stop.clone();
            std::thread::Builder::new().name("lol-screen-gold".into()).spawn(move || run(me, stop)).expect("thread");
        } else {
            self.st.lock().status = self.reason.clone();
            self.log.warn(format!("Screen gold off: {}", self.reason));
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// `fresh()`: last good values ({"blue": 8000, "red": 8900}) if recent
    /// enough, else None.
    pub fn fresh(&self) -> Option<Value> {
        let st = self.st.lock();
        if now() - st.read_at > STALE_AFTER {
            return None;
        }
        match st.values {
            [Some(b), Some(r)] => Some(json!({"blue": b, "red": r})),
            _ => None,
        }
    }

    /// `fresh_counts()`: recently read counters, each on its own.
    pub fn fresh_counts(&self) -> Option<Value> {
        let st = self.st.lock();
        let t = now();
        let mut out = Map::new();
        let mut any = false;
        for (ti, team) in TEAMS.iter().enumerate() {
            let mut m = Map::new();
            for (ci, c) in COUNTERS.iter().enumerate() {
                let v = st.counts[ti][ci].filter(|_| t - st.counts_at.get(&(ti, ci)).copied().unwrap_or(0.0) <= STALE_AFTER);
                any |= v.is_some();
                m.insert(c.to_string(), v.map(Value::from).unwrap_or(Value::Null));
            }
            out.insert(team.to_string(), Value::Object(m));
        }
        if any {
            Some(Value::Object(out))
        } else {
            None
        }
    }

    /// `fresh_bars()`: each player's health and mana off the side bars, if
    /// read recently, else None.
    pub fn fresh_bars(&self) -> Option<Value> {
        let st = self.st.lock();
        match &st.bars {
            Some(b) if truthy(b) && now() - st.bars_at <= STALE_AFTER => Some(b.clone()),
            _ => None,
        }
    }

    pub fn reset(&self) {
        let mut st = self.st.lock();
        st.values = [None; 2];
        st.pending = [None; 2];
        st.counts = [[None; 4]; 2];
        st.counts_at.clear();
        st.pending_counts.clear();
        st.bars = None;
        st.bars_at = 0.0;
    }

    /// `_accept_count(team, name, value)`: counters only go up, a few at a
    /// time; anything else needs two reads in a row.
    pub fn accept_count(&self, team: &str, name: &str, value: Option<i64>) -> bool {
        let (Some(ti), Some(ci)) = (team_i(team), counter_i(name)) else { return false };
        let mut st = self.st.lock();
        let prev = st.counts[ti][ci];
        let key = (ti, ci);
        let Some(value) = value else { return false };
        let ok = match prev {
            None => true,
            Some(p) => p <= value && value <= p + 3,
        } || st.pending_counts.get(&key) == Some(&value);
        if ok {
            st.counts[ti][ci] = Some(value);
            st.counts_at.insert(key, now());
            st.pending_counts.remove(&key);
            return true;
        }
        st.pending_counts.insert(key, value);
        false
    }

    /// `_accept(team, value)`: team gold only goes up, and not by huge jumps.
    pub fn accept(&self, team: &str, value: Option<i64>) -> bool {
        let Some(ti) = team_i(team) else { return false };
        let mut st = self.st.lock();
        let prev = st.values[ti];
        let Some(value) = value else { return false };
        if prev.map(|p| p <= value && value <= p + 3000).unwrap_or(true) || st.pending[ti] == Some(value) {
            st.values[ti] = Some(value);
            st.pending[ti] = None;
            return true;
        }
        st.pending[ti] = Some(value);
        false
    }

    /// Tests: when counter (team, name) was read last.
    pub fn set_count_at(&self, team: &str, name: &str, at: f64) {
        if let (Some(ti), Some(ci)) = (team_i(team), counter_i(name)) {
            self.st.lock().counts_at.insert((ti, ci), at);
        }
    }

    /// `_wanted(cfg)`: what to read off the screen: (gold and the top bar, the side bars).
    fn wanted(cfg: &Value) -> (bool, bool) {
        (cfg.get("gold_mode").and_then(Value::as_str) == Some("screen"), cfg.get("screen_bars") != Some(&Value::Bool(false)))
    }

    /// `read_once()`: Ok(None) when only the bars were wanted ({}), Err(reason)
    /// when nothing could be captured.
    pub fn read_once(&self) -> Result<Option<ScreenRead>, String> {
        let cfg = self.config.get();
        let (gold, bars) = Self::wanted(&cfg);
        let top = crate::dragons::TOP_ROWS.max(if bars { crate::sidebar::ROWS } else { 0 });
        let (image, height) = capture(false, Some(top as f64))?;
        if bars {
            match crate::sidebar::read_bars(&image, Some(height), cfg.get("sidebar_bars")) {
                Ok(mut found) => {
                    if crate::sidebar::plausible(&found) {
                        let t = now();
                        if let Some(o) = found.as_object_mut() {
                            for team in o.values_mut() {
                                for row in team.as_array_mut().into_iter().flatten() {
                                    if let Some(icons) = row.get_mut("icons").filter(|i| truthy(i)) {
                                        icons["at"] = fnum(t);
                                    }
                                }
                            }
                        }
                        let mut st = self.st.lock();
                        st.bars = Some(found);
                        st.bars_at = t;
                    }
                }
                // a bonus; never lose the gold over it
                Err(e) => self.log.warn(format!("Couldn't read the side bars: {}", e)),
            }
        }
        if !gold {
            return Ok(None);
        }
        let ocr = self.ocr.as_deref().ok_or_else(|| self.reason.clone())?;
        let result = read_image(&image, ocr, Some(height), cfg.get("gold_ocr_boxes"))?;
        // counters are a bonus; never lose the gold over them
        let counters = read_counters(&image, ocr, Some(height), cfg.get("counter_ocr_boxes")).map_err(|e| format!("RuntimeError({})", repr_str(&e)));
        if let Err(e) = self.check_dragon_banner(&image, height, ocr) {
            self.log.warn(format!("Couldn't read the dragon banner: {}", e));
        }
        Ok(Some(ScreenRead { gold: result, counters }))
    }

    /// `_check_dragon_banner(image, height)`: the "Dragon has spawned!" banner.
    fn check_dragon_banner(&self, image: &Img, height: f64, ocr: &dyn Ocr) -> Result<(), String> {
        if now() - self.st.lock().dragon_spawned.1 < 20.0 {
            return Ok(()); // this banner's been read already
        }
        if let Some((element, text)) = crate::dragons::read_banner(image, ocr, height, Some(&self.banner_dir), &self.log)? {
            self.st.lock().dragon_spawned = (element.clone(), now());
            self.log.info(format!(
                "Dragon spawned: {} ({})",
                element.as_deref().unwrap_or("element not clear from the banner"),
                repr_str(text.trim())
            ));
        }
        Ok(())
    }

    fn run_once(&self, last_reason: &mut Option<String>) {
        let cfg = self.config.get();
        let w = Self::wanted(&cfg);
        if !(w.0 || w.1) || self.paused.load(Ordering::SeqCst) {
            return;
        }
        let reason: Option<String> = match self.read_once() {
            Err(r) => Some(r),
            Ok(None) => {
                if self.fresh_bars().is_some() {
                    None
                } else {
                    Some("Couldn't see the side bars (health and mana)".into())
                }
            }
            Ok(Some(result)) => {
                if let Ok(counters) = &result.counters {
                    for (t, r) in counters {
                        for (n, v) in &r.values {
                            self.accept_count(t, n, *v);
                        }
                    }
                    let missed: Vec<String> = counters
                        .iter()
                        .flat_map(|(t, r)| r.values.iter().filter(|(_, v)| v.is_none()).map(move |(n, _)| format!("{} {}", t, n)))
                        .collect();
                    let mut st = self.st.lock();
                    if !missed.is_empty() && missed != st.last_missed {
                        self.log.warn(format!("Couldn't read on the top bar: {} (using game events for those)", missed.join(", ")));
                    }
                    st.last_missed = missed;
                }
                let ok: Vec<bool> = result.gold.iter().map(|(t, r)| self.accept(t, r.value)).collect();
                if ok.iter().all(|x| *x) {
                    self.st.lock().read_at = now();
                    None
                } else {
                    Some(format!(
                        "Couldn't read the gold on screen: {}",
                        result.gold.iter().map(|(t, r)| format!("{} {}", t, repr_str(&r.text))).collect::<Vec<_>>().join(", ")
                    ))
                }
            }
        };
        self.st.lock().status = reason.clone().unwrap_or_else(|| "reading".into());
        if reason != *last_reason {
            match &reason {
                Some(r) => self.log.warn(r.clone()),
                None => {
                    let w = Self::wanted(&self.config.get());
                    let names: Vec<&str> =
                        [("team gold", w.0), ("health and mana", w.1)].iter().filter(|(_, on)| *on).map(|(n, _)| *n).collect();
                    self.log.info(format!("Reading the spectator screen ({})", names.join(" and ")));
                }
            }
        }
        *last_reason = reason;
    }

    /// `test()`: one read for the control panel's Test button, with the images it read.
    pub fn test(&self) -> Value {
        if !self.available {
            return json!({"ok": false, "error": self.reason});
        }
        let result = match self.read_once() {
            Err(r) => return json!({"ok": false, "error": r}),
            Ok(None) => return json!({"ok": false, "error": null}),
            Ok(Some(r)) => r,
        };
        let mut out = Map::new();
        out.insert("ok".into(), json!(result.gold.iter().all(|(_, r)| r.value.is_some())));
        let mut counters = Map::new();
        for (team, r) in &result.gold {
            out.insert(team.clone(), json!({"text": r.text, "value": r.value, "image": data_url(&r.image)}));
        }
        match &result.counters {
            Err(e) => {
                out.insert("counters_error".into(), json!(e));
            }
            Ok(cs) => {
                for (team, r) in cs {
                    let values: Map<String, Value> = r.values.iter().map(|(n, v)| (n.clone(), json!(v))).collect();
                    counters.insert(team.clone(), json!({"values": values, "text": r.text, "image": data_url(&r.image)}));
                }
            }
        }
        out.insert("counters".into(), Value::Object(counters));
        // (Python: "counters" comes right after "ok")
        let mut ordered = Map::new();
        for k in ["ok", "counters"] {
            if let Some(v) = out.shift_remove(k) {
                ordered.insert(k.into(), v);
            }
        }
        ordered.extend(out);
        Value::Object(ordered)
    }
}

fn run(me: std::sync::Weak<ScreenGold>, stop: Arc<AtomicBool>) {
    let mut last_reason: Option<String> = None;
    while !stop.load(Ordering::SeqCst) {
        {
            let Some(sg) = me.upgrade() else { return };
            sg.run_once(&mut last_reason);
        }
        if crate::draft::sleep_unless(&stop, 0.5) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        scc_core::paths::resource_root().join("apps/lolhud/tests/fixtures").join(name)
    }

    fn sg() -> (tempfile::TempDir, ScreenGold) {
        let d = tempfile::tempdir().unwrap();
        let cfg = Arc::new(Config::open(&d.path().join("config.json"), d.path()).unwrap());
        let s = ScreenGold::with_ocr(cfg, scc_core::log::get("lolhud-test"), d.path(), None, false, String::new());
        (d, s)
    }

    // (test_hud.py ScreenGoldTests)
    #[test]
    fn finds_counters_moved_up_by_bounties() {
        let image = Img::open_rgb_file(&fixture("spectator_topbar_bounties.png")).unwrap();
        let shift = |team: &str, b: &Value| {
            let placed = scaled_box(box_of(b), image.w as f64, 1079.0);
            locate(&image, placed, team, 1079.0).1 - placed.1
        };
        let cb = counter_boxes();
        for (name, b) in cb["red"].as_object().unwrap() {
            let s = shift("red", b);
            assert!((-11..=-7).contains(&s), "{} {}", name, s); // raised ~9px
        }
        for (name, b) in cb["blue"].as_object().unwrap() {
            let s = shift("blue", b);
            assert!((-2..=2).contains(&s), "{} {}", name, s); // blue has no bounties
        }
        let s = shift("red", &default_boxes()["red"]);
        assert!((-2..=2).contains(&s), "gold doesn't move: {}", s);
    }

    #[test]
    fn parse_count_cases() {
        for (text, value) in [("3", Some(3)), ("O", Some(0)), ("o", Some(0)), ("l", Some(1)), ("11", Some(11)), ("", None), ("abc", None)] {
            assert_eq!(parse_count(text), value, "{}", text);
        }
    }

    #[test]
    fn parse_gold_cases() {
        for (text, value) in [
            ("8.0k", Some(8000)),
            ("8,9k", Some(8900)),
            ("B.Ok", Some(8000)),
            ("12.4K", Some(12400)),
            ("100.2k", Some(100200)),
            ("l2.5k", Some(12500)),
            ("3", None),
            ("", None),
        ] {
            assert_eq!(parse_gold(text), value, "{}", text);
        }
    }

    #[test]
    fn scaled_box_cases() {
        assert_eq!(scaled_box([804.0, 16.0, 54.0, 24.0], 1920.0, 1080.0), (804, 16, 858, 40));
        // 2560x1440: scaled by height, still centred.
        assert_eq!(scaled_box([804.0, 16.0, 54.0, 24.0], 2560.0, 1440.0), (1072, 21, 1144, 53));
    }

    #[test]
    fn one_unreadable_counter_doesnt_drop_the_others() {
        let (_d, sg) = sg();
        sg.accept_count("red", "grubs", Some(3));
        sg.accept_count("red", "towers", None); // this one can't be read
        let fresh = sg.fresh_counts().unwrap();
        assert_eq!((fresh["red"]["grubs"].clone(), fresh["red"]["towers"].clone()), (json!(3), Value::Null));
        // ...and a counter that stops reading goes stale on its own.
        sg.set_count_at("red", "grubs", now() - 60.0);
        assert!(sg.fresh_counts().is_none());
    }

    #[test]
    fn reader_rejects_glitches() {
        let (_d, sg) = sg();
        assert!(sg.accept("blue", Some(8000)));
        assert!(!sg.accept("blue", Some(800))); // misread: gold never drops
        assert!(sg.accept("blue", Some(8100)));
        assert!(!sg.accept("blue", Some(2500))); // new game? wait for a second read
        assert!(sg.accept("blue", Some(2500)));
    }
}
