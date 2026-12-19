//! Port of apps/valhud/valhud/reader.py: reading the match off the VALORANT
//! spectator screen.
//!
//! The top bar (always on screen): each player's agent, health bar (none
//! when dead), who carries the spike, the score, the round timer and the
//! planted spike; the Tab scoreboard whenever it's open: names, ult points,
//! kills / deaths / assists, weapon, shield and credits; the round history,
//! the BUY PHASE banner, tactical timeouts, the clock (technical pauses), the
//! end-of-match SUMMARY screen and who the observer is spectating.
//!
//! Everything is measured on a 1920x1080 frame and scaled with the window's
//! height, centred (the spectator HUD is laid out that way). Function names
//! are the Python ones; [`read_frame`] puts them together.

use crate::glyphbank::GlyphBank;
use crate::np::{channel_means_f32, round_i};
use crate::ocr::{Ocr, Word};
use crate::pil::{Filter, Image, Mode};
use crate::refs::{self, clear_match, identify_agent, identify_weapon, Mask};
use parking_lot::Mutex;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

pub const REF_H: f64 = 1080.0;

/// A team's half of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub const BOTH: [Side; 2] = [Side::Left, Side::Right];

    pub fn as_str(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }

    pub fn parse(s: &str) -> Option<Side> {
        match s {
            "left" => Some(Side::Left),
            "right" => Some(Side::Right),
            _ => None,
        }
    }

    pub fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// A seat on the top bar: (side, slot 1-5).
pub type Seat = (Side, i64);

/// Agents known for seats (`known_agents`).
pub type Agents = BTreeMap<Seat, String>;

// Top bar: centre of each player's portrait / health bar, left team then right.
pub const TOP_X_LEFT: [i64; 5] = [466, 532, 598, 664, 730];
pub const TOP_X_RIGHT: [i64; 5] = [1191, 1257, 1323, 1389, 1455];
pub const BAR_Y: (i64, i64) = (76, 82);
pub const BAR_HALF: i64 = 20;
pub const PORTRAIT_Y: i64 = 30;
pub const PORTRAIT_SIZE: i64 = 40;
pub const CARRIER_Y: (i64, i64) = (90, 124);
pub const SCORE_LINE: (i64, i64, i64, i64) = (790, 24, 1130, 72);
pub const SCORE_BOX_LEFT: (i64, i64, i64, i64) = (800, 28, 846, 72);
pub const SCORE_BOX_RIGHT: (i64, i64, i64, i64) = (1074, 28, 1120, 72);
pub const SPIKE_ICON: (i64, i64, i64, i64) = (930, 24, 990, 70);
pub const ROW_H: i64 = 34;
pub const WINDOW_TITLE: &str = "VALORANT";

pub fn top_x(side: Side) -> &'static [i64; 5] {
    match side {
        Side::Left => &TOP_X_LEFT,
        Side::Right => &TOP_X_RIGHT,
    }
}

pub fn score_box(side: Side) -> (i64, i64, i64, i64) {
    match side {
        Side::Left => SCORE_BOX_LEFT,
        Side::Right => SCORE_BOX_RIGHT,
    }
}

/// The Tab scoreboard's layouts (`BOARDS`): a 5v5's two blocks of five rows,
/// and a 2v2's one block of four (left team's two on top).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Board {
    pub size: u8,
    pub top_left: i64,
    pub top_right: i64,
    pub rows: i64,
    pub seats_left: &'static [i64],
    pub seats_right: &'static [i64],
}

pub const BOARD5: Board = Board { size: 5, top_left: 338, top_right: 569, rows: 5, seats_left: &[1, 2, 3, 4, 5], seats_right: &[1, 2, 3, 4, 5] };
pub const BOARD2: Board = Board { size: 2, top_left: 471, top_right: 539, rows: 2, seats_left: &[4, 5], seats_right: &[1, 2] };

impl Board {
    pub fn top(&self, side: Side) -> i64 {
        match side {
            Side::Left => self.top_left,
            Side::Right => self.top_right,
        }
    }
    pub fn seats(&self, side: Side) -> &'static [i64] {
        match side {
            Side::Left => self.seats_left,
            Side::Right => self.seats_right,
        }
    }
}

/// Scoreboard columns (x0, x1).
pub fn col(name: &str) -> (i64, i64) {
    match name {
        "portrait" => (573, 607),
        "name" => (634, 812),
        "ult" => (812, 933),
        "ult_have" => (812, 867),
        "ult_need" => (879, 933),
        "k" => (934, 973),
        "d" => (974, 1013),
        "a" => (1014, 1053),
        "weapon" => (1060, 1168),
        "shield" => (1170, 1204),
        "creds" => (1204, 1294),
        _ => panic!("no column {name}"),
    }
}

// --- geometry ---------------------------------------------------------------

/// A captured picture: the image (RGB), where it is in the window, and how
/// big the whole window is (a capture of just the top, or of one area, says
/// so: Python's `image.info` "origin", "full_width", "full_height").
#[derive(Clone, Debug)]
pub struct Captured {
    pub image: Image,
    pub origin: (i64, i64),
    pub full_width: Option<usize>,
    pub full_height: Option<usize>,
}

impl Captured {
    pub fn whole(image: Image) -> Captured {
        Captured { image, origin: (0, 0), full_width: None, full_height: None }
    }
}

/// (width, height, black bar above, black bar below) of a whole frame.
pub type Geom = (usize, usize, i64, i64);

/// RegionFrame's capture: a box (window pixels) -> the picture, or None (the
/// window changed: Python's GeometryChanged).
pub type Grab<'a> = Box<dyn Fn((i64, i64, i64, i64)) -> Option<Captured> + 'a>;

/// `Frame` / `RegionFrame`: a captured frame and the mapping from 1920x1080
/// coordinates to it. A region frame captures each area when first needed;
/// when that fails (the window changed size or went), `geometry_changed()`
/// says so and crops come back black (Python raised GeometryChanged: the
/// caller drops what it read and takes a whole frame).
pub struct Frame<'a> {
    pub image: Option<Image>,
    pub top: i64,
    pub geom: Geom,
    pub k: f64,
    pub cx: f64,
    width: usize,
    height: usize,
    board: Cell<Option<Board>>,
    grab: Option<Grab<'a>>,
    parts: RefCell<Vec<((i64, i64, i64, i64), Image)>>,
    changed: Cell<bool>,
}

/// The areas a region frame captures (1080p): one covers everything a look reads there.
pub const AREAS: [(i64, i64, i64, i64); 3] = [(0, 0, 1920, 172), (590, 390, 1262, 550), (0, 790, 1010, 1010)];

impl<'a> Frame<'a> {
    /// A whole frame (or its top rows: `full_height` says how tall the window is).
    pub fn new(image: Image) -> Frame<'static> {
        Frame::from_captured(Captured::whole(image))
    }

    pub fn from_captured(c: Captured) -> Frame<'static> {
        let image = if c.image.mode == Mode::RGB { c.image } else { c.image.convert(Mode::RGB) };
        let full = c.full_height.unwrap_or(image.height);
        let (top, bottom) = if c.full_height.is_some() { (0, 0) } else { letterbox(&image) };
        let geom = (image.width, full, top, bottom);
        let inner = full as f64 - (top + bottom) as f64;
        Frame {
            width: image.width,
            height: full,
            k: inner / REF_H,
            cx: image.width as f64 / 2.0,
            top,
            geom,
            image: Some(image),
            board: Cell::new(None),
            grab: None,
            parts: RefCell::new(vec![]),
            changed: Cell::new(false),
        }
    }

    /// `RegionFrame(geom, grab)`: laid out like the last whole frame.
    pub fn regions(geom: Geom, grab: Grab<'a>) -> Frame<'a> {
        let (width, height, top, bottom) = geom;
        Frame {
            width,
            height,
            k: (height as f64 - top as f64 - bottom as f64) / REF_H,
            cx: width as f64 / 2.0,
            top,
            geom,
            image: None,
            board: Cell::new(None),
            grab: Some(grab),
            parts: RefCell::new(vec![]),
            changed: Cell::new(false),
        }
    }

    /// A region frame whose capture failed (see the type's docs).
    pub fn geometry_changed(&self) -> bool {
        self.changed.get()
    }

    /// The boxes captured so far (window pixels).
    pub fn parts(&self) -> Vec<(i64, i64, i64, i64)> {
        self.parts.borrow().iter().map(|(b, _)| *b).collect()
    }

    pub fn board(&self) -> Option<Board> {
        self.board.get()
    }

    pub fn set_board(&self, b: Option<Board>) {
        self.board.set(b)
    }

    pub fn x(&self, x: f64) -> i64 {
        round_i(self.cx + (x - 960.0) * self.k)
    }

    pub fn y(&self, y: f64) -> i64 {
        round_i(self.top as f64 + y * self.k)
    }

    /// A region in 1080p coordinates, resized back to 1080p scale.
    pub fn crop(&self, x0: i64, y0: i64, x1: i64, y1: i64) -> Image {
        self.crop_f(x0 as f64, y0 as f64, x1 as f64, y1 as f64, ((x1 - x0).max(0) as usize, (y1 - y0).max(0) as usize))
    }

    pub fn crop_box(&self, b: (i64, i64, i64, i64)) -> Image {
        self.crop(b.0, b.1, b.2, b.3)
    }

    /// A region (1080p, fractional allowed) resized to `size`.
    pub fn crop_f(&self, x0: f64, y0: f64, x1: f64, y1: f64, size: (usize, usize)) -> Image {
        let bx = (self.x(x0), self.y(y0), self.x(x1), self.y(y1));
        let img = match &self.image {
            Some(image) => image.crop(bx.0, bx.1, bx.2, bx.3),
            None => match self.region_crop(x0, y0, x1, y1, bx) {
                Some(i) => i,
                None => {
                    self.changed.set(true);
                    return Image::new(Mode::RGB, size.0, size.1, 0);
                }
            },
        };
        if img.size() == size {
            img
        } else {
            img.resize(size.0, size.1, Filter::Bilinear)
        }
    }

    fn part(&self, bx: (i64, i64, i64, i64)) -> Option<Image> {
        let clip = (bx.0.max(0), bx.1.max(0), bx.2.min(self.width as i64), bx.3.min(self.height as i64));
        for (b, img) in self.parts.borrow().iter() {
            if b.0 <= clip.0 && b.1 <= clip.1 && clip.2 <= b.2 && clip.3 <= b.3 {
                return Some(img.crop(bx.0 - b.0, bx.1 - b.1, bx.2 - b.0, bx.3 - b.1));
            }
        }
        None
    }

    fn region_crop(&self, x0: f64, y0: f64, x1: f64, y1: f64, bx: (i64, i64, i64, i64)) -> Option<Image> {
        if self.changed.get() {
            return None;
        }
        if let Some(i) = self.part(bx) {
            return Some(i);
        }
        // (the area covering this 1080p box, or the box itself)
        let area = AREAS
            .iter()
            .find(|a| a.0 as f64 <= x0 && a.1 as f64 <= y0 && x1 <= a.2 as f64 && y1 <= a.3 as f64)
            .map(|a| (a.0 as f64, a.1 as f64, a.2 as f64, a.3 as f64))
            .unwrap_or((x0 - 2.0, y0 - 2.0, x1 + 2.0, y1 + 2.0));
        let want = (
            self.x(area.0).max(0),
            self.y(area.1).max(0),
            self.x(area.2).min(self.width as i64),
            self.y(area.3).min(self.height as i64),
        );
        let got = (self.grab.as_ref()?)(want)?;
        if (got.full_width, got.full_height) != (Some(self.width), Some(self.height)) {
            return None;
        }
        let img = if got.image.mode == Mode::RGB { got.image } else { got.image.convert(Mode::RGB) };
        let (ox, oy) = got.origin;
        self.parts.borrow_mut().push(((ox, oy, ox + img.width as i64, oy + img.height as i64), img));
        self.part(bx)
    }
}

