//! Port of apps/gfxengine/tests/test_matchstats.py, test_overlay_name.py,
//! test_stats_r6.py and test_source_list.py (its KDA tests; its Lists tests
//! read the web files, not Rust code).

mod common;

use common::table;
use scc_gfxengine::matchstats::{self, MatchStore};
use scc_gfxengine::teams::{colour2, overlay_name, roster_rows, Teams};
use scc_gfxengine::{globalcfg as gc, matchup, results, stats};
use scc_shared::enginelink::{for_hud, global_key};
use serde_json::{json, Map, Value};
use std::io::Read;

fn g_with(left: &str, right: &str, ls: i64, rs: i64, stage: &str, extra: Value) -> Value {
    let mut g = json!({"left": {"name": left, "score": ls, "game": "VALORANT"}, "right": {"name": right, "score": rs, "game": "VALORANT"},
                       "stage": stage, "event": "NACE"});
    if let Some(o) = extra.as_object() {
        for (k, v) in o {
            g[k] = v.clone();
        }
    }
    gc::clean(&g)
}

type P<'a> = (&'a str, (i64, i64, i64), i64);

fn val_stats(lp: &[P], rp: &[P], ls: i64, rs: i64) -> Value {
    let side = |players: &[P], score: i64| {
        json!({"score": score, "players": players.iter().map(|(n, (k, d, a), acs)| json!({"name": n, "character": "Jett", "icon": "",
            "stats": [k, d, a], "extra": "", "values": {"acs": acs, "fk": 1, "adr": null}})).collect::<Vec<_>>()})
    };
    json!({"game": "valorant", "titles": ["KILLS", "DEATHS", "ASSISTS"], "left": side(lp, ls), "right": side(rp, rs)})
}

fn saints() -> Value {
    json!({"name": "St. Clair Saints", "game": "VALORANT", "players": [{"name": "Jazii", "ign": "jazii#NA1", "photo": ""}, {"name": "Bo", "ign": "bo", "photo": ""}]})
}

fn fuel() -> Value {
    json!({"name": "Fuel", "game": "VALORANT", "players": [{"name": "Kale", "ign": "kale", "photo": ""}]})
}

fn save(store: &MatchStore, ls: i64, rs: i64, lp: &[P], rp: &[P], stage: &str) -> Value {
    let hud: Map<String, Value> = json!({"VAL": {"game": "valorant", "rows": [["Field", "Value"], ["MAP 1", "Ascent"]]}}).as_object().unwrap().clone();
    store.save(&g_with("St. Clair Saints", "Fuel", ls, rs, stage, json!({})), Some(&val_stats(lp, rp, 13, 7)), &hud, "SCC", "Fall").unwrap()
}

#[test]
fn matchstats_save_series_and_results() {
    let dir = tempfile::tempdir().unwrap();
    let store = MatchStore::open(dir.path().to_path_buf());
    let a = save(&store, 1, 0, &[("jazii", (20, 10, 5), 250), ("bo", (10, 12, 3), 180)], &[("kale", (15, 14, 2), 230)], "Week 1");
    let b = save(&store, 2, 0, &[("jazii", (30, 10, 5), 300), ("bo", (12, 12, 3), 190)], &[("kale", (9, 14, 2), 150)], "Week 1");
    assert_eq!(a["series_id"], b["series_id"]);
    assert_eq!(b["map"], 2);
    assert_eq!(a["hud"]["VAL"]["fields"]["MAP 1"], "Ascent");
    // kept on disk, read back
    let again = MatchStore::open(dir.path().to_path_buf());
    assert_eq!(again.all().len(), 2);
    let rs = matchstats::results_list(&again.all());
    assert_eq!(rs.as_array().unwrap().len(), 1);
    assert_eq!((&rs[0]["score1"], &rs[0]["score2"]), (&json!("2"), &json!("0")));
    let t = table(results::rows(&rs, "Fuel", None, "X", "recent"));
    assert_eq!(t["Match 1 score"], "0-2");
    assert_eq!(t["Match 1 result"], "L");
    assert_eq!(t["Source"], "recent");
}

fn find(side: &str) -> Option<Value> {
    Some(if side == "left" { saints() } else { fuel() })
}

