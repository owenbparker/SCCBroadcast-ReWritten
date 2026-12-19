//! Ported from apps/valhud/tests/test_game_window.py: which window the
//! reader reads (FindWindowTests, KeptWindowTests). The Windows-only tests
//! (RealPixelsTests, AreaGrabTests) need a Windows PC; WindowsApiTests is
//! the HUD server's (/api/reader/windows).
use parking_lot::Mutex;
use scc_valreader::capture::{self, find_window_with, forget_window, set_pick, GameWindow};
use serde_json::json;
use std::cell::{Cell, RefCell};

/// The window kept and the pick are the process's: one test at a time.
static ONE: Mutex<()> = Mutex::new(());

fn win(title: &str, exe: &str, w: i64, h: i64, screen: usize) -> GameWindow {
    GameWindow {
        hwnd: (title.len() * 31 + exe.len() * 7 + w as usize) as isize,
        title: title.into(),
        exe: exe.into(),
        width: w,
        height: h,
        x: 0,
        y: 0,
        screen,
        minimised: false,
        valorant: capture::is_valorant(exe, title),
    }
}

const VAL: &str = "VALORANT-Win64-Shipping.exe";

fn find(wins: &[GameWindow]) -> Result<GameWindow, String> {
    let list = || wins.to_vec();
    find_window_with(&list, &|w| Some(w.clone()))
}

fn fresh() -> parking_lot::MutexGuard<'static, ()> {
    let g = ONE.lock();
    set_pick(&json!({}));
    forget_window();
    g
}

#[test]
fn finds_valorant_by_its_program_on_any_screen() {
    let _g = fresh();
    let found = find(&[win("Google Chrome", "chrome.exe", 2560, 1440, 1), win("VALORANT  ", VAL, 3840, 2160, 3)]).unwrap();
    assert_eq!(found.screen, 3);
}

#[test]
fn biggest_valorant_window_beats_a_small_helper() {
    let _g = fresh();
    assert_eq!(find(&[win("VALORANT", VAL, 300, 200, 1), win("VALORANT", VAL, 3840, 2160, 3)]).unwrap().width, 3840);
}

#[test]
fn not_found_says_where_to_pick_it() {
    let _g = fresh();
    let reason = find(&[win("Google Chrome", "chrome.exe", 1920, 1080, 1)]).unwrap_err();
    assert!(reason.contains("Game window"));
}

#[test]
fn picked_window_is_read_even_if_not_valorant() {
    let _g = fresh();
    set_pick(&json!({"title": "Observer feed", "exe": "obs64.exe"}));
    let got = find(&[win("VALORANT", VAL, 1920, 1080, 1), win("Observer feed", "obs64.exe", 1920, 1080, 2)]);
    set_pick(&json!({}));
    assert_eq!(got.unwrap().exe, "obs64.exe");
}

#[test]
fn picked_window_closed_says_so() {
    let _g = fresh();
    set_pick(&json!({"title": "Observer feed", "exe": "obs64.exe"}));
    let got = find(&[win("VALORANT", VAL, 1920, 1080, 1)]);
    set_pick(&json!({}));
    assert!(got.unwrap_err().contains("Observer feed"));
}

#[test]
fn pick_survives_a_changed_title_tail() {
    let _g = fresh();
    set_pick(&json!({"title": "VALORANT", "exe": "other.exe"}));
    let got = find(&[win("VALORANT - spectating", VAL, 1920, 1080, 1)]);
    set_pick(&json!({}));
    assert!(got.is_ok());
}

#[test]
fn kept_looks_once_then_checks() {
    let _g = fresh();
    let looks = Cell::new(0);
    let list = || {
        looks.set(looks.get() + 1);
        vec![win("VALORANT", VAL, 1920, 1080, 1)]
    };
    let mut found = None;
    for _ in 0..5 {
        found = Some(find_window_with(&list, &|w| Some(GameWindow { x: 5, ..w.clone() })).unwrap());
    }
    assert_eq!(looks.get(), 1);
    assert_eq!(found.unwrap().x, 5);
}

#[test]
fn kept_looks_again_when_gone_or_another_is_picked() {
    let _g = fresh();
    let looks = Cell::new(0);
    let list = || {
        looks.set(looks.get() + 1);
        vec![win("VALORANT", VAL, 1920, 1080, 1), win("OBS", "obs64.exe", 1920, 1080, 1)]
    };
    let closed = |_: &GameWindow| None; // (closed)
    let _ = find_window_with(&list, &closed);
    let _ = find_window_with(&list, &closed);
    assert_eq!(looks.get(), 2);
    set_pick(&json!({"title": "OBS", "exe": "obs64.exe"}));
    let got = find_window_with(&list, &|w| Some(w.clone()));
    set_pick(&json!({}));
    assert_eq!(got.unwrap().exe, "obs64.exe");
    assert_eq!(looks.get(), 3);
}

#[test]
fn kept_not_open_is_kept_for_a_moment_too() {
    let _g = fresh();
    let looks = RefCell::new(0);
    let list = || {
        *looks.borrow_mut() += 1;
        vec![]
    };
    let mut reason = String::new();
    for _ in 0..3 {
        reason = find_window_with(&list, &|w| Some(w.clone())).unwrap_err();
    }
    assert!(reason.contains("not found"));
    assert_eq!(*looks.borrow(), 1);
}
