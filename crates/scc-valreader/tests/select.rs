//! Ported from apps/valhud/tests/test_steady_cams_select.py (Steady,
//! ObservedKeeper, agent select names and locks) and test_agentselect.py
//! (the agent select screen, SelectTracker, the loading screen, the
//! spectated card, moved cards). The HUD app's tests in those files
//! (cams.match_players, HudApp.ingest, AgentSelect, game.merge /
//! observed_by_agent, the server) are the HUD server's. The Python tests'
//! mock.patch of selectreader.locked_count / read_name is
//! selectreader::set_test_hooks here.
mod common;
use common::*;
use parking_lot::Mutex;
use scc_valreader::ocr::{Ocr, Word};
use scc_valreader::pil::{Filter, Image};
use scc_valreader::reader::{self, Frame};
use scc_valreader::screenreader::{SelectTracker, SendFn};
use scc_valreader::selectreader::{self, set_test_hooks, snap_name, Layout, Names, TestHooks};
use scc_valreader::steady::{ObservedKeeper, Steady};
use serde_json::{json, Value};
use std::sync::Arc;

fn sel(name: &str) -> Image {
    fixture(&format!("agent_select/{name}.webp"))
}

fn read(img: Image) -> Option<Value> {
    selectreader::read(&Frame::new(img), None, &mut Names::default(), None, &[]).unwrap()
}

fn cards(r: &Value) -> std::collections::BTreeMap<(String, i64), (String, bool)> {
    r["players"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| ((p["team"].as_str().unwrap().to_string(), p["slot"].as_i64().unwrap()), (p["agent"].as_str().unwrap_or("").to_string(), p["locked"] == true)))
        .collect()
}

fn k(t: &str, s: i64) -> (String, i64) {
    (t.into(), s)
}

fn c(a: &str, l: bool) -> (String, bool) {
    (a.into(), l)
}

/// A SelectTracker whose sends are kept.
fn tracker() -> (SelectTracker, Arc<Mutex<Vec<Value>>>) {
    let sent: Arc<Mutex<Vec<Value>>> = Arc::default();
    let s2 = sent.clone();
    let send: SendFn = Arc::new(move |u| {
        s2.lock().push(u);
        Ok(Value::Null)
    });
    (SelectTracker::new(send), sent)
}

fn check(t: &SelectTracker, img: Image) -> bool {
    t.check(&Frame::new(img), None).unwrap()
}

// --- test_steady_cams_select.py ---------------------------------------------

#[test]
fn steady_new_card_needs_two_looks_gone_needs_a_moment() {
    let mut s: Steady<(&str, &str)> = Steady::new(2, 0.8);
    let (jett, sage) = (("Jett", "attackers"), ("Sage", "attackers"));
    assert_eq!(s.see(Some(jett), Some(0.0)), Some(jett)); // from nothing: at once
    assert_eq!(s.see(Some(sage), Some(0.1)), Some(jett)); // one look: not yet
    assert_eq!(s.see(Some(jett), Some(0.2)), Some(jett));
    assert_eq!(s.see(Some(sage), Some(0.3)), Some(jett));
    assert_eq!(s.see(Some(sage), Some(0.4)), Some(sage)); // twice running
    // The card missed for a few looks (a flash over it): kept.
    for t in [0.5, 0.6, 0.7, 1.0] {
        assert_eq!(s.see(None, Some(t)), Some(sage));
    }
    assert_eq!(s.see(Some(sage), Some(1.1)), Some(sage));
    // Gone for good (free cam).
    s.see(None, Some(2.0));
    assert_eq!(s.see(None, Some(2.5)), Some(sage));
    assert_eq!(s.see(None, Some(2.9)), None);
}

#[test]
fn observed_keeper_holds_through_a_reading_that_places_nobody() {
    let mut kp = ObservedKeeper::new();
    let a = || Some(("left".to_string(), 1));
    let b = || Some(("right".to_string(), 3));
    let ja = Some(json!({"team": "left", "slot": 1}));
    let jb = Some(json!({"team": "right", "slot": 3}));
    assert_eq!(kp.see(a(), false, 10.0, Some(10.0), 3.0), ja);
    assert_eq!(kp.see(None, false, 10.5, Some(10.5), 3.0), ja); // read, but matched nobody: held
    assert_eq!(kp.see(None, false, 11.5, Some(11.5), 3.0), ja);
    assert_eq!(kp.see(None, false, 12.5, Some(12.5), 3.0), None); // still nobody after HOLD
    assert_eq!(kp.see(b(), false, 13.0, Some(13.0), 3.0), jb); // a straight cut to another
    assert_eq!(kp.see(None, true, 13.1, Some(13.1), 3.0), None); // free cam: gone at once
    assert_eq!(kp.see(a(), false, 14.0, Some(14.0), 3.0), ja);
    assert_eq!(kp.see(a(), false, 14.0, Some(17.5), 3.0), None); // readings stopped coming
}

