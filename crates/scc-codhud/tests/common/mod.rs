//! What the tests share: the drawn stand-in for the game (demo.DemoGame,
//! which only the Python tests use: its boxes in the real HUD's colours and
//! places, without its text and noise, which no detector reads) and the
//! folders.
#![allow(dead_code)]

use scc_codhud::config::Dirs;
use scc_valreader::pil::Image;
use std::path::PathBuf;

pub const ROW_BG: [u8; 3] = [0x14, 0x15, 0x1B];
pub const STRIP: [u8; 3] = [0x23, 0x25, 0x2D];
pub const HEADER: [u8; 3] = [0x33, 0x35, 0x40];
pub const LINE: [u8; 3] = [0x23, 0x25, 0x2D];
pub const LEFT_RED: [u8; 3] = [0xA3, 0x0A, 0x27];
pub const OBJECTIVE: [u8; 3] = [0xC8, 0x24, 0x3C];

pub fn web() -> PathBuf {
    Dirs::default_dirs().web
}

pub fn fixtures() -> PathBuf {
    web().parent().unwrap().join("tests").join("fixtures")
}

/// PIL's `rectangle((x0, y0, x1, y1))`: both corners included.
pub fn rect(img: &mut Image, x0: usize, y0: usize, x1: usize, y1: usize, c: [u8; 3]) {
    let w = img.width;
    for y in y0..=y1.min(img.height - 1) {
        for x in x0..=x1.min(w - 1) {
            let i = (y * w + x) * 3;
            img.data[i..i + 3].copy_from_slice(&c);
        }
    }
}

/// A moment of the demo match (`DemoGame.moment(5)` with changes).
pub struct Moment {
    pub hud: &'static str,
    pub spectated: i64,
    pub dead: Vec<usize>,
    pub objective: Vec<usize>,
}

impl Default for Moment {
    fn default() -> Moment {
        // DemoGame(seed 7).moment(5): spectated (5 // 4) % 8 = 1
        Moment { hud: "on", spectated: 1, dead: vec![], objective: vec![0, 4] }
    }
}

/// `DemoGame.draw(m)`.
pub fn draw(m: &Moment) -> Image {
    let mut img = Image::new_rgb(1920, 1080, [150, 170, 190]);
    rect(&mut img, 0, 560, 1919, 1079, [118, 84, 60]);
    rect(&mut img, 960, 260, 1500, 700, [196, 196, 190]);
    rect(&mut img, 300, 420, 900, 520, [160, 168, 172]);
    if m.hud == "off" {
        return img;
    }
    rect(&mut img, 723, 20, 1196, 198, ROW_BG);
    rect(&mut img, 736, 62, 800, 142, [150, 20, 30]);
    rect(&mut img, 1120, 62, 1184, 142, [170, 20, 30]);
    rect(&mut img, 905, 50, 1015, 100, STRIP);
    if m.hud == "on" {
        for (side, x0) in [(0usize, 43usize), (1, 1267)] {
            let x1 = x0 + 610;
            rect(&mut img, x0, 17, x1, 67, if side == 1 { [244, 244, 244] } else { ROW_BG });
            rect(&mut img, x0, 68, x1, 96, HEADER);
            for row in 0..4 {
                let i = side * 4 + row;
                let y0 = 97 + row * 32;
                rect(&mut img, x0, y0, x1, y0 + 31, ROW_BG);
                rect(&mut img, x0, y0 + 31, x1, y0 + 31, LINE);
                if m.spectated == i as i64 {
                    rect(&mut img, x0 + 37, y0, x1, y0 + 31, if side == 1 { [250, 250, 250] } else { LEFT_RED });
                }
                rect(&mut img, x0 + 36, y0, x0 + 36, y0 + 31, LINE);
                rect(&mut img, x0 + 410, y0, x0 + 410, y0 + 31, LINE);
                let (cx, cy) = (x0 + 18, y0 + 16);
                if m.dead.contains(&i) {
                    rect(&mut img, cx - 10, cy - 11, cx + 10, cy + 7, [255, 255, 255]);
                } else if m.objective.contains(&i) {
                    rect(&mut img, cx - 11, cy - 11, cx + 11, cy + 11, OBJECTIVE);
                }
            }
        }
    }
    img
}

pub fn demo_frame() -> Image {
    draw(&Moment::default())
}
