//! apps/r6hud/tests/test_r6.py's logic tests (SidesTests, MapBansTests,
//! ConfigUpgradeTests, StatsTests, ScoreboardTests, NamelessRowTests) and
//! test_camlinks.py's CamLinkTests. The tests that run a whole HUD are in
//! tests/app.rs.

use parking_lot::Mutex;
use scc_r6hud::cams::{cam_links, clean_link};
use scc_r6hud::config::{Config, Dirs};
use scc_r6hud::mapbans::{self, Art, CURRENT_POOL};
use scc_r6hud::reader::{map_over_n, parse_score, parse_timer, sides, sides_n};
use scc_r6hud::scoreboard::{self, sample_rows, sample_teams, ORDER};
use scc_r6hud::stats::{self, Stats};
use scc_shared::boardwatch::BoardWatch;
use scc_shared::ocrtable::Row;
use serde_json::{json, Value};
use std::sync::Arc;

// --- SidesTests ---------------------------------------------------------------

#[test]
fn swap_after_six_rounds() {
    assert_eq!(sides_n("attack", 0, 0), "attack");
    assert_eq!(sides_n("attack", 3, 2), "attack"); // round 6
    assert_eq!(sides_n("attack", 4, 2), "defence"); // round 7
    assert_eq!(sides_n("defence", 5, 6), "attack"); // round 12
}

#[test]
fn overtime_swaps_every_round() {
    assert_eq!(sides_n("attack", 6, 6), "attack");
    assert_eq!(sides_n("attack", 7, 6), "defence");
    assert_eq!(sides_n("attack", 7, 7), "attack");
    let ot = |l: i64, r: i64| sides("attack", &json!(l), &json!(r), &json!(6), &json!(7), "defence").unwrap();
    assert_eq!(ot(6, 6), "defence");
    assert_eq!(ot(7, 6), "attack");
}

#[test]
fn map_over() {
    assert!(map_over_n(7, 3, 7));
    assert!(map_over_n(4, 7, 7));
    assert!(!map_over_n(6, 6, 7));
    assert!(!map_over_n(7, 6, 7)); // overtime: first to 8
    assert!(map_over_n(8, 6, 7));
    assert!(map_over_n(7, 8, 7));
}

#[test]
fn parse() {
    assert_eq!(parse_score(" 4 "), Some(4));
    assert_eq!(parse_score("O"), Some(0));
    assert_eq!(parse_score("abc"), None);
    assert_eq!(parse_timer("1:19"), "1:19");
    assert_eq!(parse_timer("0.07"), "0:07");
    assert_eq!(parse_timer("45"), "0:45");
    assert_eq!(parse_timer(""), "");
}

// --- MapBansTests ---------------------------------------------------------------

fn base_cfg() -> Value {
    json!({"match": {"best_of": 3}, "map_bans": {"pool": null, "custom": [], "team_a": "left", "results": {}}})
}

fn veto(cfg: &mut Value, bo: u8, maps: &[&str], sides: &[(usize, &str)]) {
    let steps: Vec<Value> = maps
        .iter()
        .enumerate()
        .map(|(i, m)| json!({"map": m, "side": sides.iter().find(|s| s.0 == i).map_or("", |s| s.1)}))
        .collect();
    cfg["map_bans"][format!("bo{bo}")] = json!({ "steps": steps });
}

#[test]
fn four_bans_before_the_first_pick() {
    for bo in [1u8, 3, 5] {
        let acts: Vec<&str> = mapbans::order(bo).iter().map(|s| s.0).collect();
        assert_eq!(&acts[..4], ["ban"; 4], "{bo}");
        assert_eq!(acts.len(), if bo == 1 { 8 } else { 9 });
    }
    let acts = |bo| mapbans::order(bo).iter().map(|s| s.0).collect::<Vec<_>>();
    assert_eq!(acts(3), ["ban", "ban", "ban", "ban", "pick", "pick", "ban", "ban", "decider"]);
    assert_eq!(acts(5), ["ban", "ban", "ban", "ban", "pick", "pick", "pick", "pick", "decider"]);
}