/// `letterbox(image)`: (top, bottom) black bars round a 16:9 picture on a
/// taller screen; (0, 0) for none.
pub fn letterbox(image: &Image) -> (i64, i64) {
    let (w, h) = (image.width as i64, image.height as i64);
    let inner = round_i(w as f64 * 9.0 / 16.0);
    if ((h - inner) as f64) < 8f64.max(h as f64 * 0.02) {
        return (0, 0);
    }
    let top = (h - inner).div_euclid(2);
    let bottom = h - inner - top;
    let step = (w / 240).max(1) as usize;
    let g = image.l_pixels();
    let dark = |rows: std::ops::Range<i64>| {
        rows.into_iter().all(|y| (0..image.width).step_by(step).all(|x| g[y as usize * image.width + x] <= 8))
    };
    let t = (top - 1).max(1);
    let b = (bottom - 1).max(1);
    if dark(0..t.min(h)) && dark((h - b).max(0)..h) {
        return (top, bottom);
    }
    (0, 0)
}

// --- the top bar ------------------------------------------------------------

/// `_bright(img, level)`: fraction of pixels whose every channel is >= level.
pub fn bright(img: &Image, level: u8) -> f64 {
    let a = img.rgb_pixels();
    let n = a.len() / 3;
    let hit = a.chunks_exact(3).filter(|p| p[0].min(p[1]).min(p[2]) >= level).count();
    hit as f64 / n.max(1) as f64
}

/// `health_bar(frame, side, slot)`: (alive, health 0-100).
pub fn health_bar(frame: &Frame, side: Side, slot: i64) -> (bool, i64) {
    let x = top_x(side)[(slot - 1) as usize];
    let strip = frame.crop(x - BAR_HALF, BAR_Y.0, x + BAR_HALF, BAR_Y.1);
    let a = strip.rgb_pixels();
    let (w, h) = (strip.width, strip.height);
    let mut lit = 0;
    for x in 0..w {
        let any = (0..h).any(|y| {
            let p = &a[(y * w + x) * 3..(y * w + x) * 3 + 3];
            let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
            r.max(g).max(b) >= 170 || (r >= 90 && r - g >= 40 && r - b >= 30)
        });
        if any {
            lit += 1;
        }
    }
    if lit < 1 {
        return (false, 0);
    }
    if lit >= w as i64 - 2 {
        return (true, 100);
    }
    (true, 1.max(round_i(100.0 * lit as f64 / w as f64)))
}

pub fn carries_spike(frame: &Frame, side: Side, slot: i64) -> bool {
    let x = top_x(side)[(slot - 1) as usize];
    bright(&frame.crop(x - 18, CARRIER_Y.0, x + 18, CARRIER_Y.1), 160) > 0.08
}

/// The timer turns into a red spike icon once it's planted.
pub fn spike_planted(frame: &Frame) -> bool {
    let img = frame.crop_box(SPIKE_ICON);
    let a = img.rgb_pixels();
    let n = a.len() / 3;
    let red = a
        .chunks_exact(3)
        .filter(|p| {
            let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
            r > 150 && r > g + 70 && r > b + 70
        })
        .count();
    red as f64 / n.max(1) as f64 > 0.12
}

pub fn top_portrait(frame: &Frame, side: Side, slot: i64) -> Image {
    let x = top_x(side)[(slot - 1) as usize];
    let crop = frame.crop(x - 20 - 3, PORTRAIT_Y - 3, x + 20 + 3, PORTRAIT_Y + PORTRAIT_SIZE + 3);
    if side == Side::Right {
        crop.flip_lr()
    } else {
        crop
    }
}

// --- the scoreboard ---------------------------------------------------------

/// `_tint(frame, box)`: (teal, red) fractions of a box's pixels.
pub fn tint(frame: &Frame, x0: i64, y0: i64, x1: i64, y1: i64) -> (f64, f64) {
    let img = frame.crop(x0, y0, x1, y1);
    let a = img.rgb_pixels();
    let n = a.len() / 3;
    if n == 0 {
        return (0.0, 0.0);
    }
    let (mut teal, mut red) = (0usize, 0usize);
    for p in a.chunks_exact(3) {
        let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
        if g > r + 30 && b > r + 15 {
            teal += 1;
        }
        if r > g + 40 && r > b + 30 {
            red += 1;
        }
    }
    (teal as f64 / n as f64, red as f64 / n as f64)
}

/// Is agent select's header across the top?
pub fn select_header(frame: &Frame) -> bool {
    tint(frame, 330, 5, 560, 25).0 > 0.6
        && tint(frame, 330, 95, 560, 130).0 > 0.6
        && tint(frame, 1360, 5, 1590, 25).1 > 0.5
        && tint(frame, 1360, 95, 1590, 130).1 > 0.5
}

/// Which team attacks, from the top bar's colours; None if it can't be told.
pub fn attacking_side(frame: &Frame) -> Option<Side> {
    if select_header(frame) {
        return None;
    }
    let (l, r) = (&TOP_X_LEFT, &TOP_X_RIGHT);
    for ((l0, l1, r0, r1), need) in [
        ((l[0] - 40, l[4] + 30, r[0] - 30, r[4] + 40), 0.15),
        ((l[3] - 30, l[4] + 30, r[0] - 30, r[1] + 30), 0.3),
    ] {
        let (lt, lr) = tint(frame, l0, 34, l1, 66);
        let (rt, rr) = tint(frame, r0, 34, r1, 66);
        if lr > need && rt > need && lr > lt && rt > rr {
            return Some(Side::Left);
        }
        if lt > need && rr > need && lt > lr && rr > rt {
            return Some(Side::Right);
        }
    }
    None
}

/// Is the match's top bar on screen? (`bars`: the health bars' alive, if read.)
pub fn in_match(frame: &Frame, bars: Option<&[bool]>) -> bool {
    if attacking_side(frame).is_some() {
        return true;
    }
    if select_header(frame) {
        return false;
    }
    match bars {
        Some(b) => b.iter().any(|&v| v),
        None => Side::BOTH.iter().any(|&s| (1..=5).any(|slot| health_bar(frame, s, slot).0)),
    }
}

pub const HISTORY_X: (i64, i64) = (648, 1330);
pub const HISTORY_ROWS: [(Side, (i64, i64)); 2] = [(Side::Left, (512, 540)), (Side::Right, (540, 568))];

/// `_icon_mask(img)`: the coloured (teal or red) icon pixels of a history cell.
pub fn icon_mask(img: &Image) -> Mask {
    let a = img.rgb_pixels();
    let px = a
        .chunks_exact(3)
        .map(|p| {
            let mx = p[0].max(p[1]).max(p[2]) as i32;
            let mn = p[0].min(p[1]).min(p[2]) as i32;
            mx - mn > 50 && mx > 110
        })
        .collect();
    Mask { w: img.width, h: img.height, px }
}

/// `round_history(frame)`: [{"winner", "win_type"}] for every round played.
pub fn round_history(frame: &Frame) -> Vec<Value> {
    let mut icons: Vec<(usize, Side, &'static str)> = vec![];
    for (team, (y0, y1)) in HISTORY_ROWS {
        let strip = frame.crop(HISTORY_X.0, y0, HISTORY_X.1, y1);
        let mask = icon_mask(&strip);
        let w = mask.w;
        let cols: Vec<bool> = (0..w).map(|x| (0..mask.h).any(|y| mask.at(x, y))).collect();
        let mut x = 0;
        while x < w {
            if cols[x] {
                let start = x;
                while x < w && cols[x] {
                    x += 1;
                }
                let rows_lit: Vec<usize> = (0..mask.h).filter(|&y| (start..x).any(|xx| mask.at(xx, y))).collect();
                if (9..=22).contains(&(x - start)) && !rows_lit.is_empty() && rows_lit[rows_lit.len() - 1] - rows_lit[0] >= 9 {
                    let pw = x - start;
                    let mut piece = Vec::with_capacity(pw * mask.h);
                    for y in 0..mask.h {
                        for xx in start..x {
                            piece.push(mask.at(xx, y));
                        }
                    }
                    icons.push((start, team, refs::win_type(&piece, pw, mask.h)));
                }
            }
            x += 1;
        }
    }
    icons.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.as_str().cmp(b.1.as_str())).then(a.2.cmp(b.2)));
    icons.into_iter().map(|(_, w, k)| json!({"winner": w.as_str(), "win_type": k})).collect()
}

