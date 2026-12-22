//! Port of apps/owhud/tests/test_ow.py: the map veto rules (OWCS, NACE), the
//! pool, the heroes, the scoreboard reading (from words), the Workshop log,
//! and the web server (pages, series, observer client, stats, screenshot,
//! swap sides, Workshop log).

use scc_owhud::app::HudApp;
use scc_owhud::config::{self, Dirs};
use scc_owhud::scoreboard::{self, ReadError};
use scc_owhud::{heroes, maps, workshop};
use scc_shared::ocrtable::{self, W};
use serde_json::{json, Value};
use std::sync::Arc;

fn cfg(rules: &str, steps: &[&str], results: &[&str], first_to: i64, team_a: &str) -> Value {
    let st: Vec<Value> = steps.iter().map(|m| json!({"map": m})).collect();
    json!({"first_to": first_to, "left": {"name": "Saints"}, "right": {"name": "Hounds"},
           "map_bans": {"rules": rules, "team_a": team_a, "pool": null, "steps": st, "results": results}})
}

fn owcs(steps: &[&str], results: &[&str]) -> Value {
    cfg("owcs", steps, results, 3, "left")
}

fn modes_of(opts: &Value) -> std::collections::BTreeSet<String> {
    opts.as_array().unwrap().iter().map(|m| maps::mode_of(m.as_str().unwrap()).unwrap().to_string()).collect()
}

fn dirs() -> Dirs {
    Dirs::new(std::env::temp_dir().join("owhud-none"), scc_core::paths::part_web("owhud"))
}

// --- OWCS ------------------------------------------------------------------------

#[test]
fn map_one_is_control_picked_by_team_a() {
    let s = maps::steps(&cfg("owcs", &[], &[], 3, "right"));
    assert_eq!(s.len(), 5);
    assert_eq!((s[0]["action"].as_str(), s[0]["team"].as_str(), s[0]["mode"].as_str()), (Some("pick"), Some("right"), Some("control")));
    assert_eq!(s[0]["options"], json!(["Busan", "Ilios", "Oasis"]));
}

#[test]
fn loser_picks_from_a_mode_not_played() {
    let s = maps::steps(&owcs(&["Busan", "Midtown"], &["left", "left"]));
    assert_eq!(s[1]["team"], "right");
    assert_eq!(s[2]["team"], "right");
    let want: std::collections::BTreeSet<String> = ["escort", "push", "flashpoint"].iter().map(|s| s.to_string()).collect();
    assert_eq!(modes_of(&s[2]["options"]), want);
    assert!(maps::steps(&owcs(&["Busan"], &[]))[1]["team"].is_null());
}

#[test]
fn a_draw_adds_a_map_and_the_other_team_picks() {
    let s = maps::steps(&owcs(&["Busan", "Midtown"], &["left", "draw"]));
    assert_eq!(s.len(), 6);
    assert_eq!(s[1]["team"], "right");
    assert_eq!(s[2]["team"], "left");
}

#[test]
fn every_mode_once_then_again_and_no_map_twice() {
    let played = ["Busan", "Midtown", "Havana", "Runasapi", "Aatlis"];
    let s = maps::steps(&cfg("owcs", &played, &["left", "right", "left", "right", "draw"], 4, "left"));
    let sixth = &s[5];
    let all: std::collections::BTreeSet<String> = maps::MODES.iter().map(|s| s.to_string()).collect();
    assert_eq!(modes_of(&sixth["options"]), all);
    for p in played {
        assert!(!sixth["options"].as_array().unwrap().contains(&json!(p)));
    }
}

#[test]
fn series_score_and_end() {
    let c = owcs(&["Busan"], &["left", "left", "right", "left"]);
    let ser = maps::series(&c);
    assert_eq!(ser["score"], json!({"left": 3, "right": 1}));
    assert_eq!(ser["over"], true);
    assert_eq!(ser["winner"], "left");
    assert!(ser["current"].is_null());
    assert_eq!(maps::set_result(&c, "right", 1), vec!["left", "left", "right", "left"]);
    assert_eq!(maps::set_result(&c, "left", -1), vec!["left", "left", "right"]);
}

// --- NACE ------------------------------------------------------------------------