#[test]
fn snap_names() {
    let known: Vec<String> = ["Juwan", "snappypikachu", "HelicoptaMonkey", "Bolt", "Boltz"].iter().map(|s| s.to_string()).collect();
    assert_eq!(snap_name("juwan", &known).as_deref(), Some("Juwan"));
    assert_eq!(snap_name("Juw", &known).as_deref(), Some("Juwan")); // cut short
    assert_eq!(snap_name("snappypikachL", &known).as_deref(), Some("snappypikachu"));
    assert_eq!(snap_name("HelicoptaMonl<ey", &known).as_deref(), Some("HelicoptaMonkey"));
    assert_eq!(snap_name("Bol", &known), None); // two names start so
    assert_eq!(snap_name("Someone", &known), None);
    assert_eq!(snap_name("Juw", &[]), None);
}

/// The Python's FakeOcr([]): says nothing (read_name is hooked anyway).
struct Silent;
impl Ocr for Silent {
    fn words(&self, _: &Image) -> anyhow::Result<Vec<Word>> {
        Ok(vec![])
    }
}

#[test]
fn known_name_counts_on_the_first_read() {
    let frame = Frame::new(sel("mixed_38"));
    set_test_hooks(TestHooks {
        read_name: Some(Box::new(|side, row| if (side, row) == ("defenders", 2) { "Kirimitos".into() } else { String::new() })),
        ..Default::default()
    });
    let known: Vec<String> = vec!["KirimitosaOBS".into(), "mimiQ".into()];
    let r = selectreader::read(&frame, Some(&Silent), &mut Names::default(), None, &known).unwrap().unwrap();
    let p = r["players"].as_array().unwrap().iter().find(|p| p["team"] == "defenders" && p["slot"] == 3).unwrap();
    assert_eq!(p["name"], "KirimitosaOBS");
    // Without the known names, one read isn't enough.
    set_test_hooks(TestHooks { read_name: Some(Box::new(|_, _| "Kirimitos".into())), ..Default::default() });
    let r = selectreader::read(&frame, Some(&Silent), &mut Names::default(), None, &[]).unwrap().unwrap();
    set_test_hooks(TestHooks::default());
    assert!(r["players"][2].get("name").is_none());
}

#[test]
fn cut_short_name_put_right_once_known() {
    let frame = Frame::new(sel("mixed_38"));
    let mut names = Names::default();
    names.name.insert(k("defenders", 0), "mim".into());
    names.checked.insert(k("defenders", 0), 0.0);
    set_test_hooks(TestHooks { read_name: Some(Box::new(|_, _| "mim".into())), ..Default::default() });
    let r = selectreader::read(&frame, Some(&Silent), &mut names, None, &["mimiQ".to_string()]).unwrap().unwrap();
    set_test_hooks(TestHooks::default());
    assert_eq!(r["players"][0]["name"], "mimiQ");
}

#[test]
fn locked_in_squares() {
    let count = |n: &str| Value::Object(selectreader::locked_count(&Frame::new(sel(n))));
    assert_eq!(count("mixed_38"), json!({"defenders": 3, "attackers": 3}));
    assert_eq!(count("hover_62"), json!({"defenders": 0, "attackers": 0}));
    assert_eq!(count("locked_00"), json!({"defenders": 5, "attackers": 5}));
    assert_eq!(count("attackers_higher_69"), json!({"defenders": 4, "attackers": 5}));
    assert_eq!(count("loading"), json!({}));
}

#[test]
fn squares_say_how_many_cards_are_locked() {
    let (t, sent) = tracker();
    check(&t, sel("hover_62"));
    // The squares say everyone's locked: shown locked on the first read.
    check(&t, sel("locked_00"));
    let last = sent.lock().last().unwrap()["agent_select"]["players"].clone();
    assert!(last.as_array().unwrap().iter().all(|p| p["locked"] == true));
    // A card read locked when the squares say none on that side are: not locked.
    let (t, sent) = tracker();
    set_test_hooks(TestHooks {
        locked_count: Some(Box::new(|f| {
            let mut m = selectreader::locked_count(f);
            m.insert("defenders".into(), json!(2));
            m
        })),
        ..Default::default()
    });
    check(&t, sel("mixed_38"));
    check(&t, sel("mixed_38"));
    set_test_hooks(TestHooks::default());
    let last = sent.lock().last().unwrap()["agent_select"]["players"].clone();
    let d = last.as_array().unwrap().iter().filter(|p| p["team"] == "defenders" && p["locked"] == true).count();
    assert_eq!(d, 2);
}

