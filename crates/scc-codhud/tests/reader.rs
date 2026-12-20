//! apps/codhud/tests/test_cod.py: DetectorTests and PostgameTests (the
//! screen reader: the caster HUD's detector, who's spectated, the name
//! cells, the end-of-game scoreboard and its voting reader).

mod common;

use common::{demo_frame, draw, fixtures, web, Moment};
use scc_codhud::capture::{normalise_title, resize_nearest, smooth_reference, to_reference};
use scc_codhud::config::defaults;
use scc_codhud::demo::ScreenshotDemo;
use scc_codhud::names::{best_match, clean_name, ink, same_player, NameReader, OcrRef};
use scc_codhud::postgame::{self, assign, check, find_lines, load_picture, numbers, problems, Names, PostgameReader, ScoreboardSaver, Tally, NUMBERS};
use scc_codhud::{cams, detect, scanner};
use scc_core::log::Log;
use scc_valreader::pil::{Filter, Image, Mode};
use serde_json::{json, Value};
use std::sync::Arc;

fn log() -> Arc<Log> {
    Arc::new(Log::new("test"))
}

fn hud(frame: &Image, cfg: &Value) -> &'static str {
    detect::hud_reading(frame, cfg).unwrap().0
}

// --- DetectorTests ------------------------------------------------------------------

#[test]
fn hud_on_score_only_and_off() {
    let mut cfg = defaults();
    for h in ["on", "score", "off"] {
        assert_eq!(hud(&draw(&Moment { hud: h, ..Default::default() }), &cfg), h);
    }
    // Without "score box only", the score box alone means the HUD's away.
    cfg["detector"]["score_box_only"] = json!(false);
    assert_eq!(hud(&draw(&Moment { hud: "score", ..Default::default() }), &cfg), "off");
}

#[test]
fn debounce() {
    let mut d = detect::HudDebounce::new();
    assert_eq!(d.feed("on", 0.0), "on");
    // A blip (alt-tab) shorter than the grace time doesn't hide it.
    assert_eq!(d.feed("off", 0.10), "on");
    assert_eq!(d.feed("off", 0.30), "on");
    assert_eq!(d.feed("on", 0.32), "on");
    // Gone for good: hides after the grace time.
    d.feed("off", 1.0);
    assert_eq!(d.feed("off", 1.2), "on");
    assert_eq!(d.feed("off", 1.0 + detect::HUD_LOSS_GRACE), "off");
    // Comes back quickly.
    d.feed("on", 2.0);
    assert_eq!(d.feed("on", 2.0 + detect::HUD_GAIN_CONFIRM), "on");
}

#[test]
fn spectated() {
    let cfg = defaults();
    let f = draw(&Moment { dead: vec![0, 6], objective: vec![3, 5], spectated: 2, ..Default::default() });
    assert_eq!(detect::spectated(&f, &cfg).unwrap(), (0..8).map(|i| i == 2).collect::<Vec<_>>());
    let f = draw(&Moment { spectated: 6, dead: vec![], objective: vec![], ..Default::default() });
    assert_eq!(detect::spectated(&f, &cfg).unwrap(), (0..8).map(|i| i == 6).collect::<Vec<_>>());
}

#[test]
fn real_screenshot() {
    // The demo's screenshot of the CoD caster HUD (BO7): HUD up, BigR3aL spectated.
    let cfg = defaults();
    let (shown, hidden) = ScreenshotDemo::new(&web()).frames().unwrap();
    assert_eq!(hud(&shown, &cfg), "on");
    assert_eq!(hud(&hidden, &cfg), "off");
    assert_eq!(detect::spectated(&shown, &cfg).unwrap(), (0..8).map(|i| i == 3).collect::<Vec<_>>());
}

fn dark_share(cell: &Image) -> f64 {
    let g = ink(cell, 1, 90.0);
    let g = g.convert(Mode::L);
    g.data.iter().filter(|&&v| v < 128).count() as f64 / g.data.len() as f64
}

#[test]
fn name_cells() {
    // Each name cell, made black on white for the text recognition: the name's
    // ink is there, and nothing else is.
    let cfg = defaults();
    let (shown, _) = ScreenshotDemo::new(&web()).frames().unwrap();
    let mut boxes: Vec<Value> = cfg["names"]["rows"].as_array().unwrap().clone();
    boxes.push(cfg["names"]["card"].clone());
    for b in &boxes {
        let dark = dark_share(&detect::crop_box(&shown, b).unwrap());
        assert!(0.015 < dark && dark < 0.3, "{b} {dark}");
    }
    // (the CDL screenshot: dark on light green for the spectated row)
    let cdl = fixtures().join("cdl-top.png");
    if cdl.exists() {
        let mut canvas = Image::new_rgb(1920, 1080, [0, 0, 0]);
        canvas.paste(&Image::open(&cdl).unwrap().convert(Mode::RGB), 0, 0);
        let dark = dark_share(&detect::crop_box(&canvas, &cfg["names"]["rows"][5]).unwrap());
        assert!(0.015 < dark && dark < 0.3, "{dark}");
    }
}