#[test]
fn current_pool() {
    assert_eq!(mapbans::pool(&base_cfg()).len(), 9);
    let dirs = Dirs::default_dirs();
    let art = Art { dirs: &dirs };
    for m in CURRENT_POOL {
        assert!(art.path(m).is_some(), "no picture of {m}");
    }
}

#[test]
fn decider_is_the_map_left_and_sides() {
    let p = CURRENT_POOL;
    let mut cfg = base_cfg();
    veto(&mut cfg, 3, &p[..8], &[(4, "defence")]);
    let st = mapbans::steps(&cfg, 3);
    assert_eq!(st[8]["map"], p[8]);
    assert_eq!(st[8]["auto"], true);
    // A's pick: B (right) picks the side; A gets the overtime side.
    assert_eq!(st[4]["team"], "left");
    assert_eq!(st[4]["side_team"], "right");
    assert_eq!(st[4]["ot_team"], "left");
    let ms = mapbans::maps(&cfg, 3);
    assert_eq!(ms.iter().map(|m| m["map"].clone()).collect::<Vec<_>>(), vec![json!(p[4]), json!(p[5]), json!(p[8])]);
    assert_eq!(ms[0]["start"], json!({"right": "defence", "left": "attack"}));
    assert_eq!(ms[2]["decider"], true);
    assert_eq!(ms[2]["side_team"], "left"); // (Team A unless set)
}

#[test]
fn results_and_current_map() {
    let p = CURRENT_POOL;
    let mut cfg = base_cfg();
    veto(&mut cfg, 3, &p[..8], &[]);
    cfg["map_bans"]["results"] = json!({"1": {"left": 7, "right": 4}});
    let ms = mapbans::maps(&cfg, 3);
    assert_eq!(ms[0]["winner"], "left");
    assert_eq!(mapbans::current(&cfg, 3).unwrap()["n"], 2);
}

#[test]
fn maps_and_picks_set_by_hand() {
    let p = CURRENT_POOL;
    let mut cfg = base_cfg();
    veto(&mut cfg, 3, &p[..8], &[]);
    cfg["map_bans"]["picks"] = json!({"1": {"map": "Oregon", "by": "right"}, "2": {"by": "decider"}, "3": {"map": "Not a map", "by": "left"}});
    let ms = mapbans::maps(&cfg, 3);
    let t = |m: &Value| (m["map"].clone(), m["picked_by"].clone(), m["decider"].clone());
    assert_eq!(t(&ms[0]), (json!("Oregon"), json!("right"), json!(false)));
    assert_eq!((ms[0]["veto_map"].clone(), ms[0]["veto_by"].clone()), (json!(p[4]), json!("left")));
    assert_eq!(t(&ms[1]), (json!(p[5]), Value::Null, json!(true)));
    assert_eq!(t(&ms[2]), (json!(p[8]), json!("left"), json!(false))); // (unknown map: the veto's)
    cfg["map_bans"]["picks"] = json!({"1": {"map": "", "by": ""}});
    let m0 = &mapbans::maps(&cfg, 3)[0];
    assert_eq!((m0["map"].clone(), m0["picked_by"].clone()), (json!(p[4]), json!("left")));
}

// --- ConfigUpgradeTests ------------------------------------------------------------

#[test]
fn cam_moves_down_only_if_never_moved() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("config.json");
    std::fs::write(&path, json!({"overlay": {"layout": {"v": 1, "bar_y": 58, "cam_x": 812, "cam_y": 856, "cam_w": 296, "cam_h": 166}}}).to_string()).unwrap();
    let lay = Config::open(&path).get()["overlay"]["layout"].clone();
    assert_eq!((lay["cam_y"].clone(), lay["v"].clone(), lay["names_y"].clone()), (json!(878), json!(2), json!(56)));
    std::fs::write(&path, json!({"overlay": {"layout": {"v": 1, "cam_x": 700, "cam_y": 900, "cam_w": 296, "cam_h": 166}}}).to_string()).unwrap();
    let lay = Config::open(&path).get()["overlay"]["layout"].clone();
    assert_eq!((lay["cam_x"].clone(), lay["cam_y"].clone()), (json!(700), json!(900)));
}

