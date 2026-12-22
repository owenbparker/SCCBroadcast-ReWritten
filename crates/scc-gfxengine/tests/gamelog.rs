//! Games saved by themselves, the averages and results made from them, and
//! End of stream (matchstats.rs, averages.rs, gamelog.rs).

mod common;

use common::{engine, table_json};
use scc_gfxengine::engine::Engine;
use serde_json::{json, Map, Value};
use std::sync::Arc;

const PC: &str = "127.0.0.1";

fn teams(e: &Engine, game: &str, l: &str, r: &str) {
    e.set_global(&json!({"best_of": 3, "left": {"name": l, "game": game, "score": 0}, "right": {"name": r, "game": game, "score": 0}})).unwrap();
}

/// A CS2 map: five a side, everyone on the left with `kills`, on the right with 10.
fn cs2_fields(kills: i64, adr: &str) -> Map<String, Value> {
    let mut f = Map::new();
    for (side, k) in [("left", kills), ("right", 10)] {
        for n in 1..=5 {
            f.insert(format!("{side}_p{n}_name"), json!(format!("{side}{n}")));
            f.insert(format!("{side}_p{n}_kills"), json!((k + n).to_string()));
            f.insert(format!("{side}_p{n}_deaths"), json!("10"));
            f.insert(format!("{side}_p{n}_assists"), json!("5"));
            f.insert(format!("{side}_p{n}_adr"), json!(adr));
            f.insert(format!("{side}_p{n}_hs_pct"), json!("50"));
        }
    }
    f
}

fn end(key: &str, l: i64, r: i64, names: [&str; 2], fields: Map<String, Value>) -> Value {
    json!({"key": key, "at": scc_core::util::now(), "map": "de_mirage", "mode": "", "score": {"left": l, "right": r},
           "winner": if l > r { "left" } else { "right" }, "teams": {"left": names[0], "right": names[1]}, "fields": fields})
}

fn send(e: &Engine, game: &str, series: (i64, i64), end: Value) {
    e.ingest(&json!({"source": format!("{game} HUD"), "game": game, "fields": {"a": 1}, "protocol": 1,
                     "series": {"left": {"score": series.0}, "right": {"score": series.1}}, "game_end": end}), PC).unwrap();
}

fn saves(e: &Engine) -> Vec<Value> {
    e.matches.all().to_vec()
}

fn tbl(e: &Engine, name: &str) -> std::collections::HashMap<String, String> {
    table_json(&e.data_snapshot()["tables"][name])
}

fn start(dir: &tempfile::TempDir) -> Arc<Engine> {
    let e = engine(dir.path(), false);
    teams(&e, "Counter-Strike 2", "SCC", "GMU");
    e
}

#[test]
fn a_game_saves_itself_once_and_updates() {
    let dir = tempfile::tempdir().unwrap();
    let e = start(&dir);
    send(&e, "cs2", (0, 0), Value::Null);
    let g1 = end("m1", 13, 7, ["SCC", "GMU"], cs2_fields(20, "90"));
    for _ in 0..3 {
        send(&e, "cs2", (1, 0), g1.clone());
    }
    let s = saves(&e);
    assert_eq!(s.len(), 1);
    assert_eq!((s[0]["winner"].as_str(), s[0]["map_name"].as_str(), s[0]["game"].as_str()), (Some("left"), Some("de_mirage"), Some("cs2")));
    assert_eq!(s[0]["left"]["score"], 1);
    assert_eq!(s[0]["stats"]["left"]["score"], 13);
    // a number read later: the same save
    send(&e, "cs2", (1, 0), end("m1", 13, 7, ["SCC", "GMU"], cs2_fields(21, "95")));
    let s = saves(&e);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0]["stats"]["left"]["players"][0]["stats"][0], 22);
    // the next match's teams don't take the last game's save with them
    teams(&e, "Counter-Strike 2", "SCC", "Fuel");
    send(&e, "cs2", (1, 0), end("m1", 13, 7, ["SCC", "Fuel"], cs2_fields(21, "96")));
    assert_eq!(saves(&e).len(), 1);
    assert_eq!(saves(&e)[0]["right"]["name"], "GMU");
    // still there, and still one, after a restart
    drop(e);
    let e = engine(dir.path(), false);
    send(&e, "cs2", (1, 0), g1);
    assert_eq!(saves(&e).len(), 1);
}

