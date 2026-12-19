//! Ported from apps/valhud/tests/test_live_reading.py, test_reliability.py
//! (all but the Riot client's tests: riotclient.py isn't this crate's),
//! test_layout.py, test_glyphbank.py and test_matching.py.
#![allow(clippy::type_complexity, clippy::needless_range_loop)]
mod common;
use common::*;
use scc_valreader::glyphbank::{pieces, GlyphBank};
use scc_valreader::killfeed::{self, LiveKda};
use scc_valreader::pil::{Filter, Image, Mode};
use scc_valreader::reader::{self, Agents, Frame, Seat};
use scc_valreader::refs;
use scc_valreader::screenreader::{NameKeeper, ReadingHealth};
use serde_json::{json, Value};
use std::collections::BTreeMap;

// --- test_live_reading.py ---------------------------------------------------

#[test]
fn health_bar_a_few_hp_is_alive() {
    let mut img = fixture("tab_scoreboard_rifles.png");
    let x = reader::TOP_X_LEFT[0];
    // 3 HP: the bar's fill is a sliver of red; the rest is empty.
    rect(&mut img, x - 18, 77, x + 18, 82, [0, 0, 0]);
    rect(&mut img, x - 19, 77, x - 19, 82, [170, 45, 45]);
    // Dead: no bar at all.
    let x2 = reader::TOP_X_LEFT[1];
    rect(&mut img, x2 - 22, 74, x2 + 22, 86, [0, 0, 0]);
    let frame = Frame::new(img);
    let (alive, health) = reader::health_bar(&frame, L, 1);
    assert!(alive);
    assert!(health <= 5);
    assert_eq!(reader::health_bar(&frame, L, 2), (false, 0));
    assert_eq!(reader::health_bar(&frame, L, 3), (true, 100));
}

fn kill_seats() -> BTreeMap<Seat, String> {
    [
        ((R, 1), "Sova"),
        ((R, 2), "Jett"),
        ((R, 3), "Omen"),
        ((R, 4), "Killjoy"),
        ((R, 5), "Skye"),
        ((L, 1), "Reyna"),
        ((L, 2), "Neon"),
        ((L, 3), "Brimstone"),
        ((L, 4), "Viper"),
        ((L, 5), "Fade"),
    ]
    .into_iter()
    .map(|(s, a)| (s, a.to_string()))
    .collect()
}

#[test]
fn kill_feed_a_real_kill_bar() {
    // From a broadcast: a Sova (teal, defending) kills a Neon with a Vandal.
    let frame = Frame::new(frame_with("kill_feed_bar.png", (1400, 80)));
    let bars = killfeed::read(&frame, &kill_seats(), L);
    assert_eq!(bars.len(), 1);
    assert_eq!(bars[0].killer, Some((R, 1)));
    assert_eq!(bars[0].victim, Some((L, 2)));
    assert_eq!(bars[0].weapon.as_deref(), Some("Vandal"));
    assert!(!bars[0].team_kill);
}

#[test]
fn kill_feed_nothing_on_a_scoreboard_frame() {
    let frame = Frame::new(fixture("tab_scoreboard_rifles.png"));
    assert!(killfeed::find_bars(&frame).is_empty());
}

#[test]
fn live_kda_counts_each_death_and_kill_once() {
    let kda = LiveKda::new();
    let (a, b) = ((L, 1), (R, 2));
    assert_eq!(kda.values(a), None); // nothing until the scoreboard's read
    kda.board(a, 2, 2, 0, None, None);
    kda.board(b, 1, 0, 3, None, None);
    for seat in [a, b] {
        kda.alive(seat, true, None);
    }
    // b dies: the top bar sees it, then the kill bar is read (many times).
    assert!(kda.alive(b, false, None));
    assert!(!kda.alive(b, false, None));
    for _ in 0..3 {
        kda.kill(Some(a), b, None);
    }
    assert_eq!(kda.values(a), Some((3, 2, 0)));
    assert_eq!(kda.values(b), Some((1, 1, 3)));
    // Next round: the old bar's still up while b is alive again: no kill.
    kda.alive(b, true, None);
    assert!(!kda.kill(Some(a), b, None));
    assert_eq!(kda.values(a), Some((3, 2, 0)));
    // The scoreboard read in the buy phase is the truth again.
    kda.board(a, 3, 2, 1, None, None);
    assert_eq!(kda.values(a), Some((3, 2, 1)));
    // A kill bar read before the top bar caught the death still counts both.
    kda.alive(b, false, None);
    kda.kill(Some(a), b, None);
    assert_eq!(kda.values(a), Some((4, 2, 1)));
    assert_eq!(kda.values(b), Some((1, 2, 3)));
}

