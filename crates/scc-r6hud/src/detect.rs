//! Port of apps/r6hud/r6hud/detect.py: small helpers for the game's picture
//! (a 1920x1080 RGB picture): colours, pixels and boxes. The functions are
//! the CoD HUD's detect.py ones (`hex_rgb`, `hex_list`, `rgb_hex`, `pixel`,
//! `matches`, `crop`), so these are `scc_codhud::detect`'s.

pub use scc_codhud::detect::{crop, crop_box, hex_list, hex_rgb, matches, pixel, rgb_hex, Rgb};