#[test]
fn the_huds_sides_can_be_the_other_way_round() {
    let dir = tempfile::tempdir().unwrap();
    let e = start(&dir);
    // the HUD has GMU on its left
    send(&e, "cs2", (0, 0), end("m1", 13, 7, ["GMU", "SCC"], cs2_fields(20, "90")));
    let r = saves(&e)[0].clone();
    assert_eq!(r["winner"], "right");
    assert_eq!(r["stats"]["right"]["players"][0]["name"], "left1");
    assert_eq!(r["map_score"], json!({"left": 7, "right": 13}));
    // swapped in the HUD afterwards: the players say which way round it is
    let mut f = Map::new();
    for (k, v) in cs2_fields(20, "91") {
        let k = if let Some(x) = k.strip_prefix("left") { format!("right{x}") } else { format!("left{}", k.strip_prefix("right").unwrap()) };
        f.insert(k, v);
    }
    send(&e, "cs2", (0, 0), end("m1", 7, 13, ["SCC", "GMU"], f));
    let r = saves(&e)[0].clone();
    assert_eq!((r["winner"].as_str(), &r["map_score"]), (Some("right"), &json!({"left": 7, "right": 13})));
    assert_eq!(r["stats"]["right"]["players"][0]["name"], "left1");
}

#[test]
fn swap_sides_on_the_end_screen_puts_the_save_right() {
    let dir = tempfile::tempdir().unwrap();
    let e = start(&dir);
    send(&e, "cs2", (0, 0), end("m1", 13, 7, ["SCC", "GMU"], cs2_fields(20, "90")));
    assert_eq!(saves(&e)[0]["winner"], "left");
    // the HUD had the two CS2 teams the wrong way round: the names stay, the rest turns
    let mut f = Map::new();
    for (k, v) in cs2_fields(20, "90") {
        let k = if let Some(x) = k.strip_prefix("left") { format!("right{x}") } else { format!("left{}", k.strip_prefix("right").unwrap()) };
        f.insert(k, v);
    }
    send(&e, "cs2", (0, 0), end("m1", 7, 13, ["SCC", "GMU"], f));
    let s = saves(&e);
    assert_eq!((s.len(), s[0]["winner"].as_str(), &s[0]["map_score"]), (1, Some("right"), &json!({"left": 7, "right": 13})));
    assert_eq!((s[0]["left"]["name"].as_str(), s[0]["stats"]["right"]["players"][0]["name"].as_str()), (Some("SCC"), Some("left1")));
}

#[test]
fn record_stats_off_and_deleted_games_stay_out() {
    let dir = tempfile::tempdir().unwrap();
    let e = start(&dir);
    e.set_global(&json!({"record_stats": false})).unwrap();
    let g1 = end("m1", 13, 7, ["SCC", "GMU"], cs2_fields(20, "90"));
    send(&e, "cs2", (0, 0), g1.clone());
    assert!(saves(&e).is_empty());
    e.set_global(&json!({"record_stats": true})).unwrap();
    send(&e, "cs2", (0, 0), Value::Null);
    send(&e, "cs2", (0, 0), g1); // (played while it was off: a scrim)
    assert!(saves(&e).is_empty());
    let g2 = end("m2", 13, 9, ["SCC", "GMU"], cs2_fields(15, "80"));
    send(&e, "cs2", (0, 0), g2.clone());
    let id = saves(&e)[0]["id"].as_str().unwrap().to_string();
    e.delete_match(&id).unwrap();
    send(&e, "cs2", (0, 0), Value::Null);
    send(&e, "cs2", (0, 0), g2);
    assert!(saves(&e).is_empty());
}