#[test]
fn live_kda_team_kill_gives_no_kill() {
    let kda = LiveKda::new();
    let (a, b) = ((L, 1), (L, 2));
    kda.board(a, 0, 0, 0, None, None);
    kda.board(b, 0, 0, 0, None, None);
    kda.alive(b, true, None);
    kda.alive(b, false, None);
    kda.kill(Some(a), b, None);
    assert_eq!(kda.values(a), Some((0, 0, 0)));
    assert_eq!(kda.values(b), Some((0, 1, 0)));
}

#[test]
fn shield_light_heavy_and_regen() {
    let frame = Frame::new(fixture("tab_scoreboard_rifles.png"));
    assert!(reader::scoreboard_open(&frame));
    let cell = |side, row| reader::row_cell(&frame, side, row, "shield", 4);
    assert_eq!(reader::shield_reading(&cell(L, 0)), Some((50, false))); // filled, with wings
    assert_eq!(reader::shield_reading(&cell(L, 1)), Some((25, false))); // outline
    // Something white that isn't a shield icon: no reading (the last one stands).
    let mut other = Image::new_rgb(34, 26, [40, 90, 80]);
    rect(&mut other, 6, 4, 28, 22, [255, 255, 255]);
    assert_eq!(reader::shield_reading(&other), None);
    assert_eq!(reader::shield_reading(&Image::new_rgb(34, 26, [40, 90, 80])), Some((0, false)));
}

#[test]
fn shield_regen_on_a_real_board() {
    let frame = Frame::new(fixture("tab_scoreboard_regen.jpg"));
    assert!(reader::scoreboard_open(&frame));
    let mut seen = vec![];
    for side in [L, R] {
        for r in 0..5 {
            seen.push(reader::shield_reading(&reader::row_cell(&frame, side, r, "shield", 4)));
        }
    }
    let mut want = vec![Some((0, false)), Some((0, false)), Some((25, true)), Some((50, false)), Some((0, false))];
    want.extend([Some((25, false)); 5]);
    assert_eq!(seen, want);
    let update = reader::read_frame(&frame, None, &Agents::new(), None).unwrap();
    let players = update["players"].as_array().unwrap();
    assert_eq!(players.iter().filter(|p| p.get("regen_shield") == Some(&json!(true))).count(), 1);
    assert_eq!(players.iter().filter(|p| p.get("shield") == Some(&json!(25))).count(), 6);
}

// --- test_reliability.py ----------------------------------------------------

#[test]
fn board_timing_death_after_the_boards_frame_stays() {
    let k = LiveKda::new();
    let v = (L, 3);
    k.board(v, 17, 10, 5, Some(100.0), None);
    k.alive(v, true, Some(100.0));
    k.alive(v, false, Some(1664.1)); // dies (top bar)
    assert_eq!(k.values(v), Some((17, 11, 5)));
    k.board(v, 18, 10, 5, Some(1663.4), None); // the board's frame: before the death, one more kill
    assert_eq!(k.values(v), Some((18, 11, 5)));
    k.board(v, 18, 11, 5, Some(1667.0), None); // next board has the death itself
    assert_eq!(k.values(v), Some((18, 11, 5)));
}

#[test]
fn board_timing_death_just_before_the_frame_isnt_counted_twice() {
    let k = LiveKda::new();
    let v = (R, 2);
    k.board(v, 3, 4, 1, Some(10.0), None);
    k.alive(v, true, Some(10.0));
    k.alive(v, false, Some(50.3));
    k.board(v, 3, 5, 1, Some(50.0), None);
    assert_eq!(k.values(v), Some((3, 5, 1)));
}

#[test]
fn board_timing_shown_numbers_dont_drop_on_one_board() {
    let k = LiveKda::new();
    let v = (R, 2);
    k.board(v, 3, 4, 1, Some(10.0), None);
    k.alive(v, true, Some(10.0));
    k.alive(v, false, Some(50.0));
    assert_eq!(k.values(v), Some((3, 5, 1)));
    k.board(v, 3, 4, 1, Some(60.0), None);
    assert_eq!(k.values(v), Some((3, 5, 1)));
    k.board(v, 3, 4, 1, Some(62.0), None);
    assert_eq!(k.values(v), Some((3, 4, 1)));
}