#[test]
fn hover_kept_while_its_portrait_fades() {
    let t0 = std::cell::Cell::new(1_000.0);
    scc_valreader::set_clock(Some(t0.get()));
    let (t, sent) = tracker();
    let step = |img: &str| {
        t0.set(t0.get() + 0.1);
        scc_valreader::set_clock(Some(t0.get()));
        check(&t, sel(img));
    };
    step("hover_62");
    step("hover_62");
    // hover_80: the defenders' hovered portraits faded out (read as empty).
    step("hover_80");
    step("hover_80");
    let first = sent.lock().last().unwrap()["agent_select"]["players"][0].clone();
    assert_eq!((first["agent"].as_str(), first["locked"].as_bool()), (Some("Brimstone"), Some(false)));
    // (the Python moves _blank_since 5 s back; here the clock moves 5 s on)
    t0.set(t0.get() + 5.0);
    step("hover_80");
    step("hover_80");
    scc_valreader::set_clock(None);
    assert_eq!(sent.lock().last().unwrap()["agent_select"]["players"][0]["agent"], "");
}

// --- test_agentselect.py ----------------------------------------------------

#[test]
fn everyone_locked() {
    let r = read(sel("locked_00")).unwrap();
    assert_eq!(r["active"], true);
    assert_eq!(r["map"], "Ascent");
    let cs = cards(&r);
    let agents = |side: &str| (1..=5).map(|i| cs[&k(side, i)].0.clone()).collect::<Vec<_>>();
    assert_eq!(agents("defenders"), ["Brimstone", "Omen", "Sage", "Chamber", "Deadlock"]);
    assert_eq!(agents("attackers"), ["Neon", "Omen", "Gekko", "Raze", "Yoru"]);
    assert!(cs.values().all(|v| v.1));
}

#[test]
fn hovering_locked_and_empty() {
    let cs = cards(&read(sel("mixed_38")).unwrap());
    assert_eq!(cs[&k("defenders", 1)], c("Brimstone", true));
    assert_eq!(cs[&k("defenders", 2)], c("", false)); // nothing picked yet
    assert_eq!(cs[&k("defenders", 5)], c("Deadlock", false)); // hovering
    assert_eq!(cs[&k("attackers", 4)], c("Raze", false));
    assert_eq!(cs[&k("attackers", 5)], c("Yoru", true));
    // A portrait still fading in while hovering.
    let cs = cards(&read(sel("hover_62")).unwrap());
    assert_eq!(cs[&k("attackers", 5)], c("Yoru", false));
    assert!(!cs.values().any(|v| v.1));
    let cs = cards(&read(sel("empty_70_taskbar")).unwrap());
    assert!(cs.values().all(|v| v.0.is_empty()));
}

#[test]
fn not_agent_select() {
    for name in ["tab_scoreboard.png", "round_history.png"] {
        assert_eq!(read(fixture(name)), None, "{name}");
    }
}

#[test]
fn tracker_needs_two_reads_to_change() {
    let (t, sent) = tracker();
    // (the LOCKED IN squares not read: the cards alone)
    set_test_hooks(TestHooks { locked_count: Some(Box::new(|_| serde_json::Map::new())), ..Default::default() });
    let seat = |sent: &Mutex<Vec<Value>>| {
        sent.lock().last().unwrap()["agent_select"]["players"].as_array().unwrap().iter().find(|p| p["team"] == "attackers" && p["slot"] == 5).unwrap().clone()
    };
    check(&t, sel("hover_62"));
    check(&t, sel("locked_00")); // one read of the locks: not yet
    assert_eq!(seat(&sent)["locked"], false);
    check(&t, sel("locked_00")); // seen again: now it counts
    assert_eq!(seat(&sent)["locked"], true);
    set_test_hooks(TestHooks::default());
    assert!(!check(&t, fixture("tab_scoreboard.png")));
    assert_eq!(sent.lock().last().unwrap()["agent_select"], json!({"active": false}));
}

#[test]
fn held_through_loading_until_the_match() {
    let (t, sent) = tracker();
    check(&t, sel("locked_00"));
    assert!(check(&t, sel("loading"))); // loading: still up
    assert!(t.active());
    assert_eq!(sent.lock().last().unwrap()["agent_select"], json!({"active": true}));
    assert!(!check(&t, fixture("spectate/card_gora46_cypher.webp"))); // in the match: over
    assert_eq!(sent.lock().last().unwrap()["agent_select"], json!({"active": false}));
}