#[test]
fn matchstats_h2h_recent_last_n() {
    let dir = tempfile::tempdir().unwrap();
    let store = MatchStore::open(dir.path().to_path_buf());
    save(&store, 2, 0, &[("jazii", (20, 10, 5), 250)], &[("kale", (10, 10, 0), 200)], "Week 1");
    save(&store, 0, 2, &[("jazii", (10, 10, 5), 150)], &[("kale", (30, 10, 0), 300)], "Week 2");
    let mut g = g_with("St. Clair Saints", "Fuel", 0, 0, "Week 1", json!({"h2h": {"mode": "recent", "count": 1}}));
    let named = |team: &Value, n: &str| {
        team["players"].as_array().unwrap().iter().find(|p| p["ign"].as_str().unwrap().split('#').next().unwrap() == n.to_lowercase()).cloned()
    };
    let all = store.all();
    let t = table(matchup::h2h_rows(&g, None, &find, &named, &all));
    assert_eq!(t["Status"], "RECENT");
    assert_eq!(t["Source"], "LAST 1 SERIES");
    assert_eq!(t["Left name"], "Jazii");
    assert_eq!(t["Left row 1"], "10/10/5"); // only the latest match
    assert_eq!(t["Right row 4"], "300");
    g["h2h"]["count"] = json!(-1);
    let t = table(matchup::h2h_rows(&g, None, &find, &named, &all));
    assert_eq!(t["Left row 1"], "15/10/5"); // averaged over both
    assert_eq!(t["Left games"], "2");
    assert_eq!(t["Left row 4"], "200");
    assert_eq!(t["Record"], "1-1");
    // this game (live) = as before
    g["h2h"]["count"] = json!(0);
    let live = val_stats(&[("jazii", (3, 1, 0), 99)], &[("kale", (1, 3, 0), 50)], 13, 7);
    let t = table(matchup::h2h_rows(&g, Some(&live), &find, &named, &all));
    assert_eq!(t["Status"], "LIVE");
    assert_eq!(t["Left row 1"], "3/1/0");
}

#[test]
fn matchstats_h2h_manual() {
    let g = g_with("St. Clair Saints", "Fuel", 0, 0, "Week 1",
                   json!({"h2h": {"mode": "manual", "left": "2", "manual": {"titles": ["RATING", "", "", ""], "left": ["1.2", "", "", "250"], "right": ["0.9"]}}}));
    let none = |_: &Value, _: &str| None;
    let t = table(matchup::h2h_rows(&g, None, &find, &none, &[]));
    assert_eq!(t["Status"], "MANUAL");
    assert_eq!(t["Left name"], "Bo");
    assert_eq!(t["Row 1 title"], "RATING");
    assert_eq!(t["Row 2 title"], "FK");
    assert_eq!((t["Left row 1"].as_str(), t["Left row 4"].as_str(), t["Right row 1"].as_str()), ("1.2", "250", "0.9"));
}

#[test]
fn matchstats_delete_keeps_file_and_export() {
    let dir = tempfile::tempdir().unwrap();
    let store = MatchStore::open(dir.path().to_path_buf());
    let a = save(&store, 1, 0, &[("jazii", (20, 10, 5), 250)], &[("kale", (15, 14, 2), 230)], "Week 1");
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(matchstats::export_zip(&store.all()).unwrap())).unwrap();
    let mut names: Vec<String> = z.file_names().map(String::from).collect();
    names.sort();
    assert_eq!(names, vec!["matches.csv", "matches.json", "players.csv"]);
    let mut players = String::new();
    z.by_name("players.csv").unwrap().read_to_string(&mut players).unwrap();
    assert!(players.trim_start_matches('\u{feff}').contains("jazii"));
    let mut mj = String::new();
    z.by_name("matches.json").unwrap().read_to_string(&mut mj).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&mj).unwrap()[0]["id"], a["id"]);
    let id = a["id"].as_str().unwrap();
    store.delete(id).unwrap();
    assert!(store.all().is_empty());
    assert!(dir.path().join(".deleted").join(format!("{}.json", id)).is_file());
    assert_eq!(store.restore_all().unwrap(), 1);
    assert_eq!(store.all().len(), 1);
}

#[test]
fn matchstats_old_global_still_cleans() {
    let g = gc::clean(&json!({"h2h": {"left": "3", "right": "auto"}}));
    assert_eq!(g["h2h"]["mode"], "recent");
    assert_eq!(g["h2h"]["count"], 0);
    assert_eq!(g["h2h"]["left"], "3");
    assert_eq!(g["results_src"], "manual");
}