#[test]
fn board_rules_more_deaths_than_rounds_is_turned_away_once() {
    let k = LiveKda::new();
    let v = (L, 1);
    assert!(k.board(v, 2, 3, 0, Some(1.0), Some(5)));
    assert!(!k.board(v, 2, 13, 0, Some(2.0), Some(5))); // "3" read as "13"
    assert_eq!(k.values(v), Some((2, 3, 0)));
    assert_eq!(k.rejected(), 1);
    assert!(k.board(v, 2, 3, 0, Some(3.0), Some(5)));
}

#[test]
fn board_rules_going_down_needs_two_reads() {
    let k = LiveKda::new();
    let v = (L, 1);
    k.board(v, 11, 3, 0, Some(1.0), None);
    assert!(!k.board(v, 1, 3, 0, Some(2.0), None)); // "11" read as "1"
    assert_eq!(k.values(v), Some((11, 3, 0)));
    assert!(k.board(v, 1, 3, 0, Some(3.0), None)); // read the same again: a real correction
    assert_eq!(k.values(v).unwrap().0, 11); // (shown numbers hold for one more board)
    k.board(v, 1, 3, 0, Some(4.0), None);
    assert_eq!(k.values(v), Some((1, 3, 0)));
}

#[test]
fn flicker_a_bar_hidden_for_a_moment_isnt_a_second_death() {
    let (r, _tmp) = quiet_reader();
    let seat = (L, 1);
    r.kda().board(seat, 0, 0, 0, Some(0.0), None);
    let mut t = 1.0;
    let mut read = |alive: bool, n: usize| {
        for _ in 0..n {
            r.count_deaths(&[json!({"team": "left", "slot": 1, "alive": alive})], Some(t));
            t += 0.1;
        }
    };
    read(true, 10);
    read(false, 5); // dies
    assert_eq!(r.kda().values(seat).unwrap().1, 1);
    read(true, 3); // the spot flickers (0.3 s)...
    read(false, 5);
    assert_eq!(r.kda().values(seat).unwrap().1, 1);
    read(true, 300); // next round
    read(false, 5);
    assert_eq!(r.kda().values(seat).unwrap().1, 2);
}

#[test]
fn name_keeper_spaces_and_tags_dont_change_the_name() {
    let mut k = NameKeeper::new();
    let (a, b) = ((R, 1), (L, 1));
    for text in ["yoogee", "yoogee", "yoog ee", "y oog ee", "yoog ee", "yoog ee", "yoog ee", "yoogee"] {
        k.offer(a, text);
        if let Some(n) = k.name(a) {
            assert_eq!(n, "yoogee");
        }
    }
    for text in ["f4ngz", "f4ngz", "SPHI f4ngz", "SPHI f4ngz", "f4ngz"] {
        k.offer(b, text);
    }
    assert_eq!(k.name(b).as_deref(), Some("f4ngz"));
}

#[test]
fn name_keeper_tag_on_the_first_readings_comes_off() {
    let mut k = NameKeeper::new();
    let a = (L, 1);
    k.offer(a, "SPHI f4ngz");
    k.offer(a, "SPHI f4ngz");
    assert_eq!(k.name(a).as_deref(), Some("SPHI f4ngz"));
    k.offer(a, "f4ngz");
    assert_eq!(k.name(a).as_deref(), Some("f4ngz"));
}

#[test]
fn name_keeper_a_locked_name_needs_many_reads_to_change() {
    let mut k = NameKeeper::new();
    let a = (L, 2);
    for _ in 0..5 {
        k.offer(a, "chronicle");
    }
    for _ in 0..3 {
        k.offer(a, "Juw");
    }
    k.offer(a, "chr");
    assert_eq!(k.name(a).as_deref(), Some("chronicle"));
    for _ in 0..NameKeeper::CHANGE {
        k.offer(a, "Juw");
    }
    assert_eq!(k.name(a).as_deref(), Some("Juw"));
}

#[test]
fn reading_health_line_says_good_or_what_to_fix() {
    let mut h = ReadingHealth::new();
    for i in 0..10 {
        h.frame("match", Some(100.0 + i as f64));
        h.read(0.7, Some(100.0 + i as f64));
    }
    assert_eq!(h.info(Some(110.0))["line"], "Reading check: good. Full read 0.7 s.");
    h.held_add("score");
    h.held_add("score");
    assert!(h.info(Some(110.0))["line"].as_str().unwrap().contains("Misreads held back this map: 2 score."));
    for i in 0..10 {
        h.read(2.5, Some(111.0 + i as f64));
    }
    let info = h.info(Some(121.0));
    assert_eq!(info["warn"], true);
    assert!(info["line"].as_str().unwrap().contains("separate programs"));
    h.new_map();
    assert_eq!(h.held_of("score"), 0);
}