#[test]
fn names() {
    assert_eq!(clean_name("6 SHOTZZY"), "SHOTZZY");
    assert_eq!(clean_name(" Last__Stand "), "Last__Stand");
    assert!(same_player("Psych9delic", "Psych9de1ic"));
    assert!(same_player("OpTic Shotzzy", "Shotzzy"));
    assert!(!same_player("HUKE", "Dashy"));
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(best_match("BigR3al", &v(&["Zett7abyte", "Last__Stand", "Fri_9thalix", "BigR3aL"])), Some(3));
    assert_eq!(best_match("Nobody", &v(&["Zett7abyte", ""])), None);
}

#[test]
fn name_reader_settles() {
    // A row's name only changes once the new name is read twice.
    let reader = NameReader::with_ocr(log(), None);
    let mut seen = Vec::new();
    for got in ["A", "B", "A", "B", "B", ""] {
        reader.take(&vec![got.to_string(); 8], "card".into());
        seen.push(reader.names().0[0].clone());
    }
    assert_eq!(seen, ["A", "A", "A", "A", "B", "B"]);
}

#[test]
fn spectated_row() {
    let names: Vec<String> = ["a", "b", "c", "d", "Huke", "Shotzzy", "Mercules", "Dashy"].iter().map(|s| s.to_string()).collect();
    assert_eq!(scanner::spectated_row(&(0..8).map(|i| i == 2).collect::<Vec<_>>(), &names, ""), 2);
    // No row lit (or two): the player card's name says.
    assert_eq!(scanner::spectated_row(&[false; 8], &names, "SHOTZZY"), 5);
    assert_eq!(scanner::spectated_row(&[false; 8], &names, ""), -1);
}

#[test]
fn cams_match_players() {
    assert_eq!(cams::clean_cam_name(" Shotzzy#1234567 ").unwrap(), "Shotzzy");
    assert!(cams::clean_cam_name("  ").is_err());
    let players = vec![
        json!({"team": "right", "slot": 2, "name": "SHOTZZY", "also": []}),
        json!({"team": "left", "slot": 4, "name": "BigR3aL", "also": ["Scrap", "BigR3aL"]}),
        json!({"team": "left", "slot": 1, "name": "Zett7abyte", "also": []}),
    ];
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let got = cams::match_players(&v(&["Shotzzy", "Scrap", "someone"]), &players, &json!({}));
    assert_eq!(got["Shotzzy"]["slot"], 2);
    assert_eq!((&got["Scrap"]["team"], &got["Scrap"]["slot"]), (&json!("left"), &json!(4))); // (by the roster link)
    assert!(!got.contains_key("someone"));
    // Picked by hand wins.
    let got = cams::match_players(&v(&["Shotzzy", "someone"]), &players, &json!({"Zett7abyte": "someone"}));
    assert_eq!(got["someone"]["slot"], 1);
    let hub = cams::Hub::new(log());
    hub.poll("cam1", Some(&json!("Scrap")), Some(&json!("C615")), 0.0).unwrap();
    let pubs = hub.publishers(&players, &json!({}));
    assert_eq!((&pubs[0]["riot_id"], &pubs[0]["player"]["name"]), (&json!("Scrap"), &json!("BigR3aL")));
}

#[test]
fn frames_scaled_to_1080p() {
    let big = resize_nearest(&demo_frame(), 2560, 1440);
    assert_eq!(hud(&to_reference(&big), &defaults()), "on");
}

#[test]
fn window_title() {
    let title = "C\u{200b}a\u{200b}l\u{200b}l\u{200b} \u{200b}o\u{200b}f\u{200b} \u{200b}D\u{200b}u\u{200b}t\u{200b}y\u{200b}®\u{200b}\u{200b}\u{200b}";
    assert_eq!(normalise_title(title), "call of duty");
    assert!(normalise_title(title).contains(&normalise_title("Call of Duty")));
}

// --- PostgameTests ------------------------------------------------------------------