// --- test_overlay_name.py ------------------------------------------------------

#[test]
fn overlay_saved_and_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let teams = Teams::open(dir.path(), true);
    teams
        .save(&[json!({"name": "The University of Mississippi", "short": "UM", "overlay": " Ole Miss ", "color": "#14213d", "color2": "ce1126", "game": "VALORANT"}),
                json!({"name": "Winthrop University", "game": "VALORANT"})])
        .unwrap();
    let again = Teams::open(dir.path(), true).list();
    assert_eq!((&again[0]["overlay"], &again[0]["color2"]), (&json!("Ole Miss"), &json!("#ce1126")));
    assert_eq!((&again[1]["overlay"], &again[1]["color2"]), (&json!(""), &json!("")));
    // (blank: the name, the colour)
    assert_eq!(overlay_name(Some(&again[1]), ""), "Winthrop University");
    assert_eq!(colour2(Some(&again[0]), ""), "#ce1126");
    assert_eq!(colour2(Some(&json!({"color": "#111111"})), ""), "#111111");
    let head = std::fs::read_to_string(dir.path().join("teams.csv")).unwrap().lines().next().unwrap().to_string();
    assert!(head.contains("Overlay name,Secondary colour"));
}

#[test]
fn overlay_old_csv_keeps_working_and_import_adds() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("teams.csv"), "Name,Short name,Logo,Colour,Game,Player 1,Player 1 ID\nSt. Clair College,SCC,,#0b6b3a,VALORANT,Jazii,jazii#NA1\n").unwrap();
    let t = Teams::open(dir.path(), true);
    assert_eq!(t.list()[0]["overlay"], "");
    assert_eq!(t.list()[0]["players"][0]["ign"], "jazii#NA1");
    t.import_csv("Team,Overlay,Secondary color,Game\nSt. Clair College,St Clair,#ffc52a,VALORANT\n").unwrap();
    let got = t.list()[0].clone();
    assert_eq!((&got["overlay"], &got["color2"], &got["short"], &got["color"]), (&json!("St Clair"), &json!("#ffc52a"), &json!("SCC"), &json!("#0b6b3a")));
    assert_eq!(got["players"][0]["name"], "Jazii");
    // (an import without the column keeps it)
    t.import_csv("Name,Short name\nSt. Clair College,SAINTS\n").unwrap();
    assert_eq!(t.list()[0]["overlay"], "St Clair");
    assert_eq!(t.find("st clair", "").unwrap()["name"], "St. Clair College");
}

#[test]
fn overlay_global_rows() {
    let dir = tempfile::tempdir().unwrap();
    let teams = Teams::open(dir.path(), true);
    teams.save(&[json!({"name": "The University of Mississippi", "overlay": "Ole Miss", "color2": "#ce1126", "game": "VALORANT"})]).unwrap();
    let g = json!({"left": {"name": "The University of Mississippi", "color": "#14213d", "game": "VALORANT"},
                   "right": {"name": "Not In The List", "color": "#b8191c"}});
    let f = |n: &str, game: &str| teams.find(n, game);
    let rows = table(gc::rows(&g, "", Some(&f)));
    assert_eq!(rows["Left name"], "The University of Mississippi");
    assert_eq!(rows["Left overlay name"], "Ole Miss");
    assert_eq!(rows["Left secondary color"], "#ce1126");
    assert_eq!(rows["Right overlay name"], "Not In The List");
    assert_eq!(rows["Right secondary color"], "#b8191c");
    // (no team list: still there)
    assert_eq!(table(gc::rows(&g, "", None))["Left overlay name"], "The University of Mississippi");
    let rr: std::collections::HashMap<String, String> =
        roster_rows(teams.find("The University of Mississippi", "").as_ref(), "left", None, 5).into_iter().map(|r| (r[0].clone(), r[1].clone())).collect();
    assert_eq!(rr["Team overlay name"], "Ole Miss");
}

#[test]
fn overlay_team_colour_picks() {
    let g = gc::clean(&json!({"team_colours": {"c1": {"left": "secondary", "right": "primary"}, "c2": {"left": "bad"}, "": {"left": "secondary"}}}));
    assert_eq!(g["team_colours"], json!({"c1": {"left": "secondary"}}));
    assert_eq!(gc::team_colour_rows(&g), vec![vec!["Graphic", "Left", "Right"], vec!["c1", "secondary", "primary"]]);
    assert_eq!(gc::clean(&json!({}))["team_colours"], json!({}));
}