#[test]
fn reading_health_window_not_found_and_black_frames() {
    let mut h = ReadingHealth::new();
    for i in 0..10 {
        h.frame("none", Some(i as f64));
    }
    assert!(h.info(Some(10.0))["line"].as_str().unwrap().contains("Game window"));
    let mut h = ReadingHealth::new();
    for i in 0..10 {
        h.frame(if i % 2 == 1 { "black" } else { "match" }, Some(i as f64));
    }
    assert!(h.info(Some(10.0))["line"].as_str().unwrap().contains("black"));
}

#[test]
fn reading_health_score_jump_is_counted_as_held() {
    let (r, _tmp) = quiet_reader();
    let offer = |left: i64, right: i64| -> Value {
        let mut u = json!({"match": {"score": {"left": left, "right": right}}});
        r.steady_score(&mut u);
        u["match"].get("score").cloned().unwrap_or(Value::Null)
    };
    offer(12, 11);
    offer(12, 11);
    assert_eq!(offer(1, 1), Value::Null); // "12-11" read as "1-1"
    let m = r.main.lock();
    assert_eq!(m.health.held_of("score"), 1);
    assert_eq!(m.held_now().len(), 1);
}

// --- test_layout.py ---------------------------------------------------------

fn boxed(shot: &Image, w: usize, h: usize) -> Image {
    let mut img = Image::new_rgb(w, h, [0, 0, 0]);
    let ph = scc_valreader::np::round_i(w as f64 * 9.0 / 16.0) as usize;
    let pic = shot.resize(w, ph, Filter::Bicubic);
    img.paste(&pic, 0, ((h - pic.height) / 2) as i64);
    img
}

fn agents_of(u: &Value) -> Vec<Value> {
    u["players"].as_array().unwrap().iter().map(|p| p.get("agent").cloned().unwrap_or(Value::Null)).collect()
}

#[test]
fn layout_no_bars_on_16_9() {
    assert_eq!(reader::letterbox(&fixture("tab_scoreboard_rifles.png")), (0, 0));
}

#[test]
fn layout_bars() {
    let shot = fixture("tab_scoreboard_rifles.png");
    let plain = reader::read_frame(&Frame::new(shot.clone()), None, &Agents::new(), None).unwrap();
    assert_eq!(reader::letterbox(&boxed(&shot, 1920, 1200)), (60, 60));
    assert_eq!(reader::letterbox(&boxed(&shot, 1440, 1080)), (135, 135));
    let got = reader::read_frame(&Frame::new(boxed(&shot, 1920, 1200)), None, &Agents::new(), None).unwrap();
    assert_eq!(agents_of(&got), agents_of(&plain));
    assert!(reader::in_match(&Frame::new(boxed(&shot, 1920, 1200)), None));
}

#[test]
fn layout_dark_scene_isnt_bars() {
    let shot = fixture("tab_scoreboard_rifles.png");
    let mut img = boxed(&shot, 1920, 1200);
    fill(&mut img, 0, 0, 1920, 10, [90, 90, 90]);
    assert_eq!(reader::letterbox(&img), (0, 0));
}

#[test]
fn layout_status_line() {
    let (r, _tmp) = quiet_reader();
    let frame = Frame::new(fixture("tab_scoreboard_rifles.png"));
    let line = r.describe(
        &frame,
        &json!({"match": {"score": {"left": 3, "right": 2}, "score_shape": {"left": 3, "right": 2}}, "players": []}),
    );
    assert!(line.contains("score 3-2 (digit shapes agree)"), "{line}");
    assert!(line.contains("Tab scoreboard closed"), "{line}");
    assert!(line.contains("digits learned: score 0/10"), "{line}");
}

// --- test_glyphbank.py ------------------------------------------------------

fn cell(text: &str, size: u32, shift: i32) -> Image {
    data(&format!("glyph/cell-{text}-{size}-{shift}.png"))
}