#[test]
fn reading_boxes_move_only_if_never_moved() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("config.json");
    std::fs::write(
        &path,
        json!({"reader": {"score_left": {"x": 812, "y": 14, "w": 70, "h": 52, "enabled": true},
                          "score_right": {"x": 1000, "y": 30, "w": 70, "h": 52, "enabled": true}}})
        .to_string(),
    )
    .unwrap();
    let rd = Config::open(&path).get()["reader"].clone();
    assert_eq!((rd["score_left"]["x"].clone(), rd["score_left"]["y"].clone()), (json!(846), json!(62)));
    assert_eq!((rd["score_right"]["x"].clone(), rd["score_right"]["y"].clone()), (json!(1000), json!(30)));
}

#[test]
fn unreadable_settings_are_set_aside() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("config.json");
    std::fs::write(&path, "{nope").unwrap();
    let c = Config::open(&path);
    assert_eq!(c.get()["http_port"], 8786);
    let kept = std::fs::read_dir(d.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("config.json.broken-"));
    assert!(kept);
    assert!(!path.exists());
}

// --- StatsTests -------------------------------------------------------------------

/// A round in r6-dissect's shape: kills [(killer, victim, time)].
fn rnd(kills: &[(&str, &str, f64)], plants: &[&str]) -> Value {
    let names = ["a1", "a2", "a3", "a4", "a5", "b1", "b2", "b3", "b4", "b5"];
    let mut feed: Vec<Value> =
        kills.iter().map(|(k, v, t)| json!({"type": "Kill", "username": k, "target": v, "timeInSeconds": t, "headshot": false})).collect();
    feed.extend(plants.iter().map(|u| json!({"type": "DefuserPlantComplete", "username": u, "timeInSeconds": 10})));
    json!({"players": names.iter().map(|n| json!({"username": n, "teamIndex": if n.starts_with('a') { 0 } else { 1 },
                                                 "operator": if n.starts_with('a') { "Ash" } else { "Mute" }})).collect::<Vec<_>>(),
           "stats": names.iter().map(|n| json!({"username": n, "score": 100, "assists": 0})).collect::<Vec<_>>(),
           "matchFeedback": feed})
}

fn of<'a>(s: &'a [(Value, stats::RoundPlayer)], u: &str) -> &'a stats::RoundPlayer {
    &s.iter().find(|(x, _)| x == u).unwrap().1
}

#[test]
fn round_entry_kost_trade() {
    // a1 kills b1 (entry), b2 kills a1 (a trade), a2 trades b2 within 10 s;
    // a3 kills b4 much later (not traded); a5 plants.
    let s = stats::round_stats(&rnd(&[("a1", "b1", 150.0), ("b2", "a1", 140.0), ("a2", "b2", 135.0), ("a3", "b4", 60.0)], &["a5"])).unwrap();
    assert_eq!(of(&s, "a1").entry_kills, 1);
    assert_eq!(of(&s, "b1").entry_deaths, 1);
    assert_eq!(of(&s, "a1").kost, 1); // a kill (and traded)
    assert_eq!(of(&s, "b1").kost, 1); // died, traded by b2
    assert_eq!(of(&s, "b4").kost, 0); // died, not traded
    assert_eq!(of(&s, "b3").kost, 1); // survived
    assert_eq!(of(&s, "a5").plants, 1);
    assert_eq!(of(&s, "a1").op, "Ash");
}

#[test]
fn match_and_eps() {
    let total = stats::match_stats(&[rnd(&[("a1", "b1", 150.0)], &[]), rnd(&[("a1", "b2", 150.0), ("b3", "a1", 100.0)], &[])]).unwrap();
    let mut a1 = total.iter().find(|(u, _)| u == "a1").unwrap().1.clone();
    let t = |k: &str| a1[k].as_i64().unwrap();
    assert_eq!((t("kills"), t("deaths"), t("rounds"), t("entry_kills")), (2, 1, 2, 2));
    assert_eq!(stats::kd(&a1), "2-1");
    assert_eq!(stats::entry(&a1), "2/0");
    assert_eq!(stats::kost(&a1), "100%");
    assert_eq!(stats::kpr(&a1), "1.00");
    assert!(stats::eps(&a1) > 100);
    a1["eps"] = json!(77);
    assert_eq!(stats::eps(&a1), 77); // typed in wins
}