#[test]
fn overlay_huds_show_the_overlay_name() {
    let g = json!({"left": {"name": "The University of Mississippi", "overlay": "Ole Miss", "short": "UM"},
                   "right": {"name": "Winthrop University", "overlay": "Winthrop University"}});
    let h = for_hud(&g);
    assert_eq!((&h["left"]["name"], &h["left"]["full_name"]), (&json!("Ole Miss"), &json!("The University of Mississippi")));
    assert_eq!(h["right"]["name"], "Winthrop University");
    assert_eq!(for_hud(&h), h); // (twice: the same)
    assert_eq!(g["left"]["name"], "The University of Mississippi"); // (Global itself untouched)
    let mut g2 = g.clone();
    g2["left"]["overlay"] = json!("Rebels");
    assert_ne!(global_key(&for_hud(&g)), global_key(&for_hud(&g2)));
    let old = json!({"left": {"name": "St. Clair College"}}); // (an older engine: no overlay name)
    assert_eq!(for_hud(&old)["left"]["name"], "St. Clair College");
}

// --- test_stats_r6.py + test_source_list.py (KDA) -----------------------------

fn r6_fields(kost: &str) -> Value {
    let mut f = json!({"postgame": 1, "stats_final": 1, "left_wins": 1, "right_wins": 0});
    for side in ["left", "right"] {
        for n in 1..=5 {
            let k = format!("{}_p{}", side, n);
            f[format!("{}_ign", k)] = json!(format!("{}{}", side, n));
            for (s, v) in [("kills", json!(10)), ("deaths", json!(6)), ("assists", json!(2)), ("rounds", json!(12)), ("eps", json!(101)),
                           ("kost", json!(kost)), ("kost_rounds", json!(0))] {
                f[format!("{}_{}", k, s)] = v;
            }
        }
    }
    f
}

fn final_rows(data: &Value) -> std::collections::HashMap<String, String> {
    let mut d = data.clone();
    d["source"] = json!("R6 HUD");
    d["at"] = json!(0);
    stats::rows(Some(&d), false, &Map::new(), "auto", None, &Value::Null).into_iter().map(|r| (r[0].clone(), r[1].clone())).collect()
}

#[test]
fn r6_scoreboard_without_kost() {
    let data = stats::read("r6", &r6_fields("-")).unwrap();
    assert_eq!(data["left"]["players"][0]["name"], "left1");
    assert_eq!(data["left"]["players"][0]["values"]["kost"], "-");
    let ps = data["left"]["players"].as_array().unwrap();
    assert_eq!(stats::total("kost", ps, "r6"), "-");
    assert_eq!(stats::total("kdl", ps, "r6"), "50-30");
    let t = final_rows(&data);
    assert_eq!(t["Status"], "FINAL");
    assert_eq!(t["Game"], "Rainbow Six Siege");
}

#[test]
fn r6_kost_known() {
    let mut f = r6_fields("75%");
    for side in ["left", "right"] {
        for n in 1..=5 {
            f[format!("{}_p{}_kost_rounds", side, n)] = json!(9);
        }
    }
    let data = stats::read("r6", &f).unwrap();
    assert_eq!(stats::total("kost", data["left"]["players"].as_array().unwrap(), "r6"), "75%");
}

#[test]
fn kda_player_team_and_mvp() {
    let data = stats::read("r6", &r6_fields("-")).unwrap();
    let t = final_rows(&data);
    assert_eq!(t["Left player 1 K/D/A"], "10/6/2");
    assert_eq!(t["Left player 1 kills"], "10");
    assert_eq!(t["Right player 5 assists"], "2");
    assert_eq!(t["Left K/D/A"], "50/30/10");
    assert_eq!(t["MVP K/D/A"], "10/6/2");
}

#[test]
fn kda_listed_before_a_game() {
    let keys: Vec<String> = stats::rows(None, false, &Map::new(), "auto", None, &Value::Null).into_iter().map(|r| r[0].clone()).collect();
    for k in ["Left player 1 K/D/A", "Right player 5 headshot", "Left player 3 kills"] {
        assert!(keys.contains(&k.to_string()), "{}", k);
    }
    let set: std::collections::HashSet<&String> = keys.iter().collect();
    assert_eq!(keys.len(), set.len());
}