#[test]
fn bans_then_the_last_map_is_picked() {
    let s = maps::steps(&cfg("nace", &["Busan", "Ilios"], &[], 3, "left"));
    let at: Vec<(String, String)> = s[..3].iter().map(|x| (x["action"].as_str().unwrap().into(), x["team"].as_str().unwrap().into())).collect();
    assert_eq!(at, vec![("ban".into(), "left".into()), ("ban".into(), "right".into()), ("pick".into(), "left".into())]);
    assert_eq!((s[2]["map"].as_str(), s[2].get("auto")), (Some("Oasis"), Some(&json!(true))));
    let modes: Vec<&str> = s.iter().filter(|x| !x["map_no"].is_null()).map(|x| x["mode"].as_str().unwrap()).collect();
    assert_eq!(modes, vec!["control", "hybrid", "push", "flashpoint", "escort"]);
}

#[test]
fn tiebreakers_come_with_draws() {
    let s = maps::steps(&cfg("nace", &[], &["left", "draw", "right", "left", "right"], 3, "left"));
    let last = s.iter().rfind(|x| !x["map_no"].is_null()).unwrap();
    assert_eq!((last["action"].as_str(), last["mode"].as_str(), last["map_no"].as_i64()), (Some("decider"), Some("control"), Some(6)));
}

#[test]
fn graphic_shows_bans_picks_and_winners() {
    let v = maps::view(&dirs(), &cfg("nace", &["Busan", "Ilios"], &["right"], 3, "left"));
    let control = v["columns"][0]["maps"].as_array().unwrap();
    let got: Vec<(&str, &str)> = control.iter().map(|t| (t["map"].as_str().unwrap(), t["state"].as_str().unwrap())).collect();
    assert_eq!(got, vec![("Busan", "ban"), ("Ilios", "ban"), ("Oasis", "won")]);
    assert_eq!(control[2]["team"], "right");
    assert_eq!(control[0]["named"], true);
}

// --- the pool, the heroes ----------------------------------------------------------

#[test]
fn current_pool_has_three_maps_a_mode() {
    for (mode, names) in maps::CURRENT_POOL {
        assert_eq!(names.len(), 3);
        for n in names {
            assert_eq!(maps::mode_of(n), Some(mode));
        }
    }
    assert_eq!(maps::CURRENT_POOL.len(), maps::MODES.len());
}

#[test]
fn map_names_any_spelling() {
    assert_eq!(maps::find("esperanca"), Some("Esperança"));
    assert_eq!(maps::find("kings-row"), Some("King's Row"));
    assert_eq!(maps::slug("Watchpoint: Gibraltar"), "watchpoint-gibraltar");
}

#[test]
fn every_hero_once_with_a_role() {
    let names: Vec<&str> = heroes::all().collect();
    let mut u = names.clone();
    u.sort();
    u.dedup();
    assert_eq!(names.len(), u.len());
    assert!(names.len() >= 54);
    for h in ["D.Va", "Soldier: 76", "Lúcio", "Torbjörn", "Wuyang", "Jetpack Cat", "Domina"] {
        assert!(heroes::role_of(h).is_some(), "{}", h);
    }
}

#[test]
fn hero_names_any_spelling() {
    assert_eq!(heroes::find("soldier 76"), "Soldier: 76");
    assert_eq!(heroes::find("lucio"), "Lúcio");
    assert_eq!(heroes::find("DVA"), "D.Va");
    assert_eq!(heroes::find("nobody"), "");
    assert_eq!(heroes::slug("Soldier: 76"), "soldier-76");
}

// --- the scoreboard ------------------------------------------------------------------