#[test]
fn series_adds_maps_up() {
    let p = |name: &str, k: i64, r: i64, eps: Value| {
        let mut b = stats::blank_player(json!(name));
        b["kills"] = json!(k);
        b["rounds"] = json!(r);
        b["kost_rounds"] = json!(r);
        b["eps"] = eps;
        b["ops"] = json!([["Ash", 1]]);
        b
    };
    let (mut m1, mut m2) = (stats::blank_map(), stats::blank_map());
    m1["left"][0] = p("Rexen", 9, 10, json!(100));
    m2["left"][0] = p("rexen", 3, 10, json!(50));
    let s = stats::series(&json!({"maps": {"1": m1, "2": m2}})).unwrap();
    assert_eq!(s["left"][0]["kills"], 12);
    assert_eq!(s["left"][0]["eps"], 75);
    assert_eq!(s["left"][0]["ops"], json!([["Ash", 2]]));
}

#[test]
fn typed_in() {
    let tmp = tempfile::tempdir().unwrap();
    let st = Stats::at(&tmp.path().join("stats.json"));
    st.set_player(1, &json!("left"), &json!(0), &json!({"name": "Rexen", "kills": "5", "ops": "Ash, Thermite", "eps": ""})).unwrap();
    assert_eq!(st.get()["maps"]["1"]["left"][0]["ops"], json!([["Ash", 1], ["Thermite", 1]]));
    // (saved, and read back the same)
    let again = Stats::at(&tmp.path().join("stats.json"));
    assert_eq!(again.get(), st.get());
    assert_eq!(st.set_player(1, &json!("up"), &json!(0), &json!({})).unwrap_err().to_string(), "which player?");
    assert_eq!(st.set_player(1, &json!("left"), &json!(0), &json!({"kills": "x"})).unwrap_err().to_string(), "kills: type a number");
}

// --- ScoreboardTests --------------------------------------------------------------

fn rows_of(teams: &[Vec<(String, Vec<i64>)>]) -> Vec<Row> {
    sample_rows(teams, 300.0, 340.0, 600.0, &[1080.0, 1190.0, 1270.0, 1350.0, 1450.0])
}

fn order() -> Vec<String> {
    ORDER.iter().map(|s| s.to_string()).collect()
}

#[test]
fn columns_from_where_they_stand() {
    let teams = scoreboard::parse(&rows_of(&sample_teams()), 1920.0, &order())["teams"].clone();
    assert_eq!(teams[0].as_array().unwrap().len(), 5);
    assert_eq!(teams[1].as_array().unwrap().len(), 5);
    assert_eq!(teams[0][0], json!({"name": "Rexen", "score": 3120, "kills": 14, "assists": 3, "deaths": 6}));
    assert_eq!(teams[1][4], json!({"name": "P9", "score": 860, "kills": 4, "assists": 0, "deaths": 11}));
}

#[test]
fn a_number_not_read_and_an_icon_before() {
    let mut rows = rows_of(&sample_teams());
    rows[2].nums[2] = (None, 1270.0); // (Canadian's assists not read)
    rows[3].nums.insert(0, (Some(1), 1000.0)); // (an icon read as a 1, in one row only)
    let teams = scoreboard::parse(&rows, 1920.0, &order())["teams"].clone();
    assert!(teams[0][2]["assists"].is_null());
    assert_eq!(teams[0][2]["kills"], 7);
    assert_eq!(teams[0][3]["score"], 1500);
}