pub const BUY_BANNER: (i64, i64, i64, i64) = (812, 140, 1110, 162);

/// Is the BUY PHASE banner up?
pub fn buy_phase(frame: &Frame) -> bool {
    let img = frame.crop_box(BUY_BANNER);
    let a = img.rgb_pixels();
    let n = a.len() / 3;
    let grey = a
        .chunks_exact(3)
        .filter(|p| {
            let mx = p[0].max(p[1]).max(p[2]) as i32;
            let mn = p[0].min(p[1]).min(p[2]) as i32;
            p[0] >= 35 && p[0] <= 110 && mx - mn < 14
        })
        .count();
    grey as f64 / n.max(1) as f64 > 0.7
}

// --- tactical timeouts --------------------------------------------------------

pub const TIMEOUT_BOX: (i64, i64, i64, i64) = (680, 445, 1240, 525);
pub const TIMEOUT_BAR: (i64, i64, i64, i64) = (666, 537, 1254, 543);
pub const TIMEOUT_LABEL: (i64, i64, i64, i64) = (860, 396, 1060, 420);
pub const TIMEOUT_MATCH: f64 = 0.55;

fn timeout_ocr_at() -> &'static Mutex<f64> {
    static T: OnceLock<Mutex<f64>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(0.0))
}

/// `_timeout_ink(img)`: [pale teal (under the Tab scoreboard), white (Tab closed)].
pub fn timeout_ink(img: &Image) -> [Mask; 2] {
    let a = img.rgb_pixels();
    let mut teal = Vec::with_capacity(img.len());
    let mut white = Vec::with_capacity(img.len());
    for p in a.chunks_exact(3) {
        let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
        teal.push(g - r >= 18 && b - r >= 14 && r >= 105 && g >= 140);
        let mn = r.min(g).min(b);
        let mx = r.max(g).max(b);
        white.push(mn >= 200 && mx - mn <= 30);
    }
    [Mask { w: img.width, h: img.height, px: teal }, Mask { w: img.width, h: img.height, px: white }]
}

/// `timeout_panel(frame)`: the timeout panel's colour ("attackers" red,
/// "defenders" teal, None unsure).
pub fn timeout_panel(frame: &Frame) -> Option<&'static str> {
    let mean = |x0, x1| channel_means_f32(&frame.crop(x0, 395, x1, 445).rgb_pixels());
    let a = mean(680, 720);
    let b = mean(600, 640);
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    if d[0] - d[1] > 15.0 {
        return Some("attackers");
    }
    if d[1] - d[0] > 15.0 {
        return Some("defenders");
    }
    None
}

/// `_shifted_iou(mask, ref, dy, dx)`: best intersection over union, shifted a few pixels.
pub fn shifted_iou(mask: &Mask, r: &Mask, dy: i64, dx: i64) -> f64 {
    if mask.w != r.w || mask.h != r.h {
        return shifted_iou_naive(mask, r, dy, dx);
    }
    let (h, w) = (mask.h as i64, mask.w as i64);
    // Rows packed into u64 words (bit i = column col0 + i), so each shift
    // counts union / intersection with popcounts. Same counts as the
    // per-pixel loop, so the same ratios.
    fn pack(m: &Mask, col0: usize, n: usize, nw: usize) -> Vec<u64> {
        let mut out = vec![0u64; m.h * nw];
        for y in 0..m.h {
            let row = &m.px[y * m.w + col0..y * m.w + col0 + n];
            let dst = &mut out[y * nw..(y + 1) * nw];
            for (i, &on) in row.iter().enumerate() {
                if on {
                    dst[i >> 6] |= 1u64 << (i & 63);
                }
            }
        }
        out
    }
    let mut best = 0.0f64;
    for x in -dx..=dx {
        let n = (w - x.abs()).max(0) as usize;
        if n == 0 {
            continue;
        }
        let nw = n.div_ceil(64);
        let a = pack(mask, x.max(0) as usize, n, nw);
        let b = pack(r, (-x).max(0) as usize, n, nw);
        for y in -dy..=dy {
            let (ay0, ay1) = (y.max(0), h + y.min(0));
            let by0 = (-y).max(0);
            let (mut union, mut inter) = (0u32, 0u32);
            for yy in 0..(ay1 - ay0).max(0) {
                let ar = &a[(ay0 + yy) as usize * nw..][..nw];
                let br = &b[(by0 + yy) as usize * nw..][..nw];
                for (p, q) in ar.iter().zip(br) {
                    union += (p | q).count_ones();
                    inter += (p & q).count_ones();
                }
            }
            if union > 0 {
                best = best.max(inter as f64 / union as f64);
            }
        }
    }
    best
}

fn shifted_iou_naive(mask: &Mask, r: &Mask, dy: i64, dx: i64) -> f64 {
    let (h, w) = (mask.h as i64, mask.w as i64);
    let mut best = 0.0f64;
    for y in -dy..=dy {
        for x in -dx..=dx {
            let (ay0, ay1) = (y.max(0), h + y.min(0));
            let (ax0, ax1) = (x.max(0), w + x.min(0));
            let (by0, bx0) = ((-y).max(0), (-x).max(0));
            let (mut union, mut inter) = (0usize, 0usize);
            for yy in 0..(ay1 - ay0).max(0) {
                for xx in 0..(ax1 - ax0).max(0) {
                    let a = mask.at((ax0 + xx) as usize, (ay0 + yy) as usize);
                    let b = r.at((bx0 + xx) as usize, (by0 + yy) as usize);
                    if a || b {
                        union += 1;
                    }
                    if a && b {
                        inter += 1;
                    }
                }
            }
            if union > 0 {
                best = best.max(inter as f64 / union as f64);
            }
        }
    }
    best
}

#[cfg(test)]
mod shifted_iou_tests {
    use super::*;

    #[test]
    fn packed_matches_naive() {
        let mut seed = 12345u64;
        let mut bit = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % 3 == 0
        };
        for (w, h) in [(5, 4), (63, 7), (64, 9), (65, 3), (150, 20), (3, 2)] {
            let a = Mask { w, h, px: (0..w * h).map(|_| bit()).collect() };
            let b = Mask { w, h, px: (0..w * h).map(|_| bit()).collect() };
            assert_eq!(shifted_iou(&a, &b, 3, 4), shifted_iou_naive(&a, &b, 3, 4), "{w}x{h}");
        }
    }
}

/// `timeout_bar(frame)`: (colour, width in 1080p px) of the countdown bar.
pub fn timeout_bar(frame: &Frame) -> (Option<&'static str>, i64) {
    let img = frame.crop_box(TIMEOUT_BAR);
    let a = img.rgb_pixels();
    let (w, h) = (img.width, img.height);
    type Test = fn(i32, i32, i32) -> bool;
    let tests: [(&str, Test); 2] = [
        ("red", |r, g, b| r > g + 60 && r > b + 60 && r > 120),
        ("teal", |r, g, b| g > r + 50 && b > r + 30 && g > 120),
    ];
    for (colour, test) in tests {
        let cols: Vec<bool> = (0..w)
            .map(|x| {
                let lit = (0..h)
                    .filter(|&y| {
                        let p = &a[(y * w + x) * 3..(y * w + x) * 3 + 3];
                        test(p[0] as i32, p[1] as i32, p[2] as i32)
                    })
                    .count();
                lit as f64 / h as f64 > 0.8
            })
            .collect();
        if cols.iter().take(6).any(|&c| c) {
            let first = cols.iter().position(|&c| c).unwrap_or(0);
            let gap = cols[first..].iter().position(|&c| !c);
            let width = first as i64 + gap.map(|g| g as i64).unwrap_or(cols.len() as i64);
            if width >= 4 {
                return (Some(colour), width);
            }
        }
    }
    (None, 0)
}

fn join_words(words: &[Word]) -> String {
    words.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(" ")
}

fn sorted_by_x(mut words: Vec<Word>) -> Vec<Word> {
    // (Python's sorted(key=x): stable)
    words.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    words
}

/// `_timeout_words(frame, ocr)`: the banner's words by text recognition ("" if none).
pub fn timeout_words(frame: &Frame, ocr: &dyn Ocr) -> String {
    let crop = frame.crop(TIMEOUT_BOX.0, TIMEOUT_BOX.1 - 10, TIMEOUT_BOX.2, TIMEOUT_BOX.3 + 5);
    match ocr.words(&ink(&crop, 2, 140)) {
        Ok(w) => join_words(&w).to_uppercase(),
        Err(_) => String::new(),
    }
}

