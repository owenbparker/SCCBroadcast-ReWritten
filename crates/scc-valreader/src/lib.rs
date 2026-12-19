//! The VALORANT screen reader, a library: everything in
//! apps/valhud/valhud/ that reads the game's picture, ported module by module
//! (see each module's header). The VALORANT HUD server is built on it.
//!
//! - [`reader`]: `read_frame` and every sub-read (top bar, Tab scoreboard,
//!   timeouts, round history, observed player card, post-game summary).
//! - [`selectreader`]: agent select.
//! - [`killfeed`]: the kill feed and live K/D/A.
//! - [`refs`]: the pictures compared against (agent icons, weapons, ...).
//! - [`ocr`]: text recognition (Windows) behind the [`ocr::Ocr`] trait.
//! - [`glyphbank`], [`steady`], [`timeouts`], [`tracker`], [`recorder`],
//!   [`game`]: the reader's helpers.
//! - [`pil`], [`np`], [`difflib`]: the exact Pillow / numpy / difflib
//!   arithmetic the readings depend on.

pub mod capture;
pub mod difflib;
pub mod game;
pub mod glyphbank;
pub mod killfeed;
pub mod np;
pub mod ocr;
pub mod pil;
pub mod reader;
pub mod recorder;
pub mod refs;
pub mod screenreader;
pub mod selectreader;
pub mod steady;
pub mod timeouts;
pub mod tracker;

use std::sync::Arc;

/// The reader's log (the VALORANT HUD's, `valhud.log`).
pub fn log() -> Arc<scc_core::log::Log> {
    scc_core::log::get("valhud")
}

/// How long each part of reading takes (`perf.timers("val.reader")`).
pub fn times() -> Arc<scc_shared::perf::Timers> {
    scc_shared::perf::timers("val.reader")
}

/// Python's `bool(x)`.
pub fn truthy(v: &serde_json::Value) -> bool {
    scc_core::pyjson::truthy(v)
}

thread_local! {
    static CLOCK: std::cell::Cell<Option<f64>> = const { std::cell::Cell::new(None) };
}

/// The readers' clock (`time.time()`): the wall clock, or the one a test or
/// the parity harness set on this thread with [`set_clock`].
pub fn now() -> f64 {
    CLOCK.with(|c| c.get()).unwrap_or_else(scc_core::util::now)
}

/// Sets (Some) or clears (None) this thread's clock for [`now`] (tests,
/// replays and the parity harness: the rate limits by time follow it).
pub fn set_clock(t: Option<f64>) {
    CLOCK.with(|c| c.set(t));
}