#[test]
fn other_order_and_side_by_side() {
    let order = scoreboard::order_of(&json!("kills, assists, deaths, score"));
    assert_eq!(order, ["kills", "assists", "deaths", "score"]);
    assert_eq!(scoreboard::order_of(&json!("nonsense")), ORDER.to_vec());
    let st = sample_teams();
    let re = |t: &Vec<(String, Vec<i64>)>| -> Vec<(String, Vec<i64>)> { t.iter().map(|(n, v)| (n.clone(), vec![v[1], v[2], v[3], v[0]])).collect() };
    let (a, b) = (re(&st[0]), re(&st[1]));
    let mut rows = sample_rows(&[a], 300.0, 340.0, 100.0, &[300.0, 360.0, 420.0, 520.0]);
    for (i, mut r) in sample_rows(&[b], 300.0, 340.0, 1000.0, &[1260.0, 1320.0, 1380.0, 1480.0]).into_iter().enumerate() {
        r.y = 300.0 + i as f64 * 54.0;
        rows.push(r);
    }
    let teams = scoreboard::parse(&rows, 1920.0, &order)["teams"].clone();
    assert_eq!(teams[0][0], json!({"name": "Rexen", "kills": 14, "assists": 3, "deaths": 6, "score": 3120}));
    assert_eq!(teams[1][0], json!({"name": "Guardz", "kills": 12, "assists": 4, "deaths": 7, "score": 2890}));
}

#[test]
fn into_the_maps_stats() {
    let teams = scoreboard::parse(&rows_of(&sample_teams()), 1920.0, &order())["teams"].clone();
    let tmp = tempfile::tempdir().unwrap();
    let st = Stats::at(&tmp.path().join("stats.json"));
    st.set_player(2, &json!("left"), &json!(0), &json!({"name": "Guardz", "kost_rounds": 8, "ops": "Ash"})).unwrap();
    // (the top table's players are the right team's)
    st.read_board(&teams, &json!({"left": ["guardz", "hashom-7"], "right": ["Rexen"]}), &json!(2), 12).unwrap();
    let m = st.map(2);
    assert_eq!(m["source"], "scoreboard on screen");
    let g = m["left"].as_array().unwrap().iter().find(|p| p["name"] == "Guardz").unwrap().clone();
    let gi = |k: &str| g[k].as_i64().unwrap();
    assert_eq!((gi("kills"), gi("assists"), gi("deaths"), gi("score"), gi("rounds")), (12, 4, 7, 2890, 12));
    assert_eq!(gi("kost_rounds"), 8); // (typed: kept)
    assert_eq!(g["ops"], json!([["Ash", 1]]));
    assert!(stats::kost_known(&g));
    let r = m["right"][0].clone();
    assert_eq!((r["name"].clone(), r["kills"].clone()), (json!("Rexen"), json!(14)));
    assert!(!stats::kost_known(&r));
    assert_eq!(stats::kost(&r), "-");
    // EPS without KOST: kills and survival, same scale
    let want = stats::py_round(100.0 * (0.45 * (14.0 / 12.0 / 0.75) + 0.20 * (6.0 / 12.0 / 0.40)) / 0.65);
    assert_eq!(stats::eps(&r), want);
    assert!(st.status().contains("scoreboard"));
    // The same read again changes nothing; a new map starts empty.
    st.read_board(&teams, &json!({"left": ["guardz"]}), &json!(2), 12).unwrap();
    assert_eq!(st.map(2)["left"].as_array().unwrap().iter().filter(|p| p["name"] != "").count(), 5);
    let ser = stats::series(&st.get()).unwrap();
    assert!(!stats::kost_known(ser["right"].as_array().unwrap().iter().find(|p| p["name"] == "Rexen").unwrap()));
}

#[test]
fn watch_takes_two_equal_reads() {
    let taken: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let reads = Arc::new(Mutex::new(
        vec![
            json!({"teams": [[1, 2, 3], [4, 5, 6]]}),
            json!({"teams": [[1, 2, 3], [4, 5, 7]]}),
            json!({"teams": [[1, 2, 3], [4, 5, 7]]}),
            json!({"teams": [[1, 2, 3], [4, 5, 7]]}),
            json!({"teams": [[], []]}),
            json!({"teams": [[1, 2]]}),
        ]
        .into_iter(),
    ));
    let t2 = taken.clone();
    let w: BoardWatch<&str> = BoardWatch::new(
        || (Some("pic"), String::new()),
        move |_| Ok(reads.lock().next().unwrap()),
        move |t| {
            t2.lock().push(t.clone());
            Some("took".into())
        },
        || true,
    );
    let got: Vec<bool> = (0..6).map(|_| w.step(None).unwrap()).collect();
    assert_eq!(got, [false, false, true, false, false, false]);
    assert_eq!(*taken.lock(), vec![json!([[1, 2, 3], [4, 5, 7]])]);
    assert!(w.status().contains("Watching"));
    let w2: BoardWatch<&str> = BoardWatch::new(|| (None, "No game window".into()), |_| Err("ZeroDivisionError".into()), |_| None, || true);
    assert!(!w2.step(None).unwrap());
    assert_eq!(w2.status(), "No game window");
}