/// A timeout on screen (`read_timeout`): {"state", "caller", "seconds"}, or None.
pub fn read_timeout(frame: &Frame, ocr: Option<&dyn Ocr>) -> Option<Value> {
    let mut state: Option<&str> = None;
    let crop = frame.crop_box(TIMEOUT_BOX);
    for mask in timeout_ink(&crop) {
        let share = mask.px.iter().filter(|&&v| v).count() as f64 / mask.px.len().max(1) as f64;
        if share > 0.08 {
            let scores: Vec<(&str, f64)> = refs::timeout_templates()
                .iter()
                .filter(|(_, r)| r.w == mask.w && r.h == mask.h)
                .map(|(s, r)| (*s, shifted_iou(&mask, r, 3, 4)))
                .collect();
            if !scores.is_empty() {
                // (max() keeps the first of equals)
                let mut best = scores[0];
                for s in &scores[1..] {
                    if s.1 > best.1 {
                        best = *s;
                    }
                }
                if best.1 >= TIMEOUT_MATCH {
                    state = Some(best.0);
                    break;
                }
            }
        }
    }
    let (colour, width) = timeout_bar(frame);
    if state.is_none() && colour.is_some() && width >= 20 {
        if let Some(ocr) = ocr {
            let now = crate::now();
            let mut at = timeout_ocr_at().lock();
            if now - *at > 2.0 {
                *at = now;
                drop(at);
                let words = timeout_words(frame, ocr);
                if words.contains("TIMEOUT") {
                    state = Some(if words.contains("START") { "starting" } else { "active" });
                }
            }
        }
    }
    let state = state?;
    let mut caller = timeout_panel(frame).map(str::to_string);
    if caller.is_none() {
        if let Some(ocr) = ocr {
            let label = match ocr.words(&ink(&frame.crop_box(TIMEOUT_LABEL), 3, 120)) {
                Ok(w) => join_words(&w).to_uppercase(),
                Err(_) => String::new(),
            };
            if label.contains("ATTACK") {
                caller = Some("attackers".into());
            } else if label.contains("DEFEND") {
                caller = Some("defenders".into());
            }
        }
    }
    let mut seconds = Value::Null;
    if state == "active" {
        let full = (TIMEOUT_BAR.2 - TIMEOUT_BAR.0) as f64;
        seconds = json!(if colour.is_some() { round_i(60.0 * width as f64 / full) } else { 0 });
    }
    Some(json!({"state": state, "caller": caller, "seconds": seconds}))
}

/// Forget when the banner's words were last read (tests).
pub fn reset_timeout_ocr() {
    *timeout_ocr_at().lock() = 0.0;
}

// --- technical pauses ---------------------------------------------------------

pub const CLOCK_BOX: (i64, i64, i64, i64) = (915, 28, 1005, 68);

/// The top bar's clock face (grey values) when it shows m:ss.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockFace {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

/// `clock_face(frame)`: the clock as a picture when it shows m:ss, else None.
pub fn clock_face(frame: &Frame) -> Option<ClockFace> {
    let img = frame.crop_box(CLOCK_BOX);
    let a = img.l_pixels();
    let (w, h) = (img.width, img.height);
    let ink = |x: usize, y: usize| a[y * w + x] > 170;
    let cols: Vec<bool> = (0..w).map(|x| (0..h).any(|y| ink(x, y))).collect();
    let (mut x, mut colon) = (0, false);
    while x < w {
        if cols[x] {
            let start = x;
            while x < w && cols[x] {
                x += 1;
            }
            let rows: Vec<usize> = (0..h).filter(|&y| (start..x).any(|xx| ink(xx, y))).collect();
            if x - start <= 5 && !rows.is_empty() {
                if rows[0] > 20 {
                    return None;
                }
                colon = true;
            }
        }
        x += 1;
    }
    if colon {
        Some(ClockFace { w, h, px: a.into_owned() })
    } else {
        None
    }
}

/// `ClockWatch`: is the game paused (technical pause)? PAUSE_AFTER seconds
/// of the same m:ss clock -> paused; then the clock changing for RUN_FOR
/// seconds -> not.
#[derive(Clone, Debug, Default)]
pub struct ClockWatch {
    pub paused: bool,
    face: Option<ClockFace>,
    changed_at: f64,
    running_from: Option<f64>,
    not_buy: u32,
}

impl ClockWatch {
    pub const PAUSE_AFTER: f64 = 5.0;
    pub const RUN_FOR: f64 = 2.0;

    pub fn new() -> ClockWatch {
        ClockWatch::default()
    }

    pub fn see(&mut self, face: Option<ClockFace>, now: Option<f64>, timeout: bool, buy: bool) -> bool {
        let now = now.unwrap_or_else(crate::now);
        self.not_buy = if buy { 0 } else { self.not_buy + 1 };
        if timeout || self.not_buy >= 2 {
            self.paused = false;
            self.face = None;
            self.running_from = None;
            return false;
        }
        let Some(face) = face else {
            self.face = None;
            return self.paused;
        };
        let same_shape = self.face.as_ref().map(|f| (f.w, f.h) == (face.w, face.h)).unwrap_or(false);
        if !same_shape {
            self.face = Some(face);
            self.changed_at = now;
            return self.paused;
        }
        let old = self.face.as_ref().unwrap();
        let diff: i64 = face.px.iter().zip(&old.px).map(|(&a, &b)| (a as i64 - b as i64).abs()).sum();
        let changed = diff as f64 / face.px.len().max(1) as f64 >= 3.0;
        if changed {
            self.face = Some(face);
            if self.paused {
                if self.running_from.is_none() || now - self.changed_at > 2.6 {
                    self.running_from = Some(now);
                } else if now - self.running_from.unwrap() >= Self::RUN_FOR {
                    self.paused = false;
                    self.running_from = None;
                }
            }
            self.changed_at = now;
        } else if !self.paused && now - self.changed_at >= Self::PAUSE_AFTER {
            self.paused = true;
            self.running_from = None;
        }
        self.paused
    }
}

/// Is the Tab scoreboard on screen? Which layout it is goes on the frame.
pub fn scoreboard_open(frame: &Frame) -> bool {
    let coloured = |y0: i64, rows: i64| {
        let img = frame.crop(820, y0, 930, y0 + rows * ROW_H);
        let a = img.rgb_pixels();
        let n = a.len() / 3;
        let hit = a
            .chunks_exact(3)
            .filter(|p| {
                let (r, g) = (p[0] as i32, p[1] as i32);
                (g > r + 25 && g > 60) || (r > g + 25 && r > 60)
            })
            .count();
        hit as f64 / n.max(1) as f64
    };
    for board in [BOARD5, BOARD2] {
        if Side::BOTH.iter().all(|&s| coloured(board.top(s), board.rows) > 0.6) {
            frame.set_board(Some(board));
            return true;
        }
    }
    false
}

fn board_of(frame: &Frame) -> Board {
    frame.board().unwrap_or(BOARD5)
}

pub fn row_top(frame: &Frame, side: Side) -> i64 {
    board_of(frame).top(side)
}

pub fn row_cell(frame: &Frame, side: Side, row: i64, column: &str, pad: i64) -> Image {
    let (x0, x1) = col(column);
    let y0 = row_top(frame, side) + ROW_H * row;
    frame.crop(x0, y0 + pad, x1, y0 + ROW_H - pad)
}

pub const WEAPON_STRIP: (i64, i64) = (1030, 1250);

/// `weapon_cell(frame, side, row)`: the gun icon in a scoreboard row, or None.
pub fn weapon_cell(frame: &Frame, side: Side, row: i64) -> Option<Image> {
    let y0 = row_top(frame, side) + ROW_H * row;
    let strip = frame.crop(WEAPON_STRIP.0, y0 + 4, WEAPON_STRIP.1, y0 + ROW_H - 4);
    let g = strip.l_pixels();
    let (w, h) = (strip.width, strip.height);
    let cols: Vec<bool> = (0..w).map(|x| (0..h).any(|y| g[y * w + x] > 170)).collect();
    let mut runs: Vec<(usize, usize)> = vec![];
    let (mut start, mut last): (Option<usize>, usize) = (None, 0);
    for (x, &lit) in cols.iter().enumerate() {
        if lit {
            match start {
                None => start = Some(x),
                Some(s) if x - last > 4 => {
                    runs.push((s, last));
                    start = Some(x);
                }
                _ => {}
            }
            last = x;
        }
    }
    if let Some(s) = start {
        runs.push((s, last));
    }
    let runs: Vec<(usize, usize)> = runs.into_iter().filter(|(a, b)| b - a + 1 >= 26).collect();
    // (max() keeps the first widest)
    let mut best: Option<(usize, usize)> = None;
    for r in runs {
        if best.map(|b| r.1 - r.0 > b.1 - b.0).unwrap_or(true) {
            best = Some(r);
        }
    }
    let (a, b) = best?;
    Some(strip.crop(a as i64, 0, b as i64 + 1, strip.height as i64))
}

/// `_overlap(a, b, m)`: best IoU of two white shapes within m px either way.
pub fn overlap(a: &Mask, b: &Mask, m: i64) -> f64 {
    let (hh, ww) = (a.h as i64, a.w as i64);
    let mut best = 0.0f64;
    for dy in -m..=m {
        for dx in -m..=m {
            let (ay0, ay1) = (dy.max(0), hh + dy.min(0));
            let (ax0, ax1) = (dx.max(0), ww + dx.min(0));
            let (by0, bx0) = ((-dy).max(0), (-dx).max(0));
            let (mut union, mut inter) = (0usize, 0usize);
            for y in 0..(ay1 - ay0).max(0) {
                for x in 0..(ax1 - ax0).max(0) {
                    let p = a.at((ax0 + x) as usize, (ay0 + y) as usize);
                    let q = b.at((bx0 + x) as usize, (by0 + y) as usize);
                    union += (p || q) as usize;
                    inter += (p && q) as usize;
                }
            }
            if union > 0 {
                best = best.max(inter as f64 / union as f64);
            }
        }
    }
    best
}