/// A value on the test scoreboard (a number, a text like "11,234", or not read).
#[derive(Clone)]
pub enum N {
    I(i64),
    S(&'static str),
    No,
}

impl N {
    fn text(&self) -> Option<String> {
        match self {
            N::I(i) => Some(i.to_string()),
            N::S(s) => Some(s.to_string()),
            N::No => None,
        }
    }
}

type Team = Vec<(&'static str, Vec<N>)>;

fn teams() -> Vec<Team> {
    use N::*;
    vec![
        vec![
            ("Saint1", vec![I(22), I(5), I(6), S("11,234"), I(300), I(4000)]),
            ("Saint2", vec![I(10), I(0), I(4), S("5,000"), S("9,800"), I(0)]),
            ("Saint3", vec![I(1), I(2), I(3), I(400), I(0), I(0)]),
            ("Saint4", vec![I(0), I(0), I(0), I(0), I(0), I(0)]),
            ("Saint5", vec![I(3), I(3), I(3), I(3), I(3), I(3)]),
        ],
        vec![("Hound One", vec![I(7), I(8), I(9), S("12,000"), I(0), I(100)]), ("Hound2", vec![I(1), I(1), I(1), I(1), I(1), I(1)])],
    ]
}

/// `board(teams, ...)`: the words text recognition finds on a scoreboard.
fn board(teams: &[Team], x0: f64, y0: f64, header: bool, gap: f64, dx: f64) -> Vec<W> {
    let cols: Vec<f64> = [700.0, 780.0, 860.0, 960.0, 1080.0, 1200.0].iter().map(|x| x + dx).collect();
    let mut words = Vec::new();
    let mut y = y0;
    for team in teams {
        if header {
            for (t, x) in ["E", "A", "D", "DMG", "H", "MIT"].iter().zip(&cols) {
                words.push((t.to_string(), x - 8.0, y, 16.0, 18.0));
            }
        }
        for (i, (name, nums)) in team.iter().enumerate() {
            let ry = y + 40.0 + i as f64 * 50.0;
            for (j, part) in name.split_whitespace().enumerate() {
                words.push((part.to_string(), x0 + 70.0 * j as f64, ry, 60.0, 22.0));
            }
            for (v, x) in nums.iter().zip(&cols) {
                if let Some(t) = v.text() {
                    let n = t.chars().count() as f64;
                    words.push((t, x - 10.0 * n / 2.0, ry, 10.0 * n, 22.0));
                }
            }
        }
        y += gap;
    }
    words
}

fn std_board(t: &[Team]) -> Vec<W> {
    board(t, 300.0, 200.0, true, 330.0, 0.0)
}

#[test]
fn scoreboard_rows_and_columns() {
    let teams = scoreboard::parse(&std_board(&teams()), 1920.0, None)["teams"].clone();
    assert_eq!(teams[0].as_array().unwrap().len(), 5);
    assert_eq!(teams[1].as_array().unwrap().len(), 2);
    assert_eq!(teams[0][0], json!({"name": "Saint1", "kills": 22, "assists": 5, "deaths": 6, "damage": 11234, "healing": 300}));
    assert_eq!((teams[0][1]["healing"].as_i64(), teams[1][0]["name"].as_str(), teams[1][0]["damage"].as_i64()), (Some(9800), Some("Hound One"), Some(12000)));
}

#[test]
fn scoreboard_without_header_a_missing_number_is_none() {
    let mut t = teams();
    t[0][2] = ("Saint3", vec![N::I(1), N::No, N::I(3), N::I(400), N::I(0), N::I(0)]);
    let teams = scoreboard::parse(&board(&t, 300.0, 200.0, false, 330.0, 0.0), 1920.0, None)["teams"].clone();
    assert_eq!(teams[0][2], json!({"name": "Saint3", "kills": 1, "assists": null, "deaths": 3, "damage": 400, "healing": 0}));
    assert_eq!(teams[1][0]["damage"], 12000);
}

#[test]
fn scoreboard_tables_side_by_side() {
    let t = teams();
    let mut words = board(&t[..1], 40.0, 200.0, true, 330.0, -350.0);
    for w in board(&t[1..], 40.0, 200.0, true, 330.0, -350.0) {
        words.push((w.0, w.1 + 960.0, w.2, w.3, w.4));
    }
    let teams = scoreboard::parse(&words, 1920.0, None)["teams"].clone();
    let n0: Vec<&str> = teams[0].as_array().unwrap().iter().take(2).map(|p| p["name"].as_str().unwrap()).collect();
    let n1: Vec<&str> = teams[1].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!((n0, n1), (vec!["Saint1", "Saint2"], vec!["Hound One", "Hound2"]));
    assert_eq!(teams[1][0]["deaths"], 9);
}

#[test]
fn scoreboard_overwatch_layout_icons_and_ult_charge() {
    let t = teams();
    let mut words: Vec<W> = Vec::new();
    let rows: Vec<&(&str, Vec<N>)> = t[0].iter().chain(t[1].iter().take(2)).collect();
    for (i, (name, nums)) in rows.iter().enumerate() {
        let y = 220.0 + i as f64 * 66.0;
        words.push(("0".into(), 640.0, y, 12.0, 20.0));
        words.push((name.to_string(), 676.0, y, 120.0, 26.0));
        words.push(("8".into(), 880.0, y, 20.0, 20.0));
        words.push(("A".into(), 1370.0, y, 18.0, 18.0));
        for (v, x) in nums.iter().zip([940.0, 991.0, 1041.0, 1122.0, 1213.0, 1305.0]) {
            words.push((v.text().unwrap(), x - 10.0, y, 20.0, 20.0));
        }
    }
    let teams = scoreboard::parse(&words, 1920.0, None)["teams"].clone();
    assert_eq!(teams[0][0], json!({"name": "Saint1", "kills": 22, "assists": 5, "deaths": 6, "damage": 11234, "healing": 300}));
    assert_eq!((teams[1][0]["name"].as_str(), teams[1][0]["deaths"].as_i64()), (Some("Hound One"), Some(9)));
}

fn blank(name: &str, hero: &str) -> Value {
    json!({"name": name, "hero": hero, "kills": 0, "assists": 0, "deaths": 0, "damage": 0, "healing": 0})
}

#[test]
fn merge_matches_names_and_sides() {
    let cur = json!({"left": [blank("Hound2", "Ana"), blank("", ""), blank("", ""), blank("", ""), blank("", "")],
                     "right": [blank("saint2", ""), blank("Saint1", "Mercy"), blank("", ""), blank("", ""), blank("", "")]});
    let mut teams = scoreboard::parse(&std_board(&teams()), 1920.0, None)["teams"].as_array().unwrap().clone();
    teams[0][3]["kills"] = Value::Null;
    let (stats, info) = scoreboard::merge(&cur, &teams);
    assert_eq!(info["swapped"], true);
    let names: Vec<&str> = stats["right"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["saint2", "Saint1", "Saint3", "Saint4", "Saint5"]);
    assert_eq!((stats["right"][1]["hero"].as_str(), stats["right"][1]["damage"].as_i64()), (Some("Mercy"), Some(11234)));
    assert_eq!((stats["left"][0]["name"].as_str(), stats["left"][0]["hero"].as_str(), stats["left"][0]["kills"].as_i64()), (Some("Hound2"), Some("Ana"), Some(1)));
    assert_eq!(stats["left"][1]["name"], "Hound One");
    assert_eq!(info["missing"], json!(["Saint4 kills"]));
}

// --- the Workshop log ------------------------------------------------------------------

/// `stat(...)`: a ScrimTime player_stat line.
#[allow(clippy::too_many_arguments)]
fn stat(t: &str, rnd: i64, team: &str, name: &str, hero: &str, e: &str, d: &str, dmg: &str, heal: &str, off: &str, dfn: &str, played: &str) -> String {
    let mut vals: Vec<String> = vec![t.into(), rnd.to_string(), team.into(), name.into(), hero.into(), e.into(), "0".into(), d.into(), dmg.into(), "0".into(), dmg.into(), heal.into()];
    vals.extend(["0", "0", "0", "0"].iter().map(|s| s.to_string()));
    vals.push(dfn.into());
    vals.push(off.into());
    vals.extend(std::iter::repeat("0".to_string()).take(19));
    vals.push(played.into());
    format!("[00:10:00] ,player_stat,{}", vals.join(","))
}

pub fn log_text() -> String {
    let mut lines: Vec<String> = vec![
        "[00:00:00] ,match_start,0,Busan,Control,Team 1,Team 2".into(),
        "[00:00:01] ,round_start,0,1,0,0,0,0".into(),
        "[00:00:09] ,hero_spawn,0,Team 1,Saint1,Ana,0,0".into(),
        "[00:00:30] ,kill,30.5,Team 1,Saint1,Ana,Team 2,Hound1,Genji,Primary Fire,70,False,False,0,(1.0, 2.0, 3.0),(4.0, 5.0, 6.0)".into(),
        stat("200", 1, "Team 1", "Saint1", "Ana", "1", "1", "100", "2000", "1", "1", "200"),
        "[00:06:42] ,round_end,243.02,1,0,1,0,2,100,41.08,0".into(),
    ];
    for _ in 0..2 {
        lines.push(stat("400", 2, "Team 1", "Saint1", "Ana", "3", "2", "1000.4", "5000", "2", "3", "150"));
        lines.push(stat("400", 2, "Team 1", "Saint1", "Kiriko", "4", "1", "2000.2", "4000.6", "1", "1", "250"));
        lines.push(stat("400", 2, "Team 1", "Saint2", "Reinhardt", "9", "4", "9000", "0", "2", "0", "400"));
        lines.push(stat("400", 2, "Team 2", "Hound1", "Genji", "7", "5", "8000", "0", "3", "0", "400").replacen(",8000,", ",****0,", 1));
        lines.push(stat("400", 2, "Team 2", "Hound2", "Soldier: 76", "2", "6", "3000", "200", "1", "0", "400"));
    }
    lines.push("[00:13:00] ,round_end,400,2,0,2,0,0,100,37.92,0".into());
    lines.push("[00:13:00] ,match_end,400,2,2,0".into());
    lines.join("\n")
}

#[test]
fn workshop_last_map() {
    let m = workshop::parse(&log_text()).unwrap();
    assert_eq!((m["map"].as_str(), &m["teams"], &m["score"], &m["ended"]), (Some("Busan"), &json!(["Team 1", "Team 2"]), &json!([2, 0]), &json!(true)));
    assert_eq!(m["players"][0][0], json!({"name": "Saint1", "hero": "Kiriko", "kills": 7, "assists": 7, "deaths": 3, "damage": 3001, "healing": 9001}));
    assert_eq!((m["players"][0][1]["name"].as_str(), m["players"][0][1]["hero"].as_str(), m["players"][0][1]["kills"].as_i64()), (Some("Saint2"), Some("Reinhardt"), Some(9)));
    let (h1, h2) = (&m["players"][1][0], &m["players"][1][1]);
    assert_eq!((h1["name"].as_str(), h1["damage"].as_i64(), h2["hero"].as_str()), (Some("Hound1"), Some(8000), Some("Soldier: 76")));
}

#[test]
fn workshop_no_stats_yet_and_not_a_log() {
    let t = log_text();
    let l: Vec<&str> = t.split('\n').collect();
    let m = workshop::parse(&format!("{}\n{}", l[0], l[1])).unwrap();
    assert_eq!((&m["players"], &m["ended"]), (&json!([[], []]), &json!(false)));
    assert!(workshop::parse("hello").is_none());
}

#[test]
fn workshop_newest_log() {
    let d = tempfile::tempdir().unwrap();
    let ds = d.path().to_string_lossy().to_string();
    assert!(workshop::latest(&ds).is_none());
    for (i, name) in ["Log-2026-11-01-20-00-00.txt", "Log-2026-11-02-20-00-00.txt"].iter().enumerate() {
        let p = d.path().join(name);
        std::fs::write(&p, log_text()).unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000 + i as u64)).unwrap();
    }
    assert!(workshop::latest(&ds).unwrap().to_string_lossy().ends_with("Log-2026-11-02-20-00-00.txt"));
    assert_eq!(workshop::folder(&ds), ds);
}

