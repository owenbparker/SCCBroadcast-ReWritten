//! The VALORANT screen reader, a library: everything in
//! apps/valhud/valhud/ that reads the game's picture, ported module by module
//! (each module's header names the Python it ports). The VALORANT HUD
//! server is built on it; it has no HTTP, config or overlay code of its own.
//!
//! # Modules (Python -> Rust)
//!
//! | Python | Rust |
//! |---|---|
//! | `reader.read_frame` and every sub-read (top bar, health bars, spike, Tab scoreboard, shields, ults, credits, weapons, round history, timeouts, clock, observed player card, end-of-match summary), `Frame` / `RegionFrame` | [`reader`] |
//! | `reader`'s "capturing the game window" section (`PICK`, `game_windows`, `_find_window`, `capture_valorant`, black checks) | [`capture`] |
//! | `reader.ScreenReader`, `SelectTracker`, `NameKeeper`, `ReadingHealth`, `BuyBanner`, `_similar`, `_name_key`, `_close_names` | [`screenreader`] |
//! | `reader.WindowsOcr` | [`ocr`] |
//! | `reader`'s reference pictures (`_agent_icon`, `_agent_refs`, `identify_agent`, weapons, win types, shield / ult / timeout templates) | [`refs`] |
//! | `selectreader.py` | [`selectreader`] |
//! | `killfeed.py` (`find_bars`, `read`, `LiveKda`) | [`killfeed`] |
//! | `glyphbank.py`, `steady.py`, `timeouts.py`, `tracker.py`, `recorder.py` | [`glyphbank`], [`steady`], [`timeouts`], [`tracker`], [`recorder`] |
//! | `game.py`'s tables the reader uses (agents, weapons) | [`game`] |
//! | Pillow / numpy / difflib arithmetic the readings depend on | [`pil`], [`np`], [`difflib`] |
//!
//! # Using it
//!
//! One frame: [`reader::read_frame`]`(&Frame::new(image), Some(&ocr), &known_agents, Some(&bank))`
//! gives the update the Python's `read_frame(image, ocr, agents, bank)`
//! gives (the same JSON, key for key). Text recognition is anything
//! implementing [`ocr::Ocr`]: [`ocr::WindowsOcr`] on Windows (Windows.Media.Ocr
//! through crates/scc-ocr), recorded answers in tests.
//!
//! The live reader: [`screenreader::ScreenReader::new`]`(send, data_dir)`
//! with the HUD's `send(update) -> reply` ([`screenreader::SendFn`]), then
//! [`set_enabled`](screenreader::ScreenReader::set_enabled)`(true)` (the
//! full read twice a second and the fast health-bar loop ten times a
//! second, on their own threads) and, on an observer PC,
//! [`set_spectate`](screenreader::ScreenReader::set_spectate)`(true)` (who's
//! spectated, 4-10 times a second). [`info`](screenreader::ScreenReader::info)
//! is the Python's `info()` for the HUD's status;
//! [`scan_names`](screenreader::ScreenReader::scan_names),
//! [`save_frame`](screenreader::ScreenReader::save_frame) and the
//! `recorder` field (a [`recorder::MatchRecorder`]) are as in the Python.
//! Which window is read: [`capture::set_pick`] (the config's "capture"),
//! [`capture::game_windows`] for the picker.
//!
//! Each loop's body is also a method ([`look`](screenreader::ScreenReader::look),
//! [`alive_look`](screenreader::ScreenReader::alive_look),
//! [`spectate_look`](screenreader::ScreenReader::spectate_look)) and
//! [`capture::set_source`] stands in for the game window, so recordings run
//! through the reader's own loops (the parity harness, tests); [`set_clock`]
//! sets the readers' clock on a thread.
//!
//! # Checked against the Python
//!
//! `tools/parity_dump.py` (Python) and `examples/parity.rs` (Rust) read the
//! same frames with the same synthetic text-recognition answers (stored by
//! picture bytes, so a picture the Rust reader builds differently is a
//! failure itself) and require identical readings: every fixture frame on
//! its own (every sub-read), and whole recordings
//! (`tools/make_recordings.py`) through `read_frame` in sequence and
//! through the whole `ScreenReader` (the full read, the fast loop and the
//! observer loop in lock step, every update sent compared).
//!
//! Windows-only parts (window list, screen copy, Windows Graphics Capture,
//! PrintWindow, DPI, OCR) are behind `cfg(windows)` with stubs elsewhere,
//! where the reader says it's unavailable, as the Python does.

// (some types mirror the Python's tuples; some loops index as the Python does)
#![allow(clippy::type_complexity, clippy::needless_range_loop)]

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
