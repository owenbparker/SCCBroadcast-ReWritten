//! Port of apps/r6hud/r6hud/names.py: Windows' own text recognition
//! (Windows.Media.Ocr, through `scc_valreader::ocr`) and the helpers for
//! reading text off the game's picture and comparing players' in-game names.
//!
//! The text can be light on dark or dark on light, so each box is turned
//! into black text on white by how far each pixel is from the box's own
//! background colour, then enlarged: what Windows reads best.
//!
//! The module is the CoD HUD's names.py without its name reader (the same
//! functions, line for line), so these are `scc_codhud::names`'s:
//! `WindowsOcr` (`make_ocr`), `ink`, `clean_name`, `read_cell`, `key`,
//! `same_player`, `best_match`.

pub use scc_codhud::names::{best_match, clean_name, ink, ink3, joined, key, make_ocr, ratio, read_cell, same_player, OcrRef};