const TRUTH: [[[i64; 6]; 4]; 2] = [
    [[17, 10, 6, 1866, 12, 6], [21, 11, 8, 2398, 16, 5], [11, 10, 6, 1805, 10, 4], [23, 4, 4, 2188, 21, 10]],
    [[6, 19, 5, 1188, 2, 1], [10, 18, 1, 1038, 5, 2], [11, 18, 5, 1490, 6, 2], [7, 18, 3, 1262, 3, 2]],
];

fn truth() -> Vec<Vec<[Option<i64>; 6]>> {
    TRUTH.iter().map(|t| t.iter().map(|r| r.map(Some)).collect()).collect()
}

fn sample() -> Image {
    Image::open(&postgame::sample(&web())).unwrap().convert(Mode::RGB)
}

fn read(frame: &Image) -> Option<Value> {
    postgame::read(frame, None).unwrap()
}

#[test]
fn adds_up() {
    let got = read(&to_reference(&sample())).unwrap();
    assert_eq!(check(&got), None);
    // A 1 read as 7: the top team has more kills than the bottom team died.
    let mut bad = got.clone();
    bad["teams"][0]["players"][0]["kills"] = json!(77);
    assert!(check(&bad).unwrap().contains("misread"));
}

#[test]
fn saved_scoreboards() {
    // Every real scoreboard kept in tests/fixtures/scoreboards (a picture and
    // the .json of what it says) still reads right.
    let folder = fixtures().join("scoreboards");
    let mut names: Vec<String> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".png")).collect();
    names.sort();
    for name in names {
        let want: Value = serde_json::from_slice(&std::fs::read(folder.join(format!("{}.json", &name[..name.len() - 4]))).unwrap()).unwrap();
        let got = read(&to_reference(&Image::open(&folder.join(&name)).unwrap().convert(Mode::RGB))).unwrap();
        assert_eq!(numbers(&got), numbers(&want["read"]), "{name}");
    }
}

#[test]
fn keeps_scoreboards() {
    let tmp = tempfile::tempdir().unwrap();
    let mut saver = ScoreboardSaver::new(tmp.path().to_path_buf(), log());
    saver.keep = 2;
    saver.every = 0.0;
    let frame = Image::new_rgb(1920, 1080, [0, 0, 0]);
    for _ in 0..3 {
        saver.forget();
        assert!(saver.save(&frame, Some(&json!({"teams": []})), None).is_some());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let pngs = std::fs::read_dir(tmp.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".png")).count();
    assert_eq!(pngs, 2);
}

#[test]
fn reads_the_scoreboard() {
    let shot = sample();
    assert_eq!(numbers(&read(&to_reference(&shot)).unwrap()), truth());
    // Played at other resolutions (the picture's scaled to 1080p), or a JPG.
    for (w, h) in [(1280, 720), (1366, 768), (1680, 1050), (2560, 1440), (3840, 2160)] {
        let got = read(&to_reference(&shot.resize(w, h, Filter::Bilinear))).unwrap();
        assert_eq!(numbers(&got), truth(), "{w}x{h}");
    }
    let tmp = tempfile::tempdir().unwrap();
    let jpg = tmp.path().join("shot.jpg");
    shot.save_jpeg(&jpg, 60).unwrap();
    assert_eq!(numbers(&read(&load_picture(&std::fs::read(&jpg).unwrap()).unwrap()).unwrap()), truth());
    // Not the end-of-game scoreboard: the caster HUD, or nothing.
    let caster = Image::open(&web().join("assets").join("demo").join("game.png")).unwrap().convert(Mode::RGB);
    assert!(read(&to_reference(&caster)).is_none());
    assert!(read(&demo_frame()).is_none());
    assert!(read(&Image::new_rgb(1920, 1080, [0, 0, 0])).is_none());
}

#[test]
fn other_sizes_scaled_smoothly() {
    // A 900p picture (sharpened by the game's scaler) misread a "10/18"
    // scaled the pixel-picking way; scaled by averaging it reads.
    let shot = sample();
    for (w, h) in [(1600, 900), (1280, 720), (2560, 1440), (3840, 2160)] {
        for how in [Filter::Lanczos, Filter::Bilinear] {
            let got = read(&smooth_reference(&shot.resize(w, h, how))).unwrap();
            assert_eq!(numbers(&got), truth(), "{w}x{h} {how:?}");
        }
    }
}

