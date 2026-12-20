//! Port of apps/valhud/tests/test_hud.py's ReaderTests (and test_two_a_side_top_bar,
//! which puts the reader's top bar through game.two_a_side): the reader on
//! real screenshots, the 2v2 board, the round history, the buy banner and
//! team tags off player names.
use scc_valhud::game;
use scc_valreader::pil::{Image, Mode};
use scc_valreader::reader::{self, Agents, Frame, Side, BOARD2, BOARD5};
use scc_valreader::screenreader::BuyBanner;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const TEXT_FIELDS: [&str; 7] = ["name", "credits", "ult_points", "ult_max", "kills", "deaths", "assists"];

fn fixture(name: &str) -> Image {
    let p = scc_core::paths::part_resources("valhud").join("tests").join("fixtures").join(name);
    Image::open(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())).convert(Mode::RGB)
}

fn read(img: Image, known: &Agents) -> Value {
    reader::read_frame(&Frame::new(img), None, known, None).unwrap()
}

fn by_seat(update: &Value) -> BTreeMap<(String, i64), Value> {
    update["players"].as_array().unwrap().iter()
        .map(|p| ((p["team"].as_str().unwrap().to_string(), p["slot"].as_i64().unwrap()), p.clone()))
        .collect()
}

#[test]
fn reads_tab_scoreboard_screenshot() {
    let p = scc_core::paths::part_resources("valhud").join("tests").join("fixtures").join("tab_scoreboard.json");
    let expected: Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
    let update = read(fixture("tab_scoreboard.png"), &Agents::new()); // no text recognition here
    let seats = by_seat(&update);
    for e in expected["players"].as_array().unwrap() {
        let key = (e["team"].as_str().unwrap().to_string(), e["slot"].as_i64().unwrap());
        let p = &seats[&key];
        for (k, v) in e.as_object().unwrap() {
            if k != "team" && k != "slot" && !TEXT_FIELDS.contains(&k.as_str()) {
                assert_eq!(p.get(k).unwrap_or(&Value::Null), v, "{} {} {k}", key.0, key.1);
            }
        }
    }
    assert_eq!(update["match"]["spike"]["state"], "");
    assert_eq!(update["match"]["scoreboard_open"], true);
}

#[test]
fn reads_rifles_and_seats_rows_by_agent() {
    // A real spectator frame (round 3, buy phase): rifles, SMGs and the
    // Bandit; scoreboard rows in score order, not top-bar order.
    let frame = fixture("tab_scoreboard_rifles.png");
    let update = read(frame.clone(), &Agents::new());
    let seats = by_seat(&update);
    let got = |t: &str, s: i64| {
        let p = &seats[&(t.to_string(), s)];
        (p["agent"].as_str().map(str::to_string), p["weapon"].as_str().map(str::to_string))
    };
    let pair = |a: &str, w: &str| (Some(a.to_string()), Some(w.to_string()));
    assert_eq!(got("left", 1), pair("Phoenix", "Bulldog"));
    assert_eq!(got("left", 2), pair("Neon", "Bandit"));
    assert_eq!(got("left", 3), pair("Brimstone", "Ghost"));
    assert_eq!(got("left", 4), pair("Cypher", "Stinger"));
    assert_eq!(got("left", 5), pair("Fade", "Guardian"));
    let rifles: Vec<_> = (1..=5).map(|s| got("right", s).1.unwrap()).collect();
    assert_eq!(rifles, ["Phantom", "Vandal", "Vandal", "Phantom", "Vandal"]);
    assert_eq!(got("right", 4).0.as_deref(), Some("Chamber")); // from a real portrait (web/reader_refs)
    // The left team's half of the top bar is teal: they defend.
    assert_eq!(update["match"]["attackers"], "right");
    assert_eq!(update["match"]["phase"], "buy"); // the BUY PHASE banner is up
    // Wrong agents remembered for a seat are corrected from the top bar.
    let known: Agents = [((Side::Left, 1), "Omen".to_string())].into_iter().collect();
    let update = read(frame, &known);
    assert!(update["seen_agents"].as_array().unwrap().contains(&json!(["left", 1, "Phoenix"])), "{}", update["seen_agents"]);
}