/// `shield_reading(cell)`: (points, regen), or None for an icon that looks
/// like none of the shields (the last reading stands).
pub fn shield_reading(cell: &Image) -> Option<(i64, bool)> {
    if bright(cell, 170) < 0.04 {
        return Some((0, false));
    }
    let refs = refs::shield_refs()?;
    let light = &refs[0].1;
    let size = (light.w, light.h);
    let c = if cell.size() != size { cell.resize(size.0, size.1, Filter::Bicubic) } else { cell.clone() };
    let g = c.l_pixels();
    let ink = Mask { w: c.width, h: c.height, px: g.iter().map(|&v| v > 170).collect() };
    let mut best: Option<(&str, f64)> = None;
    for (k, r) in refs {
        let s = overlap(&ink, r, 3);
        if best.map(|b| s > b.1).unwrap_or(true) {
            best = Some((k, s));
        }
    }
    let (kind, score) = best?;
    if score < 0.5 {
        return None;
    }
    refs::SHIELD_KINDS.iter().find(|(k, _)| *k == kind).map(|(_, v)| *v)
}

/// 0 / 25 / 50, or None.
pub fn shield_level(cell: &Image) -> Option<i64> {
    shield_reading(cell).map(|s| s.0)
}

/// `ult_ready(cell)`: does a scoreboard row's ultimate cell say READY?
pub fn ult_ready(cell: &Image) -> bool {
    let gray = cell.l_pixels();
    let (w, h) = (cell.width, cell.height);
    let mut found = None;
    for level in [150u8, 115] {
        let mask: Vec<bool> = gray.iter().map(|&v| v > level).collect();
        let ys: Vec<usize> = (0..h).filter(|&y| (0..w).any(|x| mask[y * w + x])).collect();
        let xs: Vec<usize> = (0..w).filter(|&x| (0..h).any(|y| mask[y * w + x])).collect();
        if !xs.is_empty() && !ys.is_empty() {
            found = Some((mask, xs, ys));
            break;
        }
    }
    let Some((mask, xs, ys)) = found else { return false };
    let ww = xs[xs.len() - 1] - xs[0] + 1;
    let hh = ys[ys.len() - 1] - ys[0] + 1;
    let ratio = ww as f64 / hh as f64;
    if !(6..=20).contains(&hh) || !(3.4..=5.6).contains(&ratio) {
        return false;
    }
    let runs = 1 + xs.windows(2).filter(|p| p[1] - p[0] > 1).count();
    if !(4..=6).contains(&runs) {
        return false;
    }
    let Some(r) = refs::ult_ready_ref() else { return false };
    let (rh, rw) = (r.h, r.w);
    let mut word = Vec::with_capacity(ww * hh);
    for y in ys[0]..=ys[ys.len() - 1] {
        for x in xs[0]..=xs[xs.len() - 1] {
            word.push(if mask[y * w + x] { 255 } else { 0 });
        }
    }
    let word = Image::from_raw(Mode::L, ww, hh, word).resize(rw - 2, rh - 2, Filter::Bilinear);
    let mut seen = Mask { w: rw, h: rh, px: vec![false; rw * rh] };
    for y in 0..rh - 2 {
        for x in 0..rw - 2 {
            seen.px[(y + 1) * rw + x + 1] = word.data[y * (rw - 2) + x] > 100;
        }
    }
    overlap(&seen, r, 1) >= 0.45
}

// --- text ---------------------------------------------------------------------

/// `ink(img, scale, level)`: white text -> black on white, enlarged.
pub fn ink(img: &Image, scale: usize, level: u8) -> Image {
    let mut lut = [255u8; 256];
    for (v, o) in lut.iter_mut().enumerate() {
        if v >= level as usize {
            *o = 0;
        }
    }
    let gray = img.convert(Mode::L).point(&lut);
    gray.resize(gray.width * scale, gray.height * scale, Filter::Lanczos)
}

fn digits_map(c: char) -> char {
    match c {
        'O' | 'o' | 'D' | 'Q' => '0',
        'l' | 'I' | '|' | 'i' => '1',
        'S' | 's' => '5',
        'B' => '8',
        'Z' | 'z' => '2',
        'g' => '9',
        c => c,
    }
}

/// `text.translate(_DIGITS)`.
pub fn translate_digits(text: &str) -> String {
    text.chars().map(digits_map).collect()
}

/// `number(text)`: the digits in it (after the usual misreads) as a number, or None.
pub fn number(text: &str) -> Option<i64> {
    let digits: String = translate_digits(text).chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    // (Python's int has no limit: a longer run than i64 holds is no number the reader keeps)
    Some(digits.parse::<i64>().unwrap_or(i64::MAX))
}

fn labels() -> &'static HashMap<(&'static str, usize), Image> {
    static L: OnceLock<HashMap<(&'static str, usize), Image>> = OnceLock::new();
    L.get_or_init(|| {
        macro_rules! label {
            ($m:ident, $t:literal, $h:literal) => {
                $m.insert(
                    ($t, $h),
                    Image::from_dynamic(
                        image::load_from_memory(include_bytes!(concat!("../assets/labels/", $t, "-", $h, ".png"))).expect("label"),
                    )
                    .convert(Mode::L),
                );
            };
        }
        let mut m = HashMap::new();
        label!(m, "home", "80");
        label!(m, "away", "80");
        label!(m, "end", "80");
        for _ in 0..1 {
            label!(m, "kills", "68");
            label!(m, "deaths", "68");
            label!(m, "assists", "68");
            label!(m, "creds", "68");
            label!(m, "end", "68");
            label!(m, "ult", "68");
            label!(m, "of", "68");
            label!(m, "points", "68");
            label!(m, "needs", "68");
            label!(m, "charge", "68");
            label!(m, "slash", "68");
            label!(m, "done", "68");
            label!(m, "kills", "96");
            label!(m, "deaths", "96");
            label!(m, "assists", "96");
            label!(m, "first", "96");
            label!(m, "end", "96");
            label!(m, "time", "34");
        }
        m.into_iter().map(|((t, h), v)| ((t, h.parse().unwrap()), v)).collect::<HashMap<(&'static str, usize), Image>>()
    })
}

/// `_label(text, height)`: our own label word, black on white (Inter, as
/// the Python reader renders it: pre-rendered by tools/make_labels.py).
pub fn label(text: &str, height: usize) -> Image {
    labels()
        .iter()
        .find(|((t, h), _)| *t == text && *h == height)
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| panic!("label {text:?} at {height} px isn't pre-rendered (tools/make_labels.py)"))
}

/// `_ink_columns(cell)`: per column, has it a pixel darker than 128?
pub fn ink_columns(cell: &Image) -> Vec<bool> {
    let g = cell.l_pixels();
    let (w, h) = (cell.width, cell.height);
    (0..w).map(|x| (0..h).any(|y| g[y * w + x] < 128)).collect()
}

/// `_drop_currency(cell)`: the credits symbol in front of the number taken off.
pub fn drop_currency(cell: &Image) -> Image {
    let (w, h) = (cell.width, cell.height);
    let cols = ink_columns(cell);
    let mut runs = vec![];
    let mut x = 0;
    while x < w {
        if cols[x] {
            let start = x;
            while x < w && cols[x] {
                x += 1;
            }
            runs.push((start, x));
        }
        x += 1;
    }
    if runs.len() >= 2 && runs[1].0 as i64 - runs[0].1 as i64 >= 6 {
        return cell.crop(runs[1].0 as i64 - 2, 0, w as i64, h as i64);
    }
    cell.clone()
}

/// `_fit(img, text_h)`: cropped to the ink, scaled so it's text_h tall, with a white margin.
pub fn fit(img: &Image, text_h: usize) -> Image {
    let Some(b) = img.invert().getbbox() else {
        return Image::new(Mode::L, text_h / 2, text_h, 255);
    };
    let img = img.crop(b.0, b.1, b.2, b.3);
    let k = text_h as f64 / img.height as f64;
    let w = (round_i(img.width as f64 * k)).max(1) as usize;
    img.resize(w, text_h, Filter::Lanczos).expand(6, 255)
}

/// `_line(parts, height, gap)`.
pub fn line(parts: &[Image], height: usize, gap: usize) -> Image {
    let width = parts.iter().map(|p| p.width).sum::<usize>() + gap * (parts.len() + 1);
    let mut out = Image::new(Mode::L, width, height, 255);
    let mut x = gap as i64;
    for p in parts {
        out.paste(p, x, (height as i64 - p.height as i64).div_euclid(2));
        x += (p.width + gap) as i64;
    }
    out
}

/// `_stack(lines, spacing)`.
pub fn stack(lines: &[Image], spacing: usize) -> Image {
    let width = lines.iter().map(|l| l.width).max().unwrap_or(0);
    let height = lines.iter().map(|l| l.height + spacing).sum::<usize>() + spacing;
    let mut out = Image::new(Mode::L, width, height, 255);
    let mut y = spacing as i64;
    for l in lines {
        out.paste(l, 0, y);
        y += (l.height + spacing) as i64;
    }
    out
}

/// `_lines_of(words, line_h, spacing)`: words by the pasted line they're on.
pub fn lines_of(words: &[Word], line_h: usize, spacing: usize) -> HashMap<i64, String> {
    let mut lines: HashMap<i64, Vec<(f64, String)>> = HashMap::new();
    for (text, cx, cy) in words {
        let i = ((cy - spacing as f64 / 2.0) / (line_h + spacing) as f64).floor() as i64;
        lines.entry(i).or_default().push((*cx, text.clone()));
    }
    lines
        .into_iter()
        .map(|(i, mut ws)| {
            ws.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));
            (i, ws.into_iter().map(|w| w.1).collect::<Vec<_>>().join(" "))
        })
        .collect()
}

fn field_re(label: &str) -> Regex {
    static C: OnceLock<Mutex<HashMap<String, Regex>>> = OnceLock::new();
    let mut c = C.get_or_init(Default::default).lock();
    c.entry(label.to_string())
        .or_insert_with(|| Regex::new(&format!(r"(?i){}\W*([0-9OoDQlI|SsBZzg]{{1,4}})", regex::escape(label))).unwrap())
        .clone()
}