/// A reading (as scan() gives) of numbers [[(K, D, A, DMG, NTK, STREAK)]].
fn fake(nums: &[Vec<[i64; 6]>]) -> Value {
    let teams: Vec<Value> = nums
        .iter()
        .map(|team| {
            let players: Vec<Value> = team
                .iter()
                .map(|row| {
                    let mut p = serde_json::Map::new();
                    for (k, v) in NUMBERS.iter().zip(row) {
                        p.insert(k.to_string(), json!(v));
                    }
                    p.insert("name".into(), json!(""));
                    p.insert("sure".into(), Value::Object(NUMBERS.iter().map(|k| (k.to_string(), json!(0.9))).collect()));
                    Value::Object(p)
                })
                .collect();
            json!({"name": "", "players": players})
        })
        .collect();
    json!({"errors": [], "teams": teams})
}

fn t_vec() -> Vec<Vec<[i64; 6]>> {
    TRUTH.iter().map(|t| t.to_vec()).collect()
}

#[test]
fn votes_outvote_a_misread() {
    let l = log();
    let mut tally = Tally::new();
    let mut bad = t_vec();
    bad[0][0][3] = 1886; // (damage 1866 read as 1886 once)
    bad[1][2][0] = 17; // (kills 11 read as 17 once)
    for n in [t_vec(), bad, t_vec()] {
        tally.add(&fake(&n), None);
    }
    let (picked, wrong, unsure) = tally.result(&l);
    assert_eq!(numbers(&picked), truth());
    assert!(wrong.is_empty());
    assert!(unsure.is_empty());
    // A look where a row didn't show (the screen sliding in) doesn't shift the rows under it.
    let mut gap = fake(&t_vec());
    for t in gap["teams"].as_array_mut().unwrap() {
        for (r, p) in t["players"].as_array_mut().unwrap().iter_mut().enumerate() {
            p["row"] = json!(r);
        }
    }
    gap["teams"][0]["players"].as_array_mut().unwrap().remove(1);
    tally.add(&gap, None);
    assert_eq!(numbers(&tally.result(&l).0), truth());
    assert!(tally.agreement(&fake(&t_vec())) > 0.99);
    assert!(tally.agreement(&fake(&[vec![[30, 30, 30, 3000, 0, 0]; 4], vec![[30, 30, 30, 3000, 0, 0]; 4]])) < 0.2);
}

#[test]
fn numbers_put_right_so_they_add_up() {
    let l = log();
    let mut tally = Tally::new();
    // A non-traded kills count misread as more than the kills (12 -> 18), read
    // that way more often than right: the next most voted fixes it.
    let mut bad = t_vec();
    bad[0][0][4] = 18;
    for n in [bad.clone(), bad, t_vec()] {
        tally.add(&fake(&n), None);
    }
    let (picked, wrong, _) = tally.result(&l);
    assert_eq!(numbers(&picked), truth());
    assert!(wrong.is_empty());
    // Top team's kills more than the bottom team died: a 7 for a 1 (11 -> 77) twice.
    let mut tally = Tally::new();
    let mut bad = t_vec();
    bad[0][2][0] = 77;
    for n in [bad.clone(), bad.clone(), t_vec()] {
        tally.add(&fake(&n), None);
    }
    assert_eq!(numbers(&tally.result(&l).0), truth());
    // Nothing to put it right with: it doesn't go out.
    let mut tally = Tally::new();
    tally.add(&fake(&bad), None);
    tally.add(&fake(&bad), None);
    assert!(!tally.result(&l).1.is_empty());
    assert!(!problems(&json!({"teams": [{"players": [{"kills": 3, "streak": 5}]}]})).is_empty());
}

struct NoNames;

impl Names for NoNames {
    fn ocr(&self) -> Option<OcrRef> {
        None
    }
    fn live(&self) -> Vec<String> {
        vec![String::new(); 8]
    }
}

fn result_numbers(r: &serde_json::Map<String, Value>) -> Vec<Vec<[Option<i64>; 6]>> {
    numbers(&json!({"teams": [r["left"], r["right"]]}))
}