#[test]
fn agent_and_side_from_the_card() {
    let f = |n: &str| Frame::new(fixture(&format!("spectate/{n}")));
    assert_eq!(reader::spectated_agent(&f("card_gora46_cypher.webp")), Some(("Cypher".to_string(), "attackers")));
    assert_eq!(reader::spectated_agent(&f("card_nexusgames3_clove.webp")), Some(("Clove".to_string(), "attackers")));
    // No card (the agent select screen, a tournament spectating frame).
    assert_eq!(reader::spectated_agent(&Frame::new(sel("locked_00"))), None);
}

/// Cards a little off where the reader expects (test_agentselect's moved()).
fn moved(name: &str, scale: f64, dx: f64, dy: f64) -> Image {
    let im = sel(name).resize(1920, 1080, Filter::Bicubic);
    let mut out = im.clone();
    let r = scc_valreader::np::round_i;
    for (x0, x1, sign) in [(0i64, 500i64, 1.0), (1420, 1920, -1.0)] {
        let col = im.crop(x0, 0, x1, 1080).resize(r((x1 - x0) as f64 * scale) as usize, r(1080.0 * scale) as usize, Filter::Bicubic);
        let mut bg = Image::new_rgb((x1 - x0) as usize, 1080, [70, 90, 90]);
        bg.paste(&col, r(960.0 + (x0 as f64 - 960.0) * scale + dx * sign) - x0, r(540.0 - 540.0 * scale + dy));
        out.paste(&bg.crop(0, 150, x1 - x0, 1080), x0, 150);
    }
    out
}

fn pairs(r: &Value) -> Vec<(String, bool)> {
    r["players"].as_array().unwrap().iter().map(|p| (p["agent"].as_str().unwrap_or("").to_string(), p["locked"] == true)).collect()
}

#[test]
fn cards_found_when_moved() {
    let expected = pairs(&read(moved("mixed_38", 1.0, 0.0, 0.0)).unwrap());
    for (scale, dx, dy) in [(1.0, 0.0, 10.0), (1.0, -30.0, 25.0), (0.95, -5.0, 8.0), (1.05, 0.0, 0.0)] {
        let mut layout = Layout::new();
        let frame = Frame::new(moved("mixed_38", scale, dx, dy));
        let reading = selectreader::read(&frame, None, &mut Names::default(), Some(&mut layout), &[]).unwrap().unwrap();
        assert_eq!(pairs(&reading), expected, "{scale} {dx} {dy}");
        // (the Python's layout.s / layout.dy: the defenders' side)
        assert!((layout.defenders.s - scale).abs() <= 0.01, "{:?}", layout);
        assert!((layout.defenders.dy - dy).abs() <= 3.0, "{:?}", layout);
        // Kept for the next frame: no search needed.
        let again = selectreader::read(&frame, None, &mut Names::default(), Some(&mut layout), &[]).unwrap().unwrap();
        assert_eq!(again["players"], reading["players"]);
    }
}

#[test]
fn each_side_found_on_its_own() {
    let mut layout = Layout::new();
    let frame = Frame::new(sel("attackers_higher_69"));
    let reading = selectreader::read(&frame, None, &mut Names::default(), Some(&mut layout), &[]).unwrap().unwrap();
    let want = [
        ("Skye", true),
        ("Omen", false),
        ("Iso", true),
        ("Jett", true),
        ("Vyse", true),
        ("Viper", true),
        ("Fade", true),
        ("Chamber", true),
        ("Raze", true),
        ("Omen", true),
    ];
    assert_eq!(pairs(&reading), want.iter().map(|(a, l)| (a.to_string(), *l)).collect::<Vec<_>>());
    assert!(layout.defenders.dy.abs() <= 2.0);
    assert!((layout.attackers.dy + 12.0).abs() <= 2.0);
}

#[test]
fn unread_cards_counted() {
    assert_eq!(read(moved("locked_00", 1.0, 0.0, 0.0)).unwrap()["unread"], 0);
    // Pushed half off the screen: portraits there, no agent read (kept as a problem frame).
    let mut layout = Layout::new();
    let frame = Frame::new(moved("locked_00", 1.15, 0.0, 0.0));
    let r = selectreader::read(&frame, None, &mut Names::default(), Some(&mut layout), &[]).unwrap().unwrap();
    assert!(r["unread"].as_i64().unwrap() > 0);
}

#[test]
fn no_search_on_empty_cards() {
    let mut layout = Layout::new();
    selectreader::read(&Frame::new(sel("empty_70_taskbar")), None, &mut Names::default(), Some(&mut layout), &[]).unwrap();
    assert_eq!(layout.searched_at, 0.0);
}