/// Two series: SCC 2-0 GMU (20 then 30 kills), then SCC 1-0 Fuel (40).
fn three_maps(e: &Engine) {
    send(e, "cs2", (0, 0), Value::Null);
    send(e, "cs2", (1, 0), end("m1", 13, 7, ["SCC", "GMU"], cs2_fields(20, "80")));
    send(e, "cs2", (2, 0), end("m2", 13, 5, ["SCC", "GMU"], cs2_fields(30, "100")));
    send(e, "cs2", (0, 0), Value::Null);
    teams(e, "Counter-Strike 2", "SCC", "Fuel");
    let mut f = cs2_fields(40, "");
    for n in 1..=5 {
        f.insert(format!("right_p{n}_name"), json!(format!("fuel{n}")));
    }
    send(e, "cs2", (1, 0), end("m3", 13, 11, ["SCC", "Fuel"], f));
}

fn from(e: &Engine, page: &str, unit: &str, count: i64, opp: &str) {
    e.set_global(&json!({"stats_from": {page: {"src": "recent", "unit": unit, "count": count, "opp": opp}}})).unwrap();
}

#[test]
fn averages_over_maps_or_series_and_one_opponent() {
    let dir = tempfile::tempdir().unwrap();
    let e = start(&dir);
    three_maps(&e);
    let s = saves(&e);
    assert_eq!(s.len(), 3);
    assert_eq!(s[0]["series_id"], s[1]["series_id"]);
    assert_ne!(s[1]["series_id"], s[2]["series_id"]);

    // everyone on the left has kills + their number
    let kills = |e: &Engine| tbl(e, "Stats")["Left player 1 kills"].clone();
    from(&e, "team", "maps", 2, "any");
    assert_eq!(kills(&e), "36"); // (41 + 31) / 2
    let t = tbl(&e, "Stats");
    assert_eq!((t["Status"].as_str(), t["Team stats from"].as_str()), ("LAST 2 MAPS", "LAST 2 MAPS"));
    assert_eq!(t["Left player 1 stat 1"], "36/10/5");
    // (Fuel's map never had an ADR read: left out, not a 0)
    assert_eq!(t["Left player 1 stat 2"], "100");
    assert_eq!(t["Stat 2 title"], "ADR");
    from(&e, "team", "series", 1, "any");
    assert_eq!(kills(&e), "41");
    from(&e, "team", "series", 2, "any");
    assert_eq!(kills(&e), "31"); // all three maps
    assert_eq!(tbl(&e, "Stats")["Status"], "LAST 2 SERIES");
    // only against Fuel: one map, and it says so
    from(&e, "team", "maps", 10, "this");
    assert_eq!(kills(&e), "41");
    assert_eq!(tbl(&e, "Stats")["Status"], "LAST 1 MAP");
    // Player Stats picks for itself
    from(&e, "player", "maps", 10, "any");
    let t = tbl(&e, "Stats");
    assert_eq!(t["Left player 1 kills"], "41");
    assert_eq!((t["MVP"].as_str(), t["MVP kills"].as_str()), ("left5", "35"));
    assert_eq!(t["Player stats from"], "LAST 3 MAPS");
    e.set_global(&json!({"player_stats": "left 2"})).unwrap();
    let t = tbl(&e, "Stats");
    assert_eq!((t["MVP"].as_str(), t["MVP kills"].as_str(), t["MVP choice left 2"].as_str()), ("left2", "32", "left2"));
    // another game's saves never mix in
    teams(&e, "VALORANT", "SCC", "Fuel");
    e.feeds.lock().clear();
    assert_eq!(tbl(&e, "Stats")["Status"], "NO SAVED GAMES");
}