#[test]
fn reader_votes_over_looks() {
    let cfg = json!({"left": {"name": ""}, "right": {"name": ""}});
    let frame = to_reference(&sample());
    let mut smudged = frame.clone();
    let line = find_lines(&frame)[0];
    for y in line + 20..line + 48 {
        for x in 1100..1194 {
            let i = (y * 1920 + x) * 3;
            for c in &mut smudged.data[i..i + 3] {
                *c /= 3; // (a dimmed damage cell)
            }
        }
    }
    let (frame, smudged) = (Arc::new(frame), Arc::new(smudged));
    let reader = PostgameReader::new(None, log());
    reader.look(&frame, &cfg, &NoNames, 100.0).unwrap();
    assert!(reader.result().is_none()); // (one look isn't enough)
    reader.look(&smudged, &cfg, &NoNames, 101.0).unwrap();
    reader.look(&frame, &cfg, &NoNames, 102.0).unwrap();
    let r = reader.result().unwrap();
    assert_eq!(result_numbers(&r), truth());
    assert_eq!(r["looks"], 3);
    // Another game's scoreboard (seen twice) starts the votes again.
    let other: Vec<Vec<[i64; 6]>> = vec![
        TRUTH[0].iter().map(|&[k, d, a, dmg, n, s]| [k + 1, d, a, dmg + 100, n, s]).collect(),
        TRUTH[1].iter().map(|&[k, d, a, dmg, n, s]| [k, d + 1, a, dmg + 100, n, s]).collect(),
    ];
    // (postgame.scan replaced: look_got is look after the scan)
    reader.look_got(Some(fake(&other)), &frame, &cfg, &NoNames, 103.0);
    assert_eq!(reader.result().unwrap()["left"]["players"][0]["kills"], 17); // (one look: maybe a bad one)
    for t in [104.0, 105.0] {
        reader.look_got(Some(fake(&other)), &frame, &cfg, &NoNames, t);
    }
    assert_eq!(reader.result().unwrap()["left"]["players"][0]["kills"], 18, "{}", reader.status());
    // The screen away a while: the next one's read from scratch. (look()'s
    // forgetting, then the scan replaced)
    reader.look(&Arc::new(Image::new_rgb(1920, 1080, [0, 0, 0])), &cfg, &NoNames, 200.0).unwrap();
    reader.look_got(Some(fake(&other)), &frame, &cfg, &NoNames, 200.0);
    assert_eq!(reader.tally_frames(), Some(1));
}

#[test]
fn sides() {
    let mut teams = json!({"teams": [{"name": "ST. CLAIR COLLEGE", "players": [{"name": "JayK", "kills": 1}]},
                                     {"name": "BALDWIN W. UNIVERSITY", "players": [{"name": "", "kills": 2}]}]});
    let m = json!({"left": {"name": "Baldwin Wallace"}, "right": {"name": "St. Clair College"}});
    let live = |a: [&str; 8]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let got = assign(&teams, &m, &live(["", "", "", "", "Jayk", "", "", ""]));
    assert_eq!((&got["right"]["players"][0]["kills"], &got["left"]["players"][0]["kills"]), (&json!(1), &json!(2)));
    // No team names: by the players' names (the in-game scoreboards: left team first).
    let m = json!({"left": {"name": ""}, "right": {"name": ""}});
    teams["teams"][0]["name"] = json!("");
    teams["teams"][1]["name"] = json!("");
    let got = assign(&teams, &m, &live(["Ace", "", "", "", "JAYK", "", "", ""]));
    assert_eq!(got["right"]["players"][0]["name"], "JayK");
    assert_eq!(got["left"]["players"][0]["name"], "Ace"); // (named from the scoreboard)
    assert_eq!(assign(&teams, &m, &live([""; 8]))["left"]["players"][0]["kills"], 1); // (else top = left)
}

#[cfg(windows)]
#[test]
fn names_with_text_recognition() {
    let Ok(ocr) = scc_codhud::names::make_ocr() else { return };
    let got = postgame::read(&to_reference(&sample()), Some(&*ocr)).unwrap().unwrap();
    let want = [["JayK", "JWill", "AriseJJ", "A47"], ["ForfeitDesert61", "IceDagger", "HoT0wn", "Pointbreak"]];
    let mut right = 0;
    for (t, w) in want.iter().enumerate() {
        for (i, n) in w.iter().enumerate() {
            if same_player(n, got["teams"][t]["players"][i]["name"].as_str().unwrap_or("")) {
                right += 1;
            }
        }
    }
    assert!(right >= 6, "{got}");
    let top = got["teams"][0]["name"].as_str().unwrap_or("").to_string();
    assert!(same_player(&top, "ST. CLAIR COLLEGE") || top.to_uppercase().contains("CLAIR"));
}

#[test]
fn cam_name_hash_only_on_the_last_line() {
    // (Python's re.sub(r"\s*#.*$", "", text): "$" is the end, or before a final newline)
    assert_eq!(cams::clean_cam_name("Shotzzy #12\n").unwrap(), "Shotzzy");
    assert_eq!(cams::clean_cam_name("a#1\nb").unwrap(), "a#1\nb");
    assert_eq!(cams::clean_cam_name("a\n  #1").unwrap(), "a");
    assert_eq!(cams::clean_cam_name("a\nb #1\n").unwrap(), "a\nb");
}