#[test]
fn glyphbank_learns_then_reads() {
    let bank = GlyphBank::new(None);
    assert_eq!(bank.read("score", &cell("7", 34, 0), 150), None); // (knows nothing yet)
    // The text recognition reads each the same twice running: learned.
    for n in 0..10 {
        assert!(!bank.offer("score", "left", &cell(&n.to_string(), 34, 0), Some(n), 150));
        assert!(bank.offer("score", "left", &cell(&n.to_string(), 34, 0), Some(n), 150));
    }
    assert_eq!(bank.known("score"), (0..10).map(|n| n.to_string()).collect::<Vec<_>>());
    for n in [0, 1, 7, 10, 12, 13, 21] {
        assert_eq!(bank.read("score", &cell(&n.to_string(), 34, 2), 150), Some(n));
    }
    assert_eq!(bank.read("kda", &cell("7", 34, 0), 150), None); // (another kind of cell: its own digits)
}

#[test]
fn glyphbank_turns_away_misreads() {
    let bank = GlyphBank::new(None);
    for n in 0..10 {
        bank.learn("score", &cell(&n.to_string(), 34, 0), &n.to_string(), 150);
    }
    // "12" read as "1": two pieces, one digit: not learned from.
    assert!(!bank.learn("score", &cell("12", 34, 0), "1", 150));
    // An 8 read as 3: it looks like the 8 already known, so it isn't kept as a 3.
    assert!(!bank.learn("score", &cell("8", 30, 0), "3", 150));
    assert!(bank.clashes() >= 1);
    assert_eq!(bank.read("score", &cell("8", 30, 0), 150), Some(8));
}

#[test]
fn glyphbank_kept_between_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("glyphs.json");
    let bank = GlyphBank::new(Some(path.clone()));
    for n in 0..10 {
        bank.learn("score", &cell(&n.to_string(), 34, 0), &n.to_string(), 150);
    }
    bank.save();
    let again = GlyphBank::new(Some(path));
    assert_eq!(again.read("score", &cell("19", 34, 0), 150), Some(19));
}

#[test]
fn glyphbank_real_scoreboard() {
    let frame = Frame::new(fixture("tab_scoreboard.png"));
    let bank = GlyphBank::new(None);
    for side in [L, R] {
        for col in ["k", "d", "a"] {
            bank.learn("kda", &reader::row_cell(&frame, side, 0, col, 3), "0", 150);
        }
        bank.learn("score", &frame.crop_box(reader::score_box(side)), "0", 170);
    }
    let mut update = reader::read_frame(&frame, None, &Agents::new(), Some(&bank)).unwrap();
    let shapes: Vec<Value> = update["players"].as_array().unwrap().iter().map(|p| p.get("kda_shape").cloned().unwrap_or(Value::Null)).collect();
    assert_eq!(shapes, vec![json!([0, 0, 0]); 10]);
    assert_eq!(update["match"]["score_shape"], json!({"left": 0, "right": 0}));
    reader::drop_shadow_fields(&mut update);
    assert!(update["match"].get("score_shape").is_none());
}

#[test]
fn glyphbank_pieces() {
    assert_eq!(pieces(&cell("13", 34, 0), 150).len(), 2);
    assert!(pieces(&Image::new_rgb(40, 40, [0, 0, 0]), 150).is_empty());
}

// --- test_matching.py -------------------------------------------------------

fn ncc(a: &[f64], b: &[f64]) -> f64 {
    let ma = a.iter().sum::<f64>() / a.len().max(1) as f64;
    let mb = b.iter().sum::<f64>() / b.len().max(1) as f64;
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (x - ma, y - mb);
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    let d = (aa * bb).sqrt();
    if d != 0.0 {
        ab / d
    } else {
        0.0
    }
}