/// `_field(text, label)`: the number after a label word.
pub fn field(text: &str, label: &str) -> Option<i64> {
    field_re(label).captures(text).and_then(|m| number(&m[1]))
}

/// `_money(text)`: credits from "... creds 3,550 end".
pub fn money(text: &str) -> Option<i64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)creds\W*(.*?)\s*end").unwrap());
    let mut value = re.captures(text).and_then(|m| number(&m[1]));
    if let Some(v) = value {
        if v > 9000 {
            let p = 10i64.checked_pow(v.to_string().len() as u32 - 1).unwrap_or(i64::MAX);
            if v % p <= 9000 {
                value = Some(v % p);
            }
        }
    }
    value.filter(|&v| v <= 9000)
}

/// `read_score_line(frame, ocr)`: {"left", "right", "timer", "_text"} from the top bar.
pub fn read_score_line(frame: &Frame, ocr: &dyn Ocr) -> anyhow::Result<Map<String, Value>> {
    static TIMER: OnceLock<Regex> = OnceLock::new();
    let timer = TIMER.get_or_init(|| Regex::new(r"(\d+)[:.](\d\d)").unwrap());
    let mut out = Map::new();
    let (x0, y0, x1, y1) = SCORE_LINE;
    for (text, _, _) in ocr.words(&ink(&frame.crop(x0, y0, x1, y1), 2, 170))? {
        let t = translate_digits(&text);
        if let Some(m) = timer.captures(&t) {
            let (a, b) = (m[1].parse::<i64>(), m[2].parse::<i64>());
            if let (Ok(a), Ok(b)) = (a, b) {
                out.insert("timer".into(), json!(a * 60 + b));
            }
        }
    }
    let h = 80;
    let left = fit(&ink(&frame.crop_box(SCORE_BOX_LEFT), 1, 170), 34);
    let right = fit(&ink(&frame.crop_box(SCORE_BOX_RIGHT), 1, 170), 34);
    let l = line(&[label("home", h), left, label("away", h), right, label("end", h)], h, 14);
    let text = join_words(&ocr.words(&l)?);
    for (side, lab) in [("left", "home"), ("right", "away")] {
        if let Some(v) = field(&text, lab) {
            if v <= 30 {
                out.insert(side.into(), json!(v));
            }
        }
    }
    out.insert("_text".into(), json!(text));
    Ok(out)
}

/// `player_name(text)`: the name without a team tag the text recognition still caught.
pub fn player_name(text: &str) -> String {
    static A: OnceLock<Regex> = OnceLock::new();
    static B: OnceLock<Regex> = OnceLock::new();
    let a = A.get_or_init(|| Regex::new(r"^\S{1,8}(?:\s+\S{1,4})?\s*[|\x{00a6}\x{2502}]\s*").unwrap());
    // (the second alternative ends in a look-ahead for a non-space: matched here
    // as a group, and only the text before it taken off)
    let b = B.get_or_init(|| Regex::new(r"^\S{1,8}\s+[Il1!]\s+(\S)").unwrap());
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let rest = if let Some(m) = a.find(&text) {
        text[m.end()..].to_string()
    } else if let Some(c) = b.captures(&text) {
        text[c.get(1).unwrap().start()..].to_string()
    } else {
        text.clone()
    };
    if rest.chars().count() >= 2 {
        rest
    } else {
        text
    }
}

/// One scoreboard row's text readings (`read_scoreboard`'s per-row dict).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowText {
    pub name: String,
    pub text: String,
    pub k: Option<i64>,
    pub d: Option<i64>,
    pub a: Option<i64>,
    pub creds: Option<i64>,
    pub ult: Option<(i64, i64)>,
    pub ult_text: Vec<String>,
}

/// `read_scoreboard(frame, ocr)`: per row (side, row): name, ult, K/D/A, credits.
pub fn read_scoreboard(frame: &Frame, ocr: &dyn Ocr) -> anyhow::Result<BTreeMap<(Side, i64), RowText>> {
    let mut rows: BTreeMap<(Side, i64), RowText> = BTreeMap::new();
    let n = board_of(frame).rows;
    for side in Side::BOTH {
        let top = row_top(frame, side);
        let (x0, x1) = col("name");
        let words = ocr.words(&ink(&frame.crop(x0, top, x1, top + n * ROW_H), 2, 150))?;
        for r in 0..n {
            let mut mine: Vec<(f64, String)> = words
                .iter()
                .filter(|(_, _, cy)| (r * ROW_H) as f64 <= cy / 2.0 && cy / 2.0 < ((r + 1) * ROW_H) as f64)
                .map(|(t, cx, _)| (*cx, t.clone()))
                .collect();
            mine.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));
            let joined = mine.into_iter().map(|m| m.1).collect::<Vec<_>>().join(" ");
            rows.insert((side, r), RowText { name: player_name(&joined), ..Default::default() });
        }
    }
    let (h, spacing) = ((ROW_H * 2) as usize, 24usize);
    let mut lines = vec![];
    let mut keys = vec![];
    for side in Side::BOTH {
        for r in 0..n {
            let cell = |c: &str| fit(&ink(&row_cell(frame, side, r, c, 3), 1, 150), 34);
            lines.push(line(
                &[
                    label("kills", h),
                    cell("k"),
                    label("deaths", h),
                    cell("d"),
                    label("assists", h),
                    cell("a"),
                    label("creds", h),
                    fit(&drop_currency(&ink(&row_cell(frame, side, r, "creds", 3), 1, 150)), 34),
                    label("end", h),
                ],
                h,
                14,
            ));
            keys.push((side, r));
        }
    }
    let texts = lines_of(&ocr.words(&stack(&lines, spacing))?, h, spacing);
    for (i, key) in keys.iter().enumerate() {
        let text = texts.get(&(i as i64)).cloned().unwrap_or_default();
        let info = rows.get_mut(key).unwrap();
        info.k = field(&text, "kills");
        info.d = field(&text, "deaths");
        info.a = field(&text, "assists");
        info.creds = money(&text);
        info.ult = None;
        info.text = text;
    }
    let pairs: Vec<(Image, Image)> = keys
        .iter()
        .map(|&(side, r)| {
            (fit(&ink(&row_cell(frame, side, r, "ult_have", 3), 1, 150), 34), fit(&ink(&row_cell(frame, side, r, "ult_need", 3), 1, 150), 34))
        })
        .collect();
    let variants: [(&str, &str, &str); 3] = [("ult", "of", "end"), ("points", "needs", "end"), ("charge", "slash", "done")];
    for (first, second, last) in variants {
        let todo: Vec<usize> = (0..keys.len()).filter(|&i| rows[&keys[i]].ult.is_none()).collect();
        if todo.is_empty() {
            break;
        }
        let ls: Vec<Image> = todo
            .iter()
            .map(|&i| line(&[label(first, h), pairs[i].0.clone(), label(second, h), pairs[i].1.clone(), label(last, h)], h, 14))
            .collect();
        let texts = lines_of(&ocr.words(&stack(&ls, spacing))?, h, spacing);
        for (n, &i) in todo.iter().enumerate() {
            let text = texts.get(&(n as i64)).cloned().unwrap_or_default();
            let (have, need) = (field(&text, first), field(&text, second));
            let info = rows.get_mut(&keys[i]).unwrap();
            if let (Some(have), Some(need)) = (have, need) {
                if have <= need && (5..=9).contains(&need) {
                    info.ult = Some((have, need));
                }
            }
            info.ult_text.push(text);
        }
    }
    Ok(rows)
}

// --- the end-of-match summary -------------------------------------------------

pub const SUMMARY_ROW0: i64 = 336;
pub const SUMMARY_ROW_H: i64 = 48;
pub const SUMMARY_ROWS: i64 = 10;
pub const SUMMARY_HEADER: (i64, i64, i64, i64) = (420, 298, 1730, 330);

/// `SUMMARY_COLS[name]`: a column of the end-of-match summary (1080p x).
pub fn summary_col(name: &str) -> (i64, i64) {
    match name {
        "name" => (476, 900),
        "kda" => (900, 1112),
        _ => (1140, 1286),
    }
}

/// "teal" / "red" for the colour of summary row i (None: neither).
pub fn summary_colour(frame: &Frame, i: i64) -> Option<&'static str> {
    let y = SUMMARY_ROW0 + SUMMARY_ROW_H * i;
    let img = frame.crop(600, y + 6, 880, y + SUMMARY_ROW_H - 8);
    let a = img.rgb_pixels();
    let n = (a.len() / 3).max(1) as f64;
    let (mut teal, mut red) = (0usize, 0usize);
    for p in a.chunks_exact(3) {
        let (r, g) = (p[0] as i32, p[1] as i32);
        teal += (g > r + 25 && g > 60) as usize;
        red += (r > g + 25 && r > 60) as usize;
    }
    if teal as f64 / n > 0.6 {
        Some("teal")
    } else if red as f64 / n > 0.6 {
        Some("red")
    } else {
        None
    }
}

/// Is the client's end-of-match SUMMARY scoreboard on screen?
pub fn summary_open(frame: &Frame) -> bool {
    let colours: Vec<Option<&str>> = (0..SUMMARY_ROWS).map(|i| summary_colour(frame, i)).collect();
    if colours.iter().filter(|c| **c == Some("teal")).count() != 5 || colours.iter().filter(|c| **c == Some("red")).count() != 5 {
        return false;
    }
    let head = frame.crop_box(SUMMARY_HEADER);
    let a = head.rgb_pixels();
    let n = (a.len() / 3).max(1) as f64;
    let dark = a.chunks_exact(3).filter(|p| p[0].max(p[1]).max(p[2]) < 90).count();
    dark as f64 / n > 0.7
}

