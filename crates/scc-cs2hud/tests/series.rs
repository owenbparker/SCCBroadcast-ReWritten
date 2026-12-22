//! The series through what happens in a real match: the map's end counted
//! once whatever's pressed on the end screen, the teams swapped in Global
//! mid-series, the app started again, and CS2's console found by itself.

use scc_cs2hud::app::Cs2App;
use scc_cs2hud::config;
use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn app(dir: &Path) -> Arc<Cs2App> {
    Cs2App::new(config::open(&dir.join("config.json")), dir.to_path_buf(), dir.to_path_buf())
}

/// One GSI update: players 1-5 are CT, 6-10 T (or the other way round).
fn gsi(a: &Arc<Cs2App>, map: &str, phase: &str, round: i64, ct: i64, t: i64, flip: bool) {
    let mut players = Map::new();
    for i in 1..=10 {
        let team = if (i <= 5) != flip { "CT" } else { "T" };
        players.insert(
            format!("{}", 76561198000000000u64 + i),
            json!({"name": format!("P{i}"), "observer_slot": i, "team": team, "state": {"health": 100},
                   "match_stats": {"kills": i, "deaths": 1, "assists": 0}}),
        );
    }
    let body = json!({"auth": {"token": a.cfg()["gsi_token"]}, "map": {"name": map, "phase": phase, "round": round,
                      "team_ct": {"score": ct}, "team_t": {"score": t}},
                      "round": {"phase": if phase == "gameover" { "over" } else { "live" }}, "allplayers": players});
    a.gsi_post(&body).unwrap();
}

fn global(a: &Cs2App, left: (&str, i64), right: (&str, i64)) {
    let g = json!({"left": {"name": left.0, "score": left.1}, "right": {"name": right.0, "score": right.1}});
    a.engine_apply_global(&g, &|_: &str| Err("no pictures".to_string())).unwrap();
}

fn series(a: &Cs2App) -> (i64, i64) {
    let c = a.cfg();
    (c["series"]["left"].as_i64().unwrap(), c["series"]["right"].as_i64().unwrap())
}

fn left_side(a: &Cs2App) -> Value {
    a.sides(&a.live())["left"].clone()
}

#[test]
fn a_map_counts_once() {
    let d = tempfile::tempdir().unwrap();
    let a = app(d.path());
    global(&a, ("Alpha", 0), ("Bravo", 0));
    gsi(&a, "de_mirage", "live", 20, 12, 8, false);
    gsi(&a, "de_mirage", "gameover", 21, 13, 8, false);
    gsi(&a, "de_mirage", "gameover", 21, 13, 8, false);
    assert_eq!(series(&a), (1, 0));
    // Started again on the end screen.
    drop(a);
    let a = app(d.path());
    gsi(&a, "de_mirage", "gameover", 21, 13, 8, false);
    assert_eq!((series(&a), a.cfg()["maps_played"].as_array().unwrap().len()), ((1, 0), 1));
    // The same map again: counts again.
    gsi(&a, "de_mirage", "warmup", 0, 0, 0, false);
    gsi(&a, "de_mirage", "gameover", 21, 13, 8, false);
    assert_eq!(series(&a), (2, 0));
}

/// Swap sides on the end screen (the sides were the wrong way round): the
/// map is the other team's, not one more map.
#[test]
fn swapped_on_the_end_screen() {
    let d = tempfile::tempdir().unwrap();
    let a = app(d.path());
    global(&a, ("Alpha", 0), ("Bravo", 0));
    gsi(&a, "de_mirage", "live", 20, 12, 8, false);
    gsi(&a, "de_mirage", "gameover", 21, 13, 8, false);
    assert_eq!(series(&a), (1, 0));
    a.swap_by_hand().unwrap();
    gsi(&a, "de_mirage", "gameover", 21, 13, 8, false);
    let maps = a.cfg()["maps_played"].clone();
    assert_eq!((series(&a), maps.as_array().unwrap().len()), ((0, 1), 1));
    assert_eq!((&maps[0]["left"], &maps[0]["right"], &maps[0]["winner"], &maps[0]["left_name"]), (&json!(8), &json!(13), &json!("right"), &json!("Alpha")));
    a.swap_by_hand().unwrap();
    assert_eq!(series(&a), (1, 0));
}

/// The teams swapped in Global mid-series: the same teams, so their maps and
/// players stay with them.
#[test]
fn swapped_in_global() {
    let d = tempfile::tempdir().unwrap();
    let a = app(d.path());
    global(&a, ("Alpha", 0), ("Bravo", 0));
    gsi(&a, "de_mirage", "live", 20, 12, 8, false);
    gsi(&a, "de_mirage", "gameover", 21, 13, 8, false);
    gsi(&a, "de_nuke", "live", 5, 3, 2, false);
    assert_eq!(left_side(&a), "ct"); // (Alpha)
    global(&a, ("Bravo", 0), ("Alpha", 1));
    gsi(&a, "de_nuke", "live", 5, 3, 2, false);
    assert_eq!(left_side(&a), "t"); // (Bravo's players are the Ts)
    let m = a.cfg()["maps_played"][0].clone();
    assert_eq!((&m["left_name"], &m["left"], &m["right"], &m["winner"]), (&json!("Bravo"), &json!(8), &json!(13), &json!("right")));
    assert_eq!(m["players"]["right"].as_array().unwrap().len(), 5);
    assert_eq!(series(&a), (0, 1));
    // Halftime is still followed.
    gsi(&a, "de_nuke", "live", 13, 6, 6, true);
    assert_eq!(left_side(&a), "ct");
    // Really new teams: a new series.
    global(&a, ("Charlie", 0), ("Delta", 0));
    assert_eq!(a.cfg()["maps_played"], json!([]));
}

/// CS2's console is connected to by itself, and the settings run.
#[test]
fn the_console_is_found_by_itself() {
    let d = tempfile::tempdir().unwrap();
    let cs2 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let a = app(d.path());
    a.config.update(&json!({"http_port": 0, "cs2": {"netcon_port": cs2.local_addr().unwrap().port()}})).unwrap();
    a.start_server().unwrap();
    gsi(&a, "de_nuke", "live", 5, 3, 2, false);
    let (typed, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (c, _) = cs2.accept().unwrap();
        for l in BufReader::new(c).lines() {
            let _ = typed.send(l.unwrap_or_default());
        }
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(12)).unwrap(), "exec scc_observer");
    a.stop();
}