// --- NamelessRowTests ---------------------------------------------------------------

#[test]
fn a_row_whose_name_wasnt_read() {
    let mut rows = rows_of(&sample_teams());
    rows[0].name = String::new(); // (Rexen's name not read)
    let teams = scoreboard::parse(&rows, 1920.0, &order())["teams"].clone();
    assert_eq!(teams[0][0], json!({"name": "", "score": 3120, "kills": 14, "assists": 3, "deaths": 6}));
    let tmp = tempfile::tempdir().unwrap();
    let st = Stats::at(&tmp.path().join("stats.json"));
    for (i, n) in ["Rexen", "Spoit", "Canadian", "Ambi", "Surf"].iter().enumerate() {
        st.set_player(1, &json!("left"), &json!(i), &json!({"name": n})).unwrap();
    }
    st.read_board(&teams, &json!({}), &json!(1), 10).unwrap();
    let left = st.map(1)["left"].clone();
    assert_eq!(left.as_array().unwrap().iter().map(|p| p["name"].clone()).collect::<Vec<_>>(), ["Rexen", "Spoit", "Canadian", "Ambi", "Surf"]);
    assert_eq!((left[0]["kills"].clone(), left[1]["kills"].clone()), (json!(14), json!(9)));
}

// --- test_camlinks.py: CamLinkTests ---------------------------------------------------

fn players() -> Vec<Value> {
    ["Shotzzy", "Dashy", "Pred", "BigR3aL", "Simp", "aBeZy", "Cellium", "Kenny"]
        .iter()
        .enumerate()
        .map(|(i, n)| json!({"team": if i < 4 { "left" } else { "right" }, "slot": i % 4 + 1, "name": n, "also": []}))
        .collect()
}

#[test]
fn clean_links() {
    assert_eq!(clean_link("vdo.ninja/?view=abc"), "https://vdo.ninja/?view=abc");
    assert_eq!(clean_link(" https://vdo.ninja/?view=abc "), "https://vdo.ninja/?view=abc");
    assert_eq!(clean_link("not a link"), "");
    assert_eq!(clean_link(""), "");
}

#[test]
fn matched_by_in_game_name() {
    let rows = cam_links(
        &json!([{"name": "Dashy", "link": "vdo.ninja/?view=d"},
                {"name": "kenny#1234", "link": "https://vdo.ninja/?view=k"},
                {"name": "Nobody", "link": "https://vdo.ninja/?view=n"},
                {"name": "", "link": "https://vdo.ninja/?view=x"},
                {"name": "Simp", "link": "nope"}]),
        &players(),
        &json!({}),
        &json!(["kenny"]),
    );
    let by = |rid: &str| rows.iter().find(|r| r["riot_id"] == rid).unwrap().clone();
    let mut ids: Vec<&str> = rows.iter().map(|r| r["riot_id"].as_str().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, ["Dashy", "Nobody", "Simp", "kenny"]); // (no name: left out)
    assert_eq!(by("Dashy")["player"], json!({"team": "left", "slot": 2, "name": "Dashy"}));
    assert_eq!(by("Dashy")["link"], "https://vdo.ninja/?view=d");
    assert_eq!(by("kenny")["player"]["slot"], 4);
    assert_eq!(by("kenny")["hidden"], true);
    assert_eq!(by("Dashy")["hidden"], false);
    assert!(by("Nobody")["player"].is_null());
    assert_eq!(by("Simp")["link"], "");
}

#[test]
fn picked_by_hand() {
    let rows = cam_links(&json!([{"name": "Cam A", "link": "https://vdo.ninja/?view=a"}]), &players(), &json!({"Pred": "Cam A"}), &json!([]));
    assert_eq!(rows[0]["player"]["name"], "Pred");
}