#[test]
fn results_and_head_to_head_by_map_or_series() {
    let dir = tempfile::tempdir().unwrap();
    let e = start(&dir);
    three_maps(&e);
    e.set_global(&json!({"results_src": "recent"})).unwrap();
    let t = tbl(&e, "Results");
    assert_eq!((t["Count"].as_str(), t["Match 1 score"].as_str(), t["Match 2 score"].as_str()), ("2", "1-0", "2-0"));
    e.set_global(&json!({"stats_from": {"results": {"unit": "maps", "count": 2}}})).unwrap();
    let t = tbl(&e, "Results");
    assert_eq!((t["Count"].as_str(), t["Match 1 score"].as_str(), t["Match 1 opponent"].as_str(), t["Match 2 score"].as_str()), ("2", "13-11", "Fuel", "13-5"));
    e.set_global(&json!({"stats_from": {"results": {"opp": "this", "count": 10}}})).unwrap();
    assert_eq!(tbl(&e, "Results")["Count"], "1");

    teams(&e, "Counter-Strike 2", "SCC", "GMU");
    e.set_global(&json!({"h2h": {"count": 10, "unit": "maps", "opp": "any"}})).unwrap();
    let t = tbl(&e, "Head to head");
    assert_eq!((t["Source"].as_str(), t["Left games"].as_str(), t["Record"].as_str()), ("LAST 3 MAPS", "3", "2-0"));
    e.set_global(&json!({"h2h": {"unit": "series", "opp": "this"}})).unwrap();
    let t = tbl(&e, "Head to head");
    assert_eq!((t["Source"].as_str(), t["Left games"].as_str(), t["Record"].as_str()), ("LAST 1 SERIES", "2", "1-0"));
    // a bad game left out
    let id = saves(&e)[1]["id"].as_str().unwrap().to_string();
    e.edit_match(&id, &json!({"excluded": true})).unwrap();
    assert_eq!(tbl(&e, "Head to head")["Left games"], "1");
}

#[test]
fn smash_and_ea_fc_keep_results_only() {
    let dir = tempfile::tempdir().unwrap();
    let e = engine(dir.path(), false);
    teams(&e, "Super Smash Bros. Ultimate", "SCC", "GMU");
    let click = |l: i64, r: i64| {
        e.set_global(&json!({"left": {"name": "SCC", "game": "Super Smash Bros. Ultimate", "score": l}, "right": {"name": "GMU", "game": "Super Smash Bros. Ultimate", "score": r}})).unwrap();
    };
    click(1, 0);
    click(1, 1);
    click(1, 0); // a wrong click taken back
    assert_eq!(saves(&e).len(), 1);
    click(2, 0);
    let s = saves(&e);
    assert_eq!(s.len(), 2);
    assert_eq!((s[1]["winner"].as_str(), s[1]["game"].as_str(), &s[1]["stats"]), (Some("left"), Some("smash"), &Value::Null));
    assert_eq!(s[0]["series_id"], s[1]["series_id"]);
    // put back to 0-0 for the next series: nothing's lost, and it's a new one
    click(0, 0);
    click(0, 1);
    let s = saves(&e);
    assert_eq!(s.len(), 3);
    assert_ne!(s[2]["series_id"], s[0]["series_id"]);
    e.set_global(&json!({"results_src": "recent"})).unwrap();
    let t = tbl(&e, "Results");
    assert_eq!((t["Match 1 score"].as_str(), t["Match 2 score"].as_str()), ("0-1", "2-0"));
    assert!(e.show_games()["games"].as_array().unwrap().iter().all(|g| g["problems"] == json!([])));
}

#[test]
fn cod_stats_and_winner_come_apart() {
    let dir = tempfile::tempdir().unwrap();
    let e = engine(dir.path(), false);
    teams(&e, "Call of Duty", "SCC", "GMU");
    let board = |bump: i64| {
        let mut f = Map::new();
        f.insert("postgame".into(), json!(1));
        for side in ["left", "right"] {
            for n in 1..=4 {
                f.insert(format!("{side}_p{n}_ign"), json!(format!("{side}{n}")));
                f.insert(format!("{side}_p{n}_kills"), json!(20 + n + bump));
                f.insert(format!("{side}_p{n}_deaths"), json!(18 + bump));
                f.insert(format!("{side}_p{n}_assists"), json!(if n == 1 { json!("") } else { json!(4) }));
            }
        }
        f
    };
    let read = |key: &str, bump: i64| {
        let mut x = end(key, 0, 0, ["SCC", "GMU"], board(bump));
        x["winner"] = json!("");
        x.as_object_mut().unwrap().shift_remove("score");
        x
    };
    send(&e, "cod", (0, 0), Value::Null);
    // the score first, then its scoreboard
    send(&e, "cod", (1, 0), Value::Null);
    assert_eq!(saves(&e).len(), 1);
    send(&e, "cod", (1, 0), read("1", 0));
    let s = saves(&e);
    assert_eq!((s.len(), s[0]["winner"].as_str(), s[0]["game_key"].as_str()), (1, Some("left"), Some("cod:1")));
    assert_eq!(s[0]["stats"]["left"]["players"][0]["missing"][0], "assists");
    // the same scoreboard back on screen isn't another game
    send(&e, "cod", (1, 0), read("1b", 0));
    assert_eq!(saves(&e).len(), 1);
    // a scoreboard first, then the score
    send(&e, "cod", (1, 0), read("2", 7));
    assert_eq!(saves(&e)[1]["winner"], "");
    send(&e, "cod", (1, 1), read("2", 7));
    let s = saves(&e);
    assert_eq!((s.len(), s[1]["winner"].as_str(), s[1]["right"]["score"].as_i64()), (2, Some("right"), Some(1)));
    let g = e.show_games();
    assert!(g["games"][0]["problems"][0].as_str().unwrap().contains("not read"), "{g}");
}