// --- the web server ---------------------------------------------------------------------

pub struct Hud {
    pub app: Arc<HudApp>,
    pub dir: tempfile::TempDir,
    pub port: u16,
}

impl Drop for Hud {
    fn drop(&mut self) {
        self.app.stop();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub fn hud() -> Hud {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port();
    let d = Dirs::new(dir.path().to_path_buf(), scc_core::paths::part_web("owhud"));
    let store = config::open(&d.config_path());
    store.update(&json!({"http_port": port})).unwrap();
    let app = HudApp::new(store, d);
    app.heroes.disabled.store(true, std::sync::atomic::Ordering::SeqCst);
    scc_owhud::server::start(&app).unwrap();
    Hud { app, dir, port }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).proxy(None).build().new_agent()
}

impl Hud {
    fn get_raw(&self, path: &str) -> (u16, Vec<u8>) {
        let r = agent().get(&format!("http://127.0.0.1:{}{}", self.port, path)).call().unwrap();
        let s = r.status().as_u16();
        (s, r.into_body().read_to_vec().unwrap())
    }
    fn get(&self, path: &str) -> Vec<u8> {
        let (s, b) = self.get_raw(path);
        assert_eq!(s, 200, "{} {}", path, String::from_utf8_lossy(&b));
        b
    }
    fn get_json(&self, path: &str) -> Value {
        serde_json::from_slice(&self.get(path)).unwrap()
    }
    fn post_raw(&self, path: &str, body: &Value) -> (u16, Value) {
        let r = agent()
            .post(&format!("http://127.0.0.1:{}{}", self.port, path))
            .header("Content-Type", "application/json")
            .send(body.to_string().as_bytes())
            .unwrap();
        let s = r.status().as_u16();
        (s, serde_json::from_slice(&r.into_body().read_to_vec().unwrap()).unwrap_or(Value::Null))
    }
    fn post(&self, path: &str, body: Value) -> Value {
        let (s, v) = self.post_raw(path, &body);
        assert_eq!(s, 200, "{} {}", path, v);
        v
    }
}

#[test]
fn server_pages_and_series() {
    let h = hud();
    for path in ["/control", "/overlay", "/map-bans", "/map-art/busan", "/mapbans/topbar.png"] {
        assert!(!h.get(path).is_empty(), "{}", path);
    }
    h.post("/api/config", json!({"left": {"name": "Saints"}, "overlay": {"style": 3}}));
    h.post("/api/config", json!({"map_bans": {"steps": [{"map": "Oasis"}]}}));
    let state = h.post("/api/result", json!({"side": "left", "delta": 1}));
    assert_eq!(state["overlay"]["left"]["score"], 1);
    assert_eq!(state["overlay"]["map_no"], 2);
    let end = h.app.engine_snapshot()["game_end"].clone(); // (for the GFX Engine to save)
    assert_eq!((end["map"].as_str(), end["winner"].as_str()), (Some("Oasis"), Some("left")));
    let ov = h.get_json("/api/overlay");
    assert_eq!((ov["style"].as_i64(), ov["left"]["name"].as_str()), (Some(3), Some("Saints")));
    let bans = h.get_json("/api/map-bans");
    let oasis = bans["columns"][0]["maps"].as_array().unwrap().iter().find(|t| t["map"] == "Oasis").unwrap().clone();
    assert_eq!((oasis["state"].as_str(), oasis["team"].as_str()), (Some("won"), Some("left")));
    // Changing the rules starts a new veto; the scores stay.
    let state = h.post("/api/config", json!({"map_bans": {"rules": "nace"}}));
    assert_eq!(state["config"]["map_bans"]["steps"], json!([]));
    assert_eq!(state["overlay"]["left"]["score"], 1);
    let snap = h.app.engine_snapshot();
    assert_eq!(snap["fields"]["left_score"], 1);
    let paths: Vec<&str> = snap["hud"]["graphics"].as_array().unwrap().iter().map(|g| g["path"].as_str().unwrap()).collect();
    assert_eq!(paths, vec!["/overlay", "/map-bans?bg=0"]);
}

#[test]
fn server_observer_client() {
    let h = hud();
    for path in ["/start", "/observer", "/start?pick=1"] {
        assert!(String::from_utf8_lossy(&h.get(path)).contains("Observer"), "{}", path);
    }
    assert_eq!(h.post("/api/role", json!({"role": "gfx"}))["app"]["role"], "gfx");
    let check = h.get_json(&format!("/api/observer/check?url=127.0.0.1:{}", h.port));
    assert_eq!(check, json!({"ok": true, "overlay": format!("http://127.0.0.1:{}/overlay", h.port)}));
    let state = h.post("/api/role", json!({"role": "observer"}));
    assert_eq!(state["app"]["role"], "observer");
    assert!(state["app"].get("overlay_window").is_some());
    assert_eq!(h.get_json(&format!("/api/observer/check?url=127.0.0.1:{}", h.port))["ok"], false);
    h.post("/api/config", json!({"observer_url": "http://192.168.2.40:8785/overlay"}));
    assert_eq!(h.app.cfg()["observer_url"], "http://192.168.2.40:8785/overlay");
    assert_eq!(scc_owhud::overlay_window::gfx_base_url("192.168.2.40").unwrap(), "http://192.168.2.40:8785");
    assert!(String::from_utf8_lossy(&h.get("/overlay")).contains("fit"));
}

fn stand_in_reader() -> scc_owhud::app::ScreenshotReader {
    Arc::new(|_data: &[u8]| -> Result<Value, ReadError> { Ok(scoreboard::parse(&std_board(&teams()), 1920.0, None)) })
}

#[test]
fn server_stats_and_hero_pictures() {
    let h = hud();
    let players = json!([{"name": "Saint1", "hero": "soldier 76", "kills": "22", "deaths": 6, "assists": 5, "damage": 11234, "healing": 300},
                         {"name": "Saint2", "hero": "lucio", "healing": -4}]);
    let state = h.post("/api/stats", json!({"side": "left", "players": players}));
    let left = &state["stats"]["left"];
    assert_eq!(left.as_array().unwrap().len(), 5);
    assert_eq!(
        (left[0]["hero"].as_str(), left[0]["kills"].as_i64(), left[1]["hero"].as_str(), left[1]["healing"].as_i64()),
        (Some("Soldier: 76"), Some(22), Some("Lúcio"), Some(0))
    );
    let pics = h.dir.path().join("heroes");
    std::fs::create_dir_all(&pics).unwrap();
    std::fs::write(pics.join("soldier-76.png"), b"\x89PNG picture").unwrap();
    assert_eq!(h.get("/heroes/soldier-76"), b"\x89PNG picture");
    let f = h.app.engine_snapshot()["fields"].clone();
    assert_eq!(
        (f["left_p1_name"].as_str(), f["left_p1_hero"].as_str(), f["left_p1_damage"].as_i64(), f["left_p1_healing"].as_i64()),
        (Some("Saint1"), Some("Soldier: 76"), Some(11234), Some(300))
    );
    assert!(f["left_p1_hero_icon"].as_str().unwrap().ends_with("/heroes/soldier-76"));
    assert_eq!(f["left_p2_hero_icon"], "");
    // A screenshot (read by a stand-in for Windows' text recognition).
    *h.app.screenshot_reader.lock() = stand_in_reader();
    let state = h.post("/api/stats/screenshot", json!({"data": "data:image/png;base64,iVBORw0KGgo="}));
    assert_eq!(state["read"]["players"], 7);
    let l0 = &state["stats"]["left"][0];
    assert_eq!((l0["name"].as_str(), l0["hero"].as_str(), l0["damage"].as_i64()), (Some("Saint1"), Some("Soldier: 76"), Some(11234)));
    assert_eq!(state["stats"]["right"][0]["name"], "Hound One");
    let state = h.post("/api/stats", json!({"swap": true}));
    assert_eq!(state["stats"]["left"][0]["name"], "Hound One");
    h.post("/api/stats", json!({"swap": true}));
    // Swap sides: the teams, their maps won, Team A and their stats.
    h.post("/api/config", json!({"left": {"name": "Saints", "color": "#00ff00"}, "right": {"name": "Hounds", "color": "#00ccff"},
                                  "map_bans": {"steps": [{"map": "Busan"}], "results": ["left"]}}));
    let state = h.post("/api/swap", json!({}));
    let c = &state["config"];
    assert_eq!((c["left"]["name"].as_str(), c["left"]["color"].as_str(), c["right"]["name"].as_str()), (Some("Hounds"), Some("#00ccff"), Some("Saints")));
    assert_eq!((&c["map_bans"]["results"], c["map_bans"]["team_a"].as_str()), (&json!(["right"]), Some("right")));
    assert_eq!((state["overlay"]["right"]["score"].as_i64(), state["stats"]["right"][0]["name"].as_str()), (Some(1), Some("Saint1")));
    let state = h.post("/api/stats", json!({"clear": true}));
    assert_eq!((state["stats"]["right"][0]["name"].as_str(), state["stats"]["right"][0]["kills"].as_i64()), (Some("Saint1"), Some(0)));
}

#[test]
fn server_workshop_log() {
    let h = hud();
    h.post("/api/stats", json!({"side": "right", "players": [{"name": "Hound2"}]}));
    let logs = h.dir.path().join("logs");
    let ls = logs.to_string_lossy().to_string();
    let state = h.post("/api/stats/workshop", json!({"folder": ls}));
    assert_eq!((state["workshop"]["folder"].as_str(), &state["workshop"]["found"]), (Some(ls.as_str()), &json!(false)));
    assert_eq!(h.post_raw("/api/stats/workshop", &json!({})).0, 400);
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("Log-2026-11-16-20-00-00.txt"), log_text()).unwrap();
    let state = h.post("/api/stats/workshop", json!({}));
    assert_eq!(
        (state["read"]["file"].as_str(), state["read"]["map"].as_str(), state["read"]["players"].as_i64()),
        (Some("Log-2026-11-16-20-00-00.txt"), Some("Busan"), Some(4))
    );
    assert_eq!(state["read"]["swapped"], false);
    let (l, r) = (&state["stats"]["left"][0], &state["stats"]["right"][0]);
    assert_eq!((l["name"].as_str(), l["hero"].as_str(), l["healing"].as_i64()), (Some("Saint1"), Some("Kiriko"), Some(9001)));
    assert_eq!((r["name"].as_str(), r["hero"].as_str(), r["deaths"].as_i64()), (Some("Hound2"), Some("Soldier: 76"), Some(6)));
    assert_eq!(state["workshop"]["latest"], "Log-2026-11-16-20-00-00.txt");
    let state = h.post("/api/stats/workshop", json!({"text": log_text().replace("Saint2", "Saint9"), "name": "x.txt"}));
    assert!(state["stats"]["left"].as_array().unwrap().iter().any(|p| p["name"] == "Saint9"));
}