/// `_slash(mask)`: is a glyph's ink a "/"?
pub fn slash(mask: &[bool], w: usize, h: usize) -> bool {
    let pts: Vec<(usize, usize)> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|&(x, y)| mask[y * w + x]).collect();
    if pts.len() < 4 {
        return false;
    }
    let x0 = pts.iter().map(|p| p.0).min().unwrap();
    let x1 = pts.iter().map(|p| p.0).max().unwrap();
    let y0 = pts.iter().map(|p| p.1).min().unwrap();
    let y1 = pts.iter().map(|p| p.1).max().unwrap();
    let (mw, mh) = (x1 - x0 + 1, y1 - y0 + 1);
    if mw < 3 || mh < 6 {
        return false;
    }
    let (qh, qw) = ((mh / 3).max(1), (mw / 3).max(1));
    let at = |x: usize, y: usize| mask[(y0 + y) * w + x0 + x];
    let tl = (0..qh).any(|y| (0..qw).any(|x| at(x, y)));
    let br = (mh - qh..mh).any(|y| (mw - qw..mw).any(|x| at(x, y)));
    !tl && !br
}

/// `_kda_numbers(cell)`: the three numbers of "18 / 11 / 5" as their own images.
pub fn kda_numbers(cell: &Image) -> Option<Vec<Image>> {
    let g = cell.l_pixels();
    let (w, h) = (cell.width, cell.height);
    let mask: Vec<bool> = g.iter().map(|&v| v < 128).collect();
    let xs: Vec<usize> = (0..w).filter(|&x| (0..h).any(|y| mask[y * w + x])).collect();
    if xs.is_empty() {
        return None;
    }
    let mut glyphs = vec![];
    let mut start = xs[0];
    for p in xs.windows(2) {
        if p[1] - p[0] > 1 {
            glyphs.push((start, p[0] + 1));
            start = p[1];
        }
    }
    glyphs.push((start, xs[xs.len() - 1] + 1));
    let mut nums: Vec<Vec<(usize, usize)>> = vec![];
    let mut cur = vec![];
    for (x0, x1) in glyphs {
        let gw = x1 - x0;
        let mut sub = Vec::with_capacity(gw * h);
        for y in 0..h {
            for x in x0..x1 {
                sub.push(mask[y * w + x]);
            }
        }
        if slash(&sub, gw, h) {
            nums.push(std::mem::take(&mut cur));
        } else {
            cur.push((x0, x1));
        }
    }
    nums.push(cur);
    if nums.len() != 3 || nums.iter().any(|n| n.is_empty()) {
        return None;
    }
    Some(nums.iter().map(|n| cell.crop((n[0].0 as i64 - 1).max(0), 0, n[n.len() - 1].1 as i64 + 1, h as i64)).collect())
}

/// `read_summary(frame, ocr, level)`: the SUMMARY screen's rows, best first.
pub fn read_summary(frame: &Frame, ocr: &dyn Ocr, level: u8) -> anyhow::Result<Vec<Map<String, Value>>> {
    static LOOSE: OnceLock<Regex> = OnceLock::new();
    let loose_re = LOOSE.get_or_init(|| Regex::new(r"(\S+)\s*/\s*(\S+)\s*/\s*(\S+)").unwrap());
    let (h, spacing) = ((SUMMARY_ROW_H * 2) as usize, 24usize);
    let mut rows: Vec<Map<String, Value>> = vec![];
    let mut loose: Vec<Option<Image>> = vec![];
    let mut lines = vec![];
    for i in 0..SUMMARY_ROWS {
        let y = SUMMARY_ROW0 + SUMMARY_ROW_H * i;
        let cell = |c: &str, at: u8| {
            let (x0, x1) = summary_col(c);
            ink(&frame.crop(x0, y + 6, x1, y + SUMMARY_ROW_H - 6), 2, at)
        };
        let name = join_words(&sorted_by_x(ocr.words(&cell("name", 200))?));
        let mut row = Map::new();
        row.insert("name".into(), json!(player_name(&name.replace('|', " | ")).trim()));
        row.insert("team".into(), json!(summary_colour(frame, i)));
        rows.push(row);
        let kda = cell("kda", level);
        if let Some(nums) = kda_numbers(&kda) {
            lines.push(line(
                &[
                    label("kills", h),
                    fit(&nums[0], 34),
                    label("deaths", h),
                    fit(&nums[1], 34),
                    label("assists", h),
                    fit(&nums[2], 34),
                    label("first", h),
                    fit(&cell("fb", level), 34),
                    label("end", h),
                ],
                h,
                14,
            ));
            loose.push(None);
        } else {
            lines.push(line(&[label("first", h), fit(&cell("fb", level), 34), label("end", h)], h, 14));
            loose.push(Some(kda));
        }
    }
    let texts = lines_of(&ocr.words(&stack(&lines, spacing))?, h, spacing);
    for (i, row) in rows.iter_mut().enumerate() {
        let text = texts.get(&(i as i64)).cloned().unwrap_or_default();
        for k in ["kills", "deaths", "assists"] {
            row.insert(k.into(), json!(field(&text, k)));
        }
        row.insert("first_bloods".into(), json!(field(&text, "first")));
        if let Some(l) = &loose[i] {
            let t = join_words(&ocr.words(l)?);
            if let Some(m) = loose_re.captures(&t) {
                row.insert("kills".into(), json!(number(&m[1])));
                row.insert("deaths".into(), json!(number(&m[2])));
                row.insert("assists".into(), json!(number(&m[3])));
            }
        }
        for k in ["kills", "deaths", "assists", "first_bloods"] {
            if row[k].as_i64().map(|v| v > 99).unwrap_or(false) {
                row.insert(k.into(), Value::Null);
            }
        }
    }
    Ok(rows)
}

// --- who the observer is spectating -----------------------------------------

pub const SPECTATED_TEXT: (i64, i64, i64, i64) = (440, 940, 1000, 1004);
pub const SPECTATED_CARD: (i64, i64, i64, i64) = (112, 812, 480, 860);
pub const SPECTATED_PORTRAIT: (i64, i64, i64, i64) = (30, 795, 111, 876);

/// `spectated_text(frame, ocr)`: the text where the spectated player's name shows, or "".
pub fn spectated_text(frame: &Frame, ocr: &dyn Ocr) -> anyhow::Result<String> {
    let mut seen: Vec<String> = vec![];
    for (bx, levels) in [(SPECTATED_CARD, [200u8, 160]), (SPECTATED_TEXT, [150, 185])] {
        let crop = frame.crop_box(bx);
        for level in levels {
            let text = join_words(&sorted_by_x(ocr.words(&ink(&crop, 2, level))?));
            if !text.is_empty() && !seen.contains(&text) {
                seen.push(text);
            }
        }
    }
    Ok(seen.join(" / "))
}

/// `spectated_agent(frame)`: (agent, "attackers" / "defenders") from the
/// spectated player's card, or None.
pub fn spectated_agent(frame: &Frame) -> Option<(String, &'static str)> {
    let card = frame.crop_box(SPECTATED_PORTRAIT);
    let (cw, ch) = (card.width, card.height);
    let px = card.rgb_pixels();
    let mut corner = Vec::with_capacity(108);
    for y in 2..8.min(ch) {
        for x in 2..8.min(cw) {
            corner.extend_from_slice(&px[(y * cw + x) * 3..(y * cw + x) * 3 + 3]);
        }
    }
    let [r, g, _] = channel_means_f32(&corner);
    let side = if r > 150.0 && r - g > 60.0 {
        "attackers"
    } else if g > 120.0 && g - r > 40.0 {
        "defenders"
    } else {
        return None;
    };
    let (names, bank) = refs::bust_bank();
    let bank = bank.as_ref()?;
    let origins: Vec<(i64, i64)> = vec![(0, 0), (1, 0), (0, 1), (1, 1)];
    let win = scc_vision::windows_from_image(&px[..], ch, cw, 3, &origins, 80, 80).ok()?;
    let (scores, _) = scc_vision::ncc_many(&bank.as_bank(), &win.as_windows()).ok()?;
    let mut best: (f64, Option<&String>) = (0.0, None);
    let mut second = 0.0;
    for (i, agent) in names.iter().enumerate() {
        let score = scores[i * 4..i * 4 + 4].iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        if score > best.0 {
            second = best.0;
            best = (score, Some(agent));
        } else if score > second {
            second = score;
        }
    }
    match best.1 {
        Some(a) if best.0 >= 0.6 && best.0 - second >= 0.1 => Some((a.clone(), side)),
        _ => None,
    }
}

// --- putting it together ----------------------------------------------------

/// `seat_rows(frame, side, top_agents, known_agents)`: ({row: seat}, {row: agent}).
pub fn seat_rows(frame: &Frame, side: Side, top_agents: &Agents, known_agents: &Agents) -> (BTreeMap<i64, i64>, BTreeMap<i64, Option<String>>) {
    let board = board_of(frame);
    let seats = board.seats(side);
    let team: Vec<String> = known_agents.iter().filter(|((t, s), _)| *t == side && seats.contains(s)).map(|(_, a)| a.clone()).collect();
    let distinct: std::collections::BTreeSet<&String> = team.iter().collect();
    let restrict = if distinct.len() == seats.len() { Some(team.as_slice()) } else { None };
    let mut row_agents: BTreeMap<i64, Option<String>> = BTreeMap::new();
    for r in 0..board.rows {
        let best = identify_agent(&row_cell(frame, side, r, "portrait", 0), &[32, 34, 36], 3, restrict, Some("row"));
        row_agents.insert(r, if clear_match(&best) { Some(best[0].1.clone()) } else { None });
    }
    let mut free: Vec<i64> = seats.to_vec();
    let mut assign: BTreeMap<i64, i64> = BTreeMap::new();
    let mut seats_of: Vec<(Option<String>, Vec<i64>)> = vec![];
    for &s in seats {
        let a = top_agents.get(&(side, s)).cloned();
        match seats_of.iter_mut().find(|(k, _)| *k == a) {
            Some((_, v)) => v.push(s),
            None => seats_of.push((a, vec![s])),
        }
    }
    for (r, agent) in &row_agents {
        let matches: Vec<i64> = match agent {
            Some(_) => seats_of.iter().find(|(k, _)| k == agent).map(|(_, v)| v.iter().copied().filter(|s| free.contains(s)).collect()).unwrap_or_default(),
            None => vec![],
        };
        if matches.len() == 1 && row_agents.values().filter(|v| *v == agent).count() == 1 {
            assign.insert(*r, matches[0]);
            free.retain(|&s| s != matches[0]);
        }
    }
    let left_rows: Vec<i64> = (0..board.rows).filter(|r| !assign.contains_key(r)).collect();
    if left_rows.len() == 1 && free.len() == 1 {
        assign.insert(left_rows[0], free[0]);
    }
    (assign, row_agents)
}