/// The old way (every template at every place one at a time), the reference.
fn reference_identify(crop: &Image, sizes: &[usize], slack: i64, agents: &[String], kind: &str) -> Vec<(f64, String)> {
    let c = crop.rgb_pixels();
    let (hh, ww) = (crop.height as i64, crop.width as i64);
    let px = |x: i64, y: i64, k: usize| c[((y * ww + x) * 3) as usize + k] as f64;
    let mut out = vec![];
    for agent in agents {
        let mut best = -1.0f64;
        for r in refs::agent_refs(agent, Some(kind)).iter() {
            let (h, w) = (r.height as i64, r.width as i64);
            let rv: Vec<f64> = r.rgb_pixels().iter().map(|&v| v as f64).collect();
            for dy in 0..=(hh - h) {
                for dx in 0..=(ww - w) {
                    let mut a = vec![];
                    for y in 0..h {
                        for x in 0..w {
                            for k in 0..3 {
                                a.push(px(dx + x, dy + y, k));
                            }
                        }
                    }
                    best = best.max(ncc(&a, &rv));
                }
            }
        }
        for &s in sizes {
            let icon = refs::agent_icon(agent, s);
            let s = s as i64;
            for dy in -slack..=slack {
                for dx in -slack..=slack {
                    let (y0, x0) = (dy.max(0), dx.max(0));
                    let (y1, x1) = (hh.min(dy + s), ww.min(dx + s));
                    if y1 - y0 < 10 || x1 - x0 < 10 {
                        continue;
                    }
                    let (mut a, mut b, mut m) = (vec![], vec![], 0);
                    for y in y0..y1 {
                        for x in x0..x1 {
                            let (iy, ix) = ((y - dy) as usize, (x - dx) as usize);
                            if icon.mask[iy * icon.w + ix] {
                                m += 1;
                                for k in 0..3 {
                                    a.push(px(x, y, k));
                                    b.push(icon.rgb[(iy * icon.w + ix) * 3 + k]);
                                }
                            }
                        }
                    }
                    if m < 120 {
                        continue;
                    }
                    best = best.max(ncc(&a, &b));
                }
            }
        }
        out.push((scc_valreader::np::round_nd(best, 3), agent.clone()));
    }
    out
}

#[test]
fn matching_identify_agent_same_as_one_at_a_time() {
    let frame = Frame::new(fixture("tab_scoreboard.png"));
    let mut crops = vec![("top", reader::top_portrait(&frame, L, 1)), ("top", reader::top_portrait(&frame, R, 3))];
    crops.push(("row", reader::row_cell(&frame, L, 0, "portrait", 0)));
    crops.push(("row", reader::row_cell(&frame, R, 4, "portrait", 0)));
    // an icon pasted off to one side, hanging off the crop's edge
    let icon = Image::open(&refs::web_dir().join("hud/Resources/Agentes/Sage/Sage.png")).unwrap().convert(Mode::RGBA);
    let icon = icon.resize(44, 44, Filter::Bicubic);
    let mut bg = Image::new_rgb(46, 46, [40, 60, 80]);
    for y in 0..44i64 {
        for x in 0..44i64 {
            let (tx, ty) = (x + 5, y - 2);
            if !(0..46).contains(&tx) || !(0..46).contains(&ty) {
                continue;
            }
            let p = icon.px(x as usize, y as usize);
            let a = p[3] as u32;
            let i = ((ty * 46 + tx) * 3) as usize;
            for k in 0..3 {
                // Pillow's paste with a mask: (src * a + dst * (255 - a)) / 255, rounded
                let v = (p[k] as u32 * a + bg.data[i + k] as u32 * (255 - a) + 127) / 255;
                bg.data[i + k] = v as u8;
            }
        }
    }
    crops.push(("top", bg));
    // (the Python picks 6 agents at random each time; here a fixed few of
    // every kind, the same three it always adds)
    let picks = [["Astra", "Breach", "Gekko", "Jett", "Raze", "Yoru"], ["Clove", "Cypher", "Deadlock", "Harbor", "Kayo", "Viper"]];
    for (i, (kind, crop)) in crops.iter().enumerate() {
        let sizes: &[usize] = if *kind == "top" { &[40, 42] } else { &[32, 34, 36] };
        let mut agents: Vec<String> = picks[i % 2].iter().map(|s| s.to_string()).collect();
        agents.extend(["Sage", "Chamber", "Neon"].iter().map(|s| s.to_string()));
        let want: BTreeMap<String, f64> = reference_identify(crop, sizes, 3, &agents, kind).into_iter().map(|(v, a)| (a, v)).collect();
        let got: BTreeMap<String, f64> =
            refs::identify_agent(crop, sizes, 3, Some(&agents), Some(kind)).into_iter().map(|(v, a)| (a, v)).collect();
        assert_eq!(got, want, "crop {i} ({kind})");
    }
}

#[test]
fn matching_a_scoreboard_frame_is_quick() {
    // (it was over 5 s with no agents known, over 0.5 s with them known)
    let img = fixture("tab_scoreboard.png");
    reader::read_frame(&Frame::new(img.clone()), None, &Agents::new(), None).unwrap();
    let t = std::time::Instant::now();
    reader::read_frame(&Frame::new(img), None, &Agents::new(), None).unwrap();
    assert!(t.elapsed().as_secs_f64() < 2.0);
}