// --- the scoreboard read off the game's picture by itself (Tab) ---------------------------

#[test]
fn screen_read_quick_look_first() {
    use N::*;
    let mut full = teams()[..1].to_vec();
    full.push((1..=5).map(|i| (["Hound1", "Hound2", "Hound3", "Hound4", "Hound5"][i - 1], vec![I(i as i64), I(i as i64), I(i as i64), I(1000 + i as i64), I(0), I(0)])).collect());
    let pic = image::GrayImage::new(4, 4);
    let calls = std::sync::Mutex::new(0);
    let read = |_: &image::GrayImage| -> Result<Value, ReadError> {
        *calls.lock().unwrap() += 1;
        Ok(json!({"teams": [[1], [2]]}))
    };
    let one = vec![("Saint1", vec![I(22), I(5)])];
    let quick1 = |_: &image::GrayImage| Ok(std_board(std::slice::from_ref(&one)));
    assert_eq!(scoreboard::read_screen_with(&pic, &quick1, &read).unwrap(), json!({"teams": [[], []]}));
    assert_eq!(*calls.lock().unwrap(), 0);
    let fb = std_board(&full);
    assert_eq!(ocrtable::board_rows(&fb, 2), 10);
    let quick2 = |_: &image::GrayImage| Ok(fb.clone());
    assert_eq!(scoreboard::read_screen_with(&pic, &quick2, &read).unwrap(), json!({"teams": [[1], [2]]}));
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[test]
fn screen_read_taken_into_the_stats() {
    let d = tempfile::tempdir().unwrap();
    let dirs = Dirs::new(d.path().to_path_buf(), scc_core::paths::part_web("owhud"));
    let app = HudApp::new(config::open(&dirs.config_path()), dirs);
    assert_eq!(app.cfg()["screen_read"]["on"], true);
    assert_eq!(app.cfg()["workshop_auto"], true);
    assert!(!app.board_enabled());
    let teams = scoreboard::parse(&std_board(&teams()), 1920.0, None)["teams"].clone();
    let line = app.take_board(&teams).unwrap();
    assert!(line.contains("7 players"), "{}", line);
    assert_eq!(app.stats(None)["left"][0]["damage"], 11234);
    let f = app.engine_snapshot()["fields"].clone();
    assert_eq!((f["left_p1_name"].as_str(), f["left_p1_kills"].as_i64(), f["right_p1_damage"].as_i64()), (Some("Saint1"), Some(22), Some(12000)));
    app.stop();
}

#[test]
fn workshop_watch_reads_a_map_that_ends() {
    let d = tempfile::tempdir().unwrap();
    let logs = d.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    // (a map already over when the watch starts isn't read)
    std::fs::write(logs.join("Log-1.txt"), log_text()).unwrap();
    let dirs = Dirs::new(d.path().to_path_buf(), scc_core::paths::part_web("owhud"));
    let store = config::open(&dirs.config_path());
    store.update(&json!({"workshop_dir": logs.to_string_lossy()})).unwrap();
    let app = HudApp::new(store, dirs);
    app.watch_workshop();
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert_eq!(app.stats(None)["left"][0]["name"], "");
    let p = logs.join("Log-2.txt");
    std::fs::write(&p, log_text().replace("Busan", "Ilios")).unwrap();
    let f = std::fs::File::options().write(true).open(&p).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while std::time::Instant::now() < deadline && app.stats(None)["left"][0]["name"] == "" {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert_eq!(app.stats(None)["left"][0]["name"], "Saint1");
    // The map that ended goes to the GFX Engine; who won it comes with the result.
    let snap = app.engine_snapshot();
    assert_eq!((snap["game_end"]["winner"].as_str(), snap["game_end"]["fields"]["left_p1_name"].as_str()), (Some(""), Some("Saint1")));
    app.stop();
}