#[test]
fn a_save_by_hand_isnt_a_second_one() {
    let dir = tempfile::tempdir().unwrap();
    let e = start(&dir);
    let f = cs2_fields(20, "90");
    e.ingest(&json!({"source": "cs2 HUD", "game": "cs2", "fields": f, "protocol": 1, "game_end": end("m1", 13, 7, ["SCC", "GMU"], f.clone())}), PC).unwrap();
    assert_eq!(e.save_match().unwrap()["already"], true);
    assert_eq!(saves(&e).len(), 1);
}

#[test]
fn r6_totals_dont_count_twice() {
    use scc_gfxengine::matchstats::{aggregate, player_games, Unit, Window};
    let rec = |id: &str, at: f64, key: &str, kills: i64, score: (i64, i64)| {
        json!({"id": id, "series_id": "s", "game": "r6", "game_key": key, "saved_at": at, "date": "2026-12-21",
               "left": {"name": "SCC", "score": score.0}, "right": {"name": "GMU", "score": score.1},
               "stats": {"left": {"score": 1, "players": [{"name": "Ace", "stats": [kills, 10, 2], "values": {"_rounds": 10, "eps": 60}}]}, "right": {"score": 0, "players": []}}})
    };
    let w = Window { unit: Unit::Maps, n: 10, vs: None };
    let ace = json!("Ace");
    // saved by hand after each map: the series' totals so far
    let old = vec![rec("a", 1.0, "", 10, (1, 0)), rec("b", 2.0, "", 24, (2, 0))];
    let (avg, n) = aggregate("r6", &player_games(&old, "r6", &[&ace], w));
    assert_eq!((avg["kills"].as_str(), n), (Some("12"), 2));
    // saved by themselves, a map each: the by-hand one of the same series is left out
    let new = vec![rec("a", 1.0, "k1", 10, (1, 0)), rec("b", 2.0, "k2", 14, (2, 0)), rec("c", 3.0, "", 24, (2, 0))];
    let (avg, n) = aggregate("r6", &player_games(&new, "r6", &[&ace], w));
    assert_eq!((avg["kills"].as_str(), n), (Some("12"), 2));
}

#[test]
fn end_of_stream_exports_the_show() {
    let dir = tempfile::tempdir().unwrap();
    let e = start(&dir);
    assert!(e.end_stream(false).is_err());
    three_maps(&e);
    assert_eq!(e.show_games()["games"].as_array().unwrap().len(), 3);
    let show = e.end_stream(false).unwrap();
    assert_eq!(show["count"], 3);
    let folder = std::path::PathBuf::from(show["folder"].as_str().unwrap());
    let players = std::fs::read_to_string(folder.join("players.csv")).unwrap();
    assert_eq!(players.lines().count(), 31);
    assert!(std::fs::read_to_string(folder.join("matches.csv")).unwrap().contains("de_mirage"));
    let all: Value = serde_json::from_str(&std::fs::read_to_string(folder.join("matches.json")).unwrap()).unwrap();
    assert_eq!(all.as_array().unwrap().len(), 3);
    // nothing's deleted; the next show starts empty; the last can go out again
    assert_eq!(saves(&e).len(), 3);
    assert!(e.show_games()["games"].as_array().unwrap().is_empty());
    assert!(e.end_stream(false).is_err());
    let again = e.end_stream(true).unwrap();
    assert_eq!(again["count"], 3);
    assert_ne!(again["folder"], show["folder"]);
}