/// `read_name(frame, side, row, ocr)`: one row's name, read carefully at three contrasts.
pub fn read_name(frame: &Frame, side: Side, row: i64, ocr: &dyn Ocr) -> anyhow::Result<String> {
    let (x0, x1) = col("name");
    let y0 = row_top(frame, side) + ROW_H * row;
    let crop = frame.crop(x0, y0 + 2, x1, y0 + ROW_H - 2);
    let mut seen: Vec<(String, usize)> = vec![];
    for level in [150u8, 120, 185] {
        let text = player_name(&join_words(&sorted_by_x(ocr.words(&ink(&crop, 3, level))?)));
        if text.chars().count() >= 2 {
            match seen.iter_mut().find(|(t, _)| *t == text) {
                Some((_, n)) => *n += 1,
                None => seen.push((text, 1)),
            }
        }
    }
    // (max(): the first of the best (count, length))
    let mut best: Option<&(String, usize)> = None;
    for s in &seen {
        if best.map(|b| (s.1, s.0.chars().count()) > (b.1, b.0.chars().count())).unwrap_or(true) {
            best = Some(s);
        }
    }
    Ok(best.map(|b| b.0.clone()).unwrap_or_default())
}

fn obj(v: &mut Value) -> &mut Map<String, Value> {
    v.as_object_mut().expect("object")
}

/// `read_frame(image, ocr, known_agents, bank)`: everything readable in one
/// frame, as an update for the HUD's game state (the same JSON, key for key,
/// as the Python reader's).
pub fn read_frame(frame: &Frame, ocr: Option<&dyn Ocr>, known_agents: &Agents, bank: Option<&GlyphBank>) -> anyhow::Result<Value> {
    let mut players: Vec<Value> = vec![];
    let mut top_agents: Agents = BTreeMap::new();
    let mut seen: Vec<Value> = vec![];
    for side in Side::BOTH {
        for slot in 1..=5 {
            let (alive, health) = health_bar(frame, side, slot);
            let spike = alive && carries_spike(frame, side, slot);
            let mut p = json!({"team": side.as_str(), "slot": slot, "alive": alive, "health": health, "spike": spike});
            let mut agent = known_agents.get(&(side, slot)).cloned();
            if alive {
                let portrait = top_portrait(frame, side, slot);
                if let Some(a) = &agent {
                    if identify_agent(&portrait, &[40, 42], 3, Some(std::slice::from_ref(a)), Some("top"))[0].0 < 0.5 {
                        agent = None;
                    }
                }
                if let Some(a) = &agent {
                    seen.push(json!([side.as_str(), slot, a]));
                } else {
                    let best = identify_agent(&portrait, &[40, 42], 3, None, Some("top"));
                    if clear_match(&best) {
                        agent = Some(best[0].1.clone());
                        seen.push(json!([side.as_str(), slot, best[0].1]));
                    }
                }
            }
            if let Some(a) = agent {
                obj(&mut p).insert("agent".into(), json!(a));
                top_agents.insert((side, slot), a);
            }
            players.push(p);
        }
    }
    let mut m = Map::new();
    let side = attacking_side(frame);
    if let Some(s) = side {
        m.insert("attackers".into(), json!(s.as_str()));
        m.insert("phase".into(), json!(if buy_phase(frame) { "buy" } else { "combat" }));
        m.insert("timeout".into(), read_timeout(frame, ocr).unwrap_or(Value::Null));
    }
    let planted = spike_planted(frame);
    m.insert("spike".into(), if planted { json!({"state": "planted"}) } else { json!({}) });
    let carrier = players.iter().find(|p| p["spike"] == json!(true)).map(|p| json!([p["team"], p["slot"]]));
    if !planted {
        m.insert("spike".into(), json!({"state": if carrier.is_some() { "carried" } else { "" }, "carrier": carrier}));
    }
    if let Some(ocr) = ocr {
        let l = read_score_line(frame, ocr)?;
        if let (Some(a), Some(b)) = (l.get("left").and_then(Value::as_i64), l.get("right").and_then(Value::as_i64)) {
            m.insert("score".into(), json!({"left": a, "right": b}));
            m.insert("round".into(), json!(a + b + 1));
        }
        if let Some(t) = l.get("timer") {
            m.insert("timer".into(), t.clone());
        }
    }
    if let (Some(bank), Some(_)) = (bank, side) {
        let mut shape: Vec<Option<i64>> = vec![];
        for s in Side::BOTH {
            let cell = frame.crop_box(score_box(s));
            if ocr.is_some() {
                let read = m.get("score").and_then(|v| v.get(s.as_str())).and_then(Value::as_i64);
                bank.offer("score", s.as_str(), &cell, read, 170);
            }
            shape.push(bank.read("score", &cell, 170));
        }
        if let (Some(l), Some(r)) = (shape[0], shape[1]) {
            if l.max(r) <= 30 {
                m.insert("score_shape".into(), json!({"left": l, "right": r}));
            }
        }
    }
    let covered = m.get("timeout").map(crate::truthy).unwrap_or(false);
    let open = scoreboard_open(frame);
    if open && covered {
        m.insert("scoreboard_open".into(), json!(true));
    } else if open {
        let board = match ocr {
            Some(o) => read_scoreboard(frame, o)?,
            None => BTreeMap::new(),
        };
        for side in Side::BOTH {
            let (assign, row_agents) = seat_rows(frame, side, &top_agents, known_agents);
            for (r, slot) in assign {
                let idx = players.iter().position(|p| p["team"] == side.as_str() && p["slot"] == slot).unwrap();
                let p = obj(&mut players[idx]);
                if let Some(Some(a)) = row_agents.get(&r) {
                    p.insert("agent".into(), json!(a));
                }
                let cell = weapon_cell(frame, side, r);
                let (weapon, score) = match &cell {
                    Some(c) => identify_weapon(c),
                    None => (None, 0.0),
                };
                if weapon.is_some() && score >= 0.55 {
                    p.insert("weapon".into(), json!(weapon));
                } else if cell.is_none() {
                    p.insert("weapon".into(), json!(""));
                }
                if let Some((pts, regen)) = shield_reading(&row_cell(frame, side, r, "shield", 4)) {
                    p.insert("shield".into(), json!(pts));
                    p.insert("regen_shield".into(), json!(regen));
                }
                let info = board.get(&(side, r)).cloned().unwrap_or_default();
                if !info.name.is_empty() {
                    p.insert("name".into(), json!(info.name));
                }
                if ult_ready(&row_cell(frame, side, r, "ult", 3)) {
                    p.insert("ult_ready".into(), json!(true));
                    let agent = p.get("agent").and_then(Value::as_str).unwrap_or("").to_string();
                    if let Some(need) = crate::game::ult_max(&crate::game::agent_name(&agent)) {
                        p.insert("ult_points".into(), json!(need));
                        p.insert("ult_max".into(), json!(need));
                    }
                } else if let Some((have, need)) = info.ult {
                    p.insert("ult_points".into(), json!(have));
                    p.insert("ult_max".into(), json!(need));
                }
                for (v, f) in [(info.k, "kills"), (info.d, "deaths"), (info.a, "assists"), (info.creds, "credits")] {
                    if let Some(v) = v {
                        p.insert(f.into(), json!(v));
                    }
                }
                if let Some(bank) = bank {
                    let mut kda = vec![];
                    for (key, v) in [("k", info.k), ("d", info.d), ("a", info.a)] {
                        let cell = row_cell(frame, side, r, key, 3);
                        bank.offer("kda", &format!("{}|{r}|{key}", side.as_str()), &cell, v, 150);
                        kda.push(bank.read("kda", &cell, 150));
                    }
                    if kda.iter().all(Option::is_some) {
                        p.insert("kda_shape".into(), json!(kda));
                    }
                }
            }
        }
        m.insert("scoreboard_open".into(), json!(true));
        if frame.board() == Some(BOARD5) {
            let history = round_history(frame);
            if !history.is_empty() {
                m.insert("rounds".into(), Value::Array(history));
            }
        }
    }
    let mut update = Map::new();
    update.insert("source".into(), json!("screen"));
    update.insert("match".into(), Value::Object(m));
    update.insert("players".into(), Value::Array(players));
    update.insert("seen_agents".into(), Value::Array(seen));
    Ok(Value::Object(update))
}

/// `_drop_shadow_fields(update)`: the digit shapes' readings taken out.
pub fn drop_shadow_fields(update: &mut Value) {
    if let Some(m) = update.get_mut("match").and_then(Value::as_object_mut) {
        m.shift_remove("score_shape");
    }
    if let Some(ps) = update.get_mut("players").and_then(Value::as_array_mut) {
        for p in ps {
            if let Some(p) = p.as_object_mut() {
                p.shift_remove("kda_shape");
            }
        }
    }
}