#[test]
fn two_a_side_top_bar() {
    // A real 2v2: the top bar's players sit next to the score, in the left
    // team's seats 4-5 and the right team's 1-2; the HUD shows them as each
    // team's players 1 and 2.
    let mut img = Image::new_rgb(1920, 1080, [0, 0, 0]);
    img.paste(&fixture("top_bar_2v2.png"), 598, 49);
    let f = Frame::new(img);
    let mut players = vec![];
    for side in [Side::Left, Side::Right] {
        for slot in 1..=5 {
            players.push(json!({"team": side.as_str(), "slot": slot, "alive": reader::health_bar(&f, side, slot).0}));
        }
    }
    let update = game::two_a_side(&json!({"source": "screen", "players": players,
                                          "match": {"spike": {"state": "carried", "carrier": ["left", 5]}}}));
    let got: Vec<_> = update["players"].as_array().unwrap().iter()
        .map(|p| (p["team"].as_str().unwrap().to_string(), p["slot"].as_i64().unwrap(), p["alive"].as_bool().unwrap()))
        .collect();
    let want: Vec<_> = [("left", 1, true), ("left", 2, false), ("right", 1, true), ("right", 2, true)]
        .into_iter().map(|(t, s, a)| (t.to_string(), s, a)).collect();
    assert_eq!(got, want);
    assert_eq!(update["match"]["spike"]["carrier"], json!(["left", 2]));
}

#[test]
fn two_a_side_scoreboard() {
    // A 2v2's Tab scoreboard: one block of four rows, left team on top.
    let mut img = Image::new_rgb(1920, 1080, [18, 21, 24]);
    // ImageDraw.rectangle's corners are both inside.
    img.paste(&Image::new_rgb(1294 - 573 + 1, 538 - 471 + 1, [39, 93, 84]), 573, 471);
    img.paste(&Image::new_rgb(1294 - 573 + 1, 606 - 539 + 1, [74, 34, 34]), 573, 539);
    let f = Frame::new(img);
    assert!(reader::scoreboard_open(&f));
    assert_eq!(f.board(), Some(BOARD2));
    let f = Frame::new(fixture("tab_scoreboard_rifles.png"));
    assert!(reader::scoreboard_open(&f));
    assert_eq!(f.board(), Some(BOARD5));
}

#[test]
fn round_history() {
    // Part of a real Tab scoreboard after 11 rounds (DEF 7, ATK 4), placed
    // where it sits on a 1920x1080 screen.
    let mut img = Image::new_rgb(1920, 1080, [0, 0, 0]);
    img.paste(&fixture("round_history.png"), 514, 442);
    let rounds = reader::round_history(&Frame::new(img));
    let winners: String = rounds.iter().map(|r| r["winner"].as_str().unwrap().chars().next().unwrap()).collect();
    assert_eq!(winners, "rrlllllrlrl");
    let types: Vec<_> = rounds[..5].iter().map(|r| r["win_type"].as_str().unwrap()).collect();
    assert_eq!(types, ["Elimination", "Elimination", "Deactivation", "Deactivation", "Elimination"]);
}

#[test]
fn buy_phase_follows_the_banner() {
    let mut b = BuyBanner::default();
    let got: Vec<_> = [false, true, true, false, true, false, false, false].into_iter().map(|x| b.seen(x)).collect();
    // On at once; one missed read (a flicker) doesn't end it; two do.
    assert_eq!(got, ["combat", "buy", "buy", "buy", "buy", "buy", "combat", "combat"]);
}

#[test]
fn player_names_lose_team_tags() {
    assert_eq!(reader::player_name("FIT | Panda Nate"), "Panda Nate");
    assert_eq!(reader::player_name("HII I Panda Nate"), "Panda Nate");
    assert_eq!(reader::player_name("woddy"), "woddy");
}
