//! Port of apps/gfxengine/tests/test_gfx.py: MediaTests, StatsTests,
//! RosterLinkTests, HeadshotTests, PicturesTests, GlobalTests, TimerTests.

use scc_gfxengine::stats::{self, Stats};
use scc_gfxengine::teams::{player_named, trim_photo, Teams};
use scc_gfxengine::{globalcfg as gc, media};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

fn table(rows: Vec<Vec<String>>) -> HashMap<String, String> {
    rows.into_iter().skip(1).map(|r| (r[0].clone(), r[1].clone())).collect()
}

fn no_names() -> Map<String, Value> {
    Map::new()
}

fn names(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[test]
fn media_png_sequence_to_see_through_video_and_stinger_cut() {
    if media::ffmpeg_path().is_none() {
        eprintln!("no ffmpeg: skipped");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..12u32 {
        let mut im = image::RgbaImage::new(64, 36);
        for (x, _y, p) in im.enumerate_pixels_mut() {
            *p = if i >= 6 {
                image::Rgba([0, 100, 50, 255])
            } else if x < 10 * i + 1 {
                image::Rgba([250, 200, 20, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            };
        }
        im.save(tmp.path().join(format!("f{:06}.png", i))).unwrap();
    }
    let out = media::convert(&tmp.path().join("f%06d.png"), &tmp.path().join("out"), Some(true), Some(12.0), &|_| {}, true).unwrap();
    assert!(out.to_string_lossy().ends_with(".webm"));
    let info = media::probe(&out);
    assert_eq!(info["alpha"], true, "{}", info);
    assert!(media::playable(&out, Some(&info)));
    let cut = media::stinger_cut(&out).expect("a cut");
    assert!(cut > 300 && cut < 700, "{}", cut);
}

#[test]
fn stats_games_to_one_table() {
    let f = json!({"LEFT P1 NAME": "Owen", "LEFT P1 AGENT": "Jett", "LEFT P1 K": "12", "LEFT P1 D": "4", "LEFT P1 A": "3", "LEFT P1 FK": "2",
                   "RIGHT P1 NAME": "Sam", "RIGHT P1 K": "5", "RIGHT P1 D": "9", "SCORE LEFT": "7"});
    let val = stats::read("valorant", &f);
    let t = table(stats::rows(val.as_ref(), true, &names(json!({"left": "SCC"})), "auto", None, &Value::Null));
    assert_eq!((t["Status"].as_str(), t["Left score"].as_str(), t["Left player 1"].as_str(), t["Left player 1 stat 2"].as_str()), ("LIVE", "7", "Owen", "4"));
    assert_eq!((t["MVP"].as_str(), t["MVP team"].as_str(), t["MVP K/D"].as_str(), t["Stat 1 title"].as_str()), ("Owen", "SCC", "3.00", "KILLS"));
    assert_eq!(
        (t["Left player 1 stat 1"].as_str(), t["Left stat 3"].as_str(), t["Row 4 title"].as_str(), t["MVP row 4"].as_str(), t["Left kills"].as_str(), t["Left total kills"].as_str()),
        ("12", "3", "FIRST KILLS", "2", "7", "12")
    );
    let pics = table(stats::rows(val.as_ref(), true, &no_names(), "auto", None, &json!({"team": {"left": "champion"}, "player": {"left": "headshot"}})));
    assert_eq!((pics["Left player 1 champion"].as_str(), pics["MVP champion"].as_str()), ("agents/Jett.png", "agents/Jett.png"));
    let look = |_side: &str, name: &str| Some(json!({"name": name, "photo": "photos/owen.png"}));
    let pics = table(stats::rows(val.as_ref(), true, &no_names(), "auto", Some(&look), &json!({"team": {"left": "headshot"}, "player": {"left": "headshot"}})));
    assert_eq!((pics["Left player 1 headshot"].as_str(), pics["Left player 1 champion"].as_str(), pics["MVP champion"].as_str()), ("photos/owen.png", "", ""));
    let pics = table(stats::rows(val.as_ref(), true, &no_names(), "auto", None, &Value::Null));
    assert_eq!((pics["Left player 1 headshot"].as_str(), pics["Left player 1 champion"].as_str()), ("", "agents/Jett.png"));
    let mut old = val.clone().unwrap();
    old["left"]["players"][0]["icon"] = json!("");
    let pics = table(stats::rows(Some(&old), false, &no_names(), "auto", None, &Value::Null));
    assert_eq!((pics["Left player 1 champion"].as_str(), pics["MVP champion"].as_str()), ("agents/Jett.png", "agents/Jett.png"));
    let lol = stats::read("lol", &json!({"P1 NAME": "A", "P1 KDA": "3/1/7", "KILLS LEFT": 3})).unwrap();
    assert_eq!((lol["left"]["players"][0]["stats"].clone(), lol["left"]["score"].clone()), (json!([3, 1, 7]), json!(3)));
    let rl = table(stats::rows(stats::read("rl", &json!({"left_p1_name": "B", "left_p1_goals": 2})).as_ref(), false, &no_names(), "auto", None, &Value::Null));
    assert_eq!((rl["Status"].as_str(), rl["Stat 1 title"].as_str(), rl["Left player 1 stat 1"].as_str()), ("FINAL", "GOALS", "2"));
    assert!(stats::read("valorant", &json!({"SCORE LEFT": 3})).is_none());
    assert!(stats::read("cod", &f).is_none());
    let mut lf = json!({"P1 NAME": "A", "P1 KDA": "3/1/7", "P1 CS": "210", "P1 GOLD RAW": "9800", "P6 NAME": "B", "P6 KDA": "1/3/0"});
    let t = table(stats::rows(stats::read("lol", &lf).as_ref(), true, &no_names(), "auto", None, &Value::Null));
    assert_eq!(
        (t["Stat 1 title"].as_str(), t["Row 4 title"].as_str(), t["Left player 1 stat 1"].as_str(), t["Left player 1 stat 3"].as_str(), t["MVP row 4"].as_str(), t["Left kills"].as_str(), t["Right kills"].as_str()),
        ("K/D/A", "GOLD", "3/1/7", "–", "9.8K", "3", "1")
    );
    let mut old = stats::read("lol", &lf).unwrap();
    for side in ["left", "right"] {
        for p in old[side]["players"].as_array_mut().unwrap() {
            p.as_object_mut().unwrap().shift_remove("values");
        }
    }
    assert_eq!(table(stats::rows(Some(&old), false, &no_names(), "auto", None, &Value::Null))["MVP row 3"], "–");
    lf["P1 DMG"] = json!("23456");
    assert_eq!(table(stats::rows(stats::read("lol", &lf).as_ref(), false, &no_names(), "auto", None, &Value::Null))["MVP row 3"], "23,456");
    let of = json!({"left_p1_name": "Ana", "left_p1_hero": "Ana", "left_p1_hero_icon": "http://localhost:8785/heroes/ana",
                    "left_p1_kills": 4, "left_p1_deaths": 2, "left_p1_damage": 3000, "left_p1_healing": 12345,
                    "left_p2_name": "Rein", "left_p2_kills": 20, "left_p2_damage": 15000, "left_score": 1});
    let t = table(stats::rows(stats::read("overwatch", &of).as_ref(), false, &no_names(), "auto", None, &json!({"left": "champion"})));
    assert_eq!((t["Stat 1 title"].as_str(), t["Stat 2 title"].as_str(), t["Stat 3 title"].as_str(), t["Row 4 title"].as_str()), ("DMG", "KILLS", "DEATHS", "HEALING"));
    assert_eq!(
        (t["Left stat 1"].as_str(), t["Left player 1 stat 1"].as_str(), t["Left player 1 character"].as_str(), t["Left player 1 champion"].as_str()),
        ("18,000", "3,000", "Ana", "http://localhost:8785/heroes/ana")
    );
    assert_eq!((t["MVP"].as_str(), t["MVP row 1"].as_str(), t["Game"].as_str()), ("Rein", "15,000", "Overwatch"));
    let t = table(stats::rows(stats::read("overwatch", &of).as_ref(), false, &no_names(), "left 1", None, &Value::Null));
    assert_eq!(t["MVP row 4"], "12,345");
    let mut cf = json!({"left_p1_ign": "JayK", "left_p1_name": "Jay K", "right_p1_ign": "IceDagger"});
    assert!(stats::read("cod", &cf).is_none());
    let more = json!({"postgame": 1, "stats_final": 1, "left_p1_kills": 17, "left_p1_deaths": 10, "left_p1_assists": 6,
                      "left_p1_damage": 1866, "left_p2_ign": "A47", "left_p2_kills": 23, "left_p2_deaths": 4,
                      "left_p2_assists": 4, "left_p2_damage": 2188, "right_p1_kills": 10, "right_p1_deaths": 18,
                      "right_p1_assists": 1, "right_p1_damage": 1038});
    for (k, v) in more.as_object().unwrap() {
        cf[k] = v.clone();
    }
    let t = table(stats::rows(stats::read("cod", &cf).as_ref(), false, &no_names(), "auto", None, &Value::Null));
    assert_eq!((t["Stat 1 title"].as_str(), t["Stat 2 title"].as_str(), t["Stat 3 title"].as_str()), ("K/D/A", "DMG", "K/D"));
    assert_eq!((1..5).map(|i| t[&format!("Row {} title", i)].clone()).collect::<Vec<_>>(), vec!["KILLS", "DEATHS", "ASSISTS", "DMG"]);
    assert_eq!(
        (t["Left player 1"].as_str(), t["Left player 1 stat 1"].as_str(), t["Left player 1 stat 2"].as_str(), t["Left stat 1"].as_str(), t["Left stat 2"].as_str()),
        ("JayK", "17/10/6", "1,866", "40/14/10", "4,054")
    );
    assert_eq!((t["MVP"].as_str(), t["MVP row 1"].as_str(), t["MVP row 4"].as_str(), t["Game"].as_str()), ("A47", "23", "2,188", "Call of Duty"));
    let d = tempfile::tempdir().unwrap();
    let s = Stats::open(d.path());
    assert!(s.update("CoD HUD", "cod", &cf));
    assert!(!s.live());
}

#[test]
fn stats_player_stats_pick_and_roster() {
    let team = json!({"players": [{"name": "Owen Parker", "ign": "Owen", "country": "ca", "photo": "library/teams/players/o.png"},
                                  {"name": "Sam Lee", "ign": "Sammy", "country": "", "photo": ""}]});
    let f = json!({"LEFT P1 NAME": "owen#NA1", "LEFT P1 K": "12", "LEFT P2 NAME": "Sammy", "LEFT P2 K": "20",
                   "RIGHT P1 NAME": "Zed", "RIGHT P1 K": "15"});
    let look = |side: &str, name: &str| if side == "left" { player_named(&team, name) } else { None };
    let st = stats::read("valorant", &f);
    let auto = table(stats::rows(st.as_ref(), true, &no_names(), "auto", Some(&look), &Value::Null));
    assert_eq!((auto["MVP"].as_str(), auto["MVP name"].as_str(), auto["MVP picked"].as_str(), auto["MVP headshot shown"].as_str()), ("Sammy", "Sam Lee", "auto", ""));
    let mine = table(stats::rows(st.as_ref(), true, &no_names(), "left 1", Some(&look), &Value::Null));
    assert_eq!(
        (mine["MVP name"].as_str(), mine["MVP flag"].as_str(), mine["MVP headshot"].as_str(), mine["MVP stat 1"].as_str()),
        ("Owen Parker", "flags/ca.svg", "library/teams/players/o.png", "12")
    );
    let other = table(stats::rows(st.as_ref(), true, &no_names(), "right 1", Some(&look), &Value::Null));
    assert_eq!((other["MVP name"].as_str(), other["MVP flag shown"].as_str()), ("Zed", ""));
    assert_eq!((mine["Left player 1"].as_str(), mine["Left player 1 ID"].as_str(), mine["Left player 2"].as_str()), ("Owen Parker", "owen#NA1", "Sam Lee"));
    assert!(player_named(&team, "Sam Lee").is_none());
    let gone = table(stats::rows(st.as_ref(), true, &no_names(), "right 4", Some(&look), &Value::Null));
    assert_eq!(gone["MVP"], "Sammy");
    assert_eq!(table(stats::rows(None, false, &no_names(), "auto", None, &Value::Null))["MVP headshot shown"], "1");
}

#[test]
fn stats_champion_or_headshot() {
    let team = json!({"players": [{"name": "Owen Parker", "ign": "Owen", "country": "ca", "photo": "library/teams/players/o.png"}]});
    let icon = "https://ddragon.leagueoflegends.com/cdn/15.20.1/img/champion/Ahri.png";
    let f = json!({"P1 NAME": "Owen", "P1 KDA": "5/1/2", "P1 CHAMPION ICON": icon, "P6 NAME": "Zed", "P6 KDA": "1/5/0"});
    let look = |side: &str, name: &str| if side == "left" { player_named(&team, name) } else { None };
    let st = stats::read("lol", &f);
    let heads = table(stats::rows(st.as_ref(), true, &no_names(), "auto", Some(&look), &json!({"left": "headshot"})));
    assert_eq!(
        (heads["Left player 1 headshot"].as_str(), heads["Left player 1 champion"].as_str(), heads["MVP headshot shown"].as_str()),
        ("library/teams/players/o.png", "", "1")
    );
    let champs = table(stats::rows(st.as_ref(), true, &no_names(), "auto", Some(&look), &json!({"left": "champion"})));
    assert_eq!((champs["Left player 1 headshot"].as_str(), champs["Left player 1 champion"].as_str(), champs["MVP headshot"].as_str()), ("", icon, ""));
    assert_eq!(champs["MVP champion"], "https://ddragon.leagueoflegends.com/cdn/img/champion/tiles/Ahri_0.jpg");
}

#[test]
fn stats_kept_after_the_game() {
    let d = tempfile::tempdir().unwrap();
    let s = Stats::open(d.path());
    assert!(s.update("VAL HUD", "valorant", &json!({"LEFT P1 NAME": "Owen", "LEFT P1 K": 3})));
    assert!(!s.update("VAL HUD", "valorant", &json!({"LEFT P1 NAME": "Owen", "LEFT P1 K": 3})));
    assert!(!s.update("VAL HUD", "valorant", &json!({})));
    let again = Stats::open(d.path());
    assert!(!again.live());
    let t = table(again.rows(&no_names(), "auto", None, &Value::Null));
    assert_eq!((t["Status"].as_str(), t["Left player 1"].as_str()), ("FINAL", "Owen"));
    again.clear();
    assert_eq!(table(Stats::open(d.path()).rows(&no_names(), "auto", None, &Value::Null))["Status"], "");
}

#[test]
fn roster_link_save_ign_to_player() {
    let d = tempfile::tempdir().unwrap();
    let t = Teams::open(d.path(), true);
    t.save(&[json!({"name": "Saints", "game": "League of Legends", "players": [{"name": "Topablo", "ign": "Old"}, {"name": "Matty", "ign": "Pablo"}]})]).unwrap();
    let team = t.link("saints", "League of Legends", 0, &json!("Pablo")).unwrap().unwrap();
    let igns: Vec<Value> = team["players"].as_array().unwrap().iter().map(|p| p["ign"].clone()).collect();
    assert_eq!(igns, vec![json!("Pablo"), json!("")]);
    assert!(t.link("Saints", "", 5, &json!("x")).is_err());
}

#[test]
fn headshot_trimmed_to_the_player() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("p.png");
    let mut im = image::RgbaImage::new(400, 600);
    for (x, y, p) in im.enumerate_pixels_mut() {
        if (100..300).contains(&x) && (200..600).contains(&y) {
            *p = image::Rgba([200, 50, 50, 255]);
        }
    }
    im.save(&path).unwrap();
    assert!(trim_photo(&path));
    assert_eq!(image::image_dimensions(&path).unwrap(), (204, 402));
    assert!(!trim_photo(&path));
}

#[test]
fn pictures_team_and_player_stats_each_have_their_own() {
    let old = gc::clean(&json!({"pictures": {"left": "champion", "right": "headshot"}}))["pictures"].clone();
    assert_eq!(old["team"], old["player"]);
    assert_eq!(old["player"], json!({"left": "champion", "right": "headshot"}));
}

#[test]
fn global_sponsors_rotate() {
    let g = gc::clean(&json!({"sponsors": [{"logo": "a.png", "secs": 5}, {"logo": "b.png", "secs": 0}, {"secs": 3}], "sponsor_epoch": 100}));
    let secs: Vec<f64> = g["sponsors"].as_array().unwrap().iter().map(|s| s["secs"].as_f64().unwrap()).collect();
    assert_eq!(secs, vec![5.0, 1.0]);
    assert_eq!(gc::sponsor_now(&g, Some(102.0)), (0, 3.0));
    assert_eq!(gc::sponsor_now(&g, Some(105.5)).0, 1);
    assert_eq!(gc::sponsor_now(&g, Some(106.0)).0, 0);
    let mut changed = g.clone();
    changed["sponsors"] = json!([{"logo": "b.png", "secs": 4}]);
    let new = gc::sponsors_changed(&g, gc::clean(&changed));
    assert!(new["sponsor_epoch"].as_f64().unwrap() > 100.0);
    let rows = table(gc::rows(&new, "", None));
    assert_eq!((rows["Sponsor logo"].as_str(), rows["Sponsors"].as_str()), ("b.png", "1"));
    assert_eq!(rows["BG loop"], gc::DEFAULT_LOOP);
    let mut off = new.clone();
    off["bgloop"] = json!({"on": false});
    assert_eq!(table(gc::rows(&off, "", None))["BG loop"], "");
}

#[test]
fn global_footer_logos_white_switch() {
    let sp = json!([{"logo": "a.png", "secs": 5}, {"logo": "b.png", "secs": 5, "white": false}]);
    let g = gc::clean(&json!({"sponsors": sp}));
    assert_eq!(g["footer_white"], true);
    let col = |g: &Value| gc::sponsor_rows(g).into_iter().skip(1).map(|r| r[3].clone()).collect::<Vec<_>>();
    assert_eq!(col(&g), vec!["1", ""]);
    let mut o = g.clone();
    o["footer_white"] = json!(false);
    let off = gc::clean(&o);
    assert_eq!(off["footer_white"], false);
    assert_eq!(col(&off), vec!["", ""]);
    let whites: Vec<Value> = off["sponsors"].as_array().unwrap().iter().map(|s| s["white"].clone()).collect();
    assert_eq!(whites, vec![json!(true), json!(false)]);
}

#[test]
fn timer_start_pause_reset_and_count_down() {
    let num = |v: Value| v.as_f64().unwrap();
    let t = gc::clean(&json!({}))["timer"].clone();
    let t = gc::timer_action(&t, "start", None, None, Some(100.0)).unwrap();
    assert_eq!(num(gc::timer_now(&t, Some(165.0))), 65.0);
    let t = gc::timer_action(&t, "toggle", None, None, Some(165.0)).unwrap();
    assert_eq!((num(t["started"].clone()), num(gc::timer_now(&t, Some(999.0)))), (0.0, 65.0));
    let t = gc::timer_action(&t, "reset", None, None, Some(170.0)).unwrap();
    assert_eq!(num(t["secs"].clone()), 0.0);
    let five = json!(gc::parse_secs(&json!("5:00")).unwrap());
    let t = gc::timer_action(&t, "set", Some(&five), Some(&json!(true)), Some(200.0)).unwrap();
    let t = gc::timer_action(&t, "start", None, None, Some(200.0)).unwrap();
    assert_eq!(num(gc::timer_now(&t, Some(230.0))), 270.0);
    assert_eq!(num(gc::timer_now(&t, Some(900.0))), 0.0);
    assert!(!gc::timer_running(&t, Some(900.0)));
    let t = gc::timer_action(&t, "toggle", None, None, Some(900.0)).unwrap();
    assert_eq!(num(gc::timer_now(&t, Some(910.0))), 290.0);
    assert_eq!(gc::parse_secs(&json!("1:02:03")).unwrap(), 3723.0);
    let rows = table(gc::rows(&json!({"timer": t}), "", None));
    assert_eq!(rows["Timer down"], "1");
    assert_eq!(rows["Timer secs"].parse::<f64>().unwrap(), 300.0);
}
