//! Port of apps/gfxengine/tests/test_gfx.py: TournamentTests,
//! SavedTournamentTests, TeamsTests.

mod common;

use common::{engine, root, table, table_json};
use scc_gfxengine::error::Error;
use scc_gfxengine::project::{blank_project, tournament_logo_kind};
use scc_gfxengine::teams::{csv_text, roster_rows, Teams};
use scc_gfxengine::tournament;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

fn rows(t: &Value) -> HashMap<String, String> {
    table(tournament::rows(t, None))
}

#[test]
fn tournament_team_initial() {
    let got: Vec<String> = ["Team Shaun", "TEAM hybrid", "Winthrop", "", "  team  ezo"].iter().map(|n| tournament::initial(n)).collect();
    assert_eq!(got, vec!["S", "H", "W", "", "E"]);
    let r = rows(&json!({"top": {"teams": ["Team Barrett", "", "Team Ruin"]}}));
    assert_eq!(
        (r["Top R1 M1 team 1 initial"].as_str(), r["Top R1 M1 team 2 initial"].as_str(), r["Top R2 M1 team 1 initial"].as_str()),
        ("B", "", "B")
    );
}

#[test]
fn tournament_knockout_winners_go_through() {
    let mut t = tournament::clean(&json!({"top": {"size": 8, "teams": ["A", "B", "C", "D", "E", "", "G", "H"],
        "scores": {"R1 M1": [2, 0], "R1 M2": ["1", "2"], "R1 M4": ["3", "3"], "R2 M1": ["2", "1"]}}}));
    let find = |n: &str| if n == "A" { Some(json!({"short": n.to_lowercase(), "logo": format!("library/teams/{}.png", n)})) } else { None };
    let r = table(tournament::rows(&t, Some(&find)));
    let x = |k: &str| r[k].clone();
    assert_eq!((x("Top teams"), x("Top size")), ("7".into(), "8".into())); // (7 teams typed in: "7 COMPETITOR BRACKET")
    assert_eq!((x("Top R2 M1 team 1"), x("Top R2 M1 team 2")), ("A".into(), "D".into()));
    assert_eq!(x("Top R2 M2 team 1"), "E"); // nobody against it: through
    assert_eq!(x("Top R2 M2 team 2"), ""); // a draw: not decided
    assert_eq!(
        (x("Top R3 M1 team 1"), x("Top R3 M1 team 1 logo"), x("Top R3 M1 team 1 short")),
        ("A".into(), "library/teams/A.png".into(), "a".into())
    );
    assert_eq!((x("Top semi 1"), x("Top semi 1 score"), x("Top final 1")), ("A".into(), "2".into(), "A".into()));
    assert_eq!(x("Top champion"), "");
    t["top"]["size"] = json!(16);
    let r16 = rows(&t);
    assert!(r16.contains_key("Top R4 M1 team 1"));
    assert_eq!(r16["Top R2 M3 team 1"], ""); // (16: the 9th team on is empty)
    assert_eq!(tournament::clean(&json!({"top": {"size": 12}}))["top"]["size"], 8);
}

#[test]
fn tournament_byes_are_left_out_and_their_teams_wait_in_the_next_round() {
    // owen's 12 teams in the 16 bracket: 4 first round matches with nobody against one team.
    let teams = json!(["SC", "", "WL", "CC", "HP", "", "UW", "OT", "UT", "", "WA", "TM", "YU", "", "DC", "US"]);
    let t = tournament::clean(&json!({"top": {"size": 16, "teams": teams, "scores": {"R1 M2": ["2", "0"]}}}));
    let r = rows(&t);
    assert_eq!((r["Top teams"].as_str(), r["Top size"].as_str()), ("12", "16"));
    let kinds: Vec<&str> = (1..9).map(|m| r[&format!("Top R1 M{} kind", m)].as_str()).collect();
    assert_eq!(kinds, ["bye", "match"].repeat(4));
    assert_eq!(r["Top R1 M1 winner"], "SC");
    assert_eq!((r["Top R2 M1 team 1"].as_str(), r["Top R2 M1 team 2"].as_str()), ("SC", "WL"));
    assert_eq!((r["Top R2 M2 team 1"].as_str(), r["Top R2 M2 team 2"].as_str()), ("HP", ""));
    for (rd, n) in [(2, 4), (3, 2), (4, 1)] {
        for m in 1..=n {
            assert_eq!(r[&format!("Top R{} M{} kind", rd, m)], "match");
        }
    }
    // Teams only in the top half: the bottom half's matches aren't there, and the semi-final winner is champion.
    let half = tournament::clean(&json!({"top": {"size": 16, "teams": ["A", "B", "C", "D", "E", "F", "G", "H"], "scores": {
        "R1 M1": [1, 0], "R1 M2": [1, 0], "R1 M3": [1, 0], "R1 M4": [1, 0], "R2 M1": [1, 0], "R2 M2": [0, 1], "R3 M1": [1, 0]}}}));
    let hr = rows(&half);
    assert_eq!((hr["Top R1 M5 kind"].as_str(), hr["Top R3 M2 kind"].as_str(), hr["Top R4 M1 kind"].as_str()), ("none", "none", "bye"));
    assert_eq!((hr["Top teams"].as_str(), hr["Top champion"].as_str()), ("8", "A"));
    // A full bracket, and an empty one: every match is played, as before.
    let full = rows(&json!({"top": {"size": 8, "teams": ["A", "B", "C", "D", "E", "F", "G", "H"]}}));
    let empty = rows(&json!({"top": {"size": 16}}));
    for (rws, n) in [(&full, 8), (&empty, 16)] {
        assert_eq!(rws["Top teams"], n.to_string());
        let ks: HashSet<&str> = rws.iter().filter(|(k, _)| k.ends_with(" kind")).map(|(_, v)| v.as_str()).collect();
        assert_eq!(ks, HashSet::from(["match"]));
    }
    // Double elimination: a bye has no loser, so the lower bracket's first round is byes too.
    let mut d = tournament::clean(&json!({"top": {"size": 16, "format": "double", "teams": teams, "scores": {}}}));
    let dr = rows(&d);
    let kinds: Vec<&str> = (1..9).map(|m| dr[&format!("Top R1 M{} kind", m)].as_str()).collect();
    assert_eq!(kinds, ["bye", "match"].repeat(4));
    let l1: HashSet<&str> = (1..5).map(|m| dr[&format!("Top L1 M{} kind", m)].as_str()).collect();
    assert_eq!(l1, HashSet::from(["bye"]));
    let l2: HashSet<&str> = (1..5).map(|m| dr[&format!("Top L2 M{} kind", m)].as_str()).collect();
    assert_eq!(l2, HashSet::from(["match"]));
    d["top"]["scores"] = json!({"R1 M2": ["2", "0"]});
    let dr = rows(&d);
    assert_eq!((dr["Top L1 M1 winner"].as_str(), dr["Top L2 M1 team 1"].as_str()), ("CC", "CC")); // (the loser goes on, nobody to play)
}

#[test]
fn tournament_double_elimination() {
    let sc = json!({"R1 M1": [2, 0], "R1 M2": [2, 0], "R1 M3": [2, 0], "R1 M4": [2, 0], "R2 M1": [2, 0], "R2 M2": [0, 2], "R3 M1": [2, 1],
                    "L1 M1": [2, 0], "L1 M2": [0, 2], "L2 M1": [2, 0], "L2 M2": [2, 0], "L3 M1": [2, 0], "L4 M1": [0, 2], "GF": [1, 2]});
    let mut t = tournament::clean(&json!({"top": {"size": 8, "format": "double", "teams": ["A", "B", "C", "D", "E", "F", "G", "H"], "scores": sc}}));
    let r = rows(&t);
    let p = |a: &str, b: &str| (r[a].clone(), r[b].clone());
    assert_eq!(r["Top format"], "double");
    assert_eq!(p("Top L1 M1 team 1", "Top L1 M1 team 2"), ("B".into(), "D".into())); // first round losers
    assert_eq!(p("Top L2 M1 team 1", "Top L2 M1 team 2"), ("B".into(), "E".into())); // upper losers drop in, crossed
    assert_eq!(p("Top L2 M2 team 1", "Top L2 M2 team 2"), ("H".into(), "C".into()));
    assert_eq!(p("Top L4 M1 team 1", "Top L4 M1 team 2"), ("B".into(), "G".into())); // the upper final's loser
    assert_eq!((r["Top GF team 1"].as_str(), r["Top GF team 2"].as_str(), r["Top GF winner"].as_str()), ("A", "G", "G"));
    assert_eq!(p("Top GF2 team 1", "Top GF2 team 2"), ("A".into(), "G".into())); // the lower team won: reset
    assert_eq!(r["Top champion"], "");
    t["top"]["scores"]["GF2"] = json!(["3", "1"]);
    assert_eq!(rows(&t)["Top champion"], "A");
    t["top"]["reset"] = json!(false);
    assert_eq!(rows(&t)["Top champion"], "G");
    // 16 teams, with byes: nobody waits on an empty slot.
    let t16 = tournament::clean(&json!({"top": {"size": 16, "format": "double",
        "teams": ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M"], "scores": {}}}));
    let r16 = rows(&t16);
    assert!(r16.contains_key("Top L6 M1 team 1"));
    assert_eq!(r16["Top R2 M4 team 1"], "M");
    assert_eq!(r16["Top R3 M2 team 2"], "M"); // (nobody against it twice: through)
    assert_eq!(r16["Top R2 M1 team 1"], ""); // (not played yet)
    assert_eq!(tournament::clean(&json!({"top": {"format": "triple"}}))["top"]["format"], "single");
    assert_eq!(r16["Top short names"], "off");
    assert_eq!(rows(&json!({"top": {"short": true}}))["Top short names"], "on");
}

#[test]
fn tournament_groups() {
    let g = json!({"name": "GROUP A", "teams": ["A", "B", "C", "D"],
        "scores": {"Opening 1": ["2", "1"], "Opening 2": ["0", "2"], "Winners": ["1", "2"], "Elimination": ["2", "0"], "Decider": ["0", "2"]}});
    let r = rows(&json!({"groups": [g]}));
    let p = |a: &str, b: &str| (r[a].clone(), r[b].clone());
    assert_eq!(p("Group A Winners team 1", "Group A Winners team 2"), ("A".into(), "D".into()));
    assert_eq!(p("Group A Elimination team 1", "Group A Elimination team 2"), ("B".into(), "C".into()));
    assert_eq!(p("Group A Decider team 1", "Group A Decider team 2"), ("A".into(), "B".into()));
    assert_eq!(p("Group A 1st", "Group A 2nd"), ("D".into(), "B".into()));
    assert_eq!(r["Group B name"], "GROUP B");
}

#[test]
fn tournament_six_or_eight_groups_and_old_four_group_tournaments() {
    // A tournament saved before the group count: its four groups come back as they were.
    let groups: Vec<Value> = ["A", "B", "C", "D"]
        .iter()
        .map(|g| json!({"name": format!("POOL {}", g), "teams": [format!("{}1", g), format!("{}2", g), format!("{}3", g), format!("{}4", g)],
                        "scores": {"Opening 1": ["2", "0"]}}))
        .collect();
    let old = json!({"groups": groups});
    let mut t = tournament::clean(&old);
    assert_eq!(t["group_count"], 4);
    assert_eq!(t["groups"].as_array().unwrap().len(), 8);
    for i in 0..4 {
        assert_eq!(t["groups"][i], old["groups"][i]);
    }
    assert_eq!(t["groups"][4]["name"], "GROUP E");
    assert_eq!(tournament::clean(&t), t);
    let r = rows(&old);
    assert_eq!((r["Groups"].as_str(), r["Group A Winners team 1"].as_str(), r["Group D name"].as_str()), ("4", "A1", "POOL D"));
    // Six groups: E and F get the same matches; going back to 4 keeps them.
    t["group_count"] = json!(6);
    t["groups"][5] = json!({"name": "GROUP F", "teams": ["P", "Q", "R", "S"], "scores": {"Opening 1": ["0", "2"]}});
    let mut t = tournament::clean(&t);
    let r = rows(&t);
    assert_eq!((r["Groups"].as_str(), r["Group F Winners team 1"].as_str()), ("6", "Q"));
    t["group_count"] = json!(4);
    assert_eq!(tournament::clean(&t)["groups"][5]["teams"], json!(["P", "Q", "R", "S"]));
    assert_eq!(tournament::clean(&json!({"group_count": 5}))["group_count"], 4);
    assert_eq!(tournament::clean(&json!({"group_count": "8"}))["group_count"], 8);
    assert_eq!(tournament::default()["group_count"], 4);
}

#[test]
fn tournament_group_bracket_e_to_h_graphic() {
    let data: Value = scc_core::pyjson::loads(&std::fs::read_to_string(root().join("starter").join("project.json")).unwrap()).unwrap();
    let comps: HashMap<String, &Value> = data["compositions"].as_array().unwrap().iter().map(|c| (c["name"].as_str().unwrap().to_string(), c)).collect();
    assert!(data["pack_new"].as_array().unwrap().contains(&json!("Group bracket E-H")));
    assert!(data["pack_history"].get("Group bracket E-H").is_some());
    let text = scc_core::pyjson::dumps(comps["Group bracket E-H"]);
    for g in ["E", "F", "G", "H"] {
        assert!(text.contains(&format!("{{{{Tournament!Group {} 1st}}}}", g)));
    }
    for g in ["A", "B", "C", "D"] {
        assert!(!text.contains(&format!("Tournament!Group {} ", g)));
    }
    let whens: HashMap<String, Value> = comps["Group bracket E-H"]["layers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l.get("type") == Some(&json!("text")))
        .map(|l| (l["text"].as_str().unwrap().to_string(), l.get("when").cloned().unwrap_or(Value::Null)))
        .collect();
    assert!(whens["{{Tournament!Group E 1st}}"].is_null());
    assert_eq!(whens["{{Tournament!Group G 1st}}"][0]["to"], "7");
    assert_eq!(whens["{{Tournament!Group H name}}"][0]["to"], "8");
    assert!(!comps["Group bracket"]["layers"].as_array().unwrap().iter().any(|l| l.get("when").is_some()));
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let im = image::RgbaImage::from_pixel(w, h, image::Rgba([255, 0, 0, 255]));
    let mut out = std::io::Cursor::new(vec![]);
    im.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn global_rows(e: &scc_gfxengine::engine::Engine) -> HashMap<String, String> {
    table_json(&e.data_snapshot()["tables"]["Global"])
}

fn find_t<'a>(info: &'a Value, id: &Value) -> &'a Value {
    info["tournaments"].as_array().unwrap().iter().find(|x| &x["id"] == id).unwrap()
}

#[test]
fn saved_tournament_logos_square_and_wide() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine(tmp.path(), false);
    let png = png(40, 10);
    // Only a wide logo: both rows show it (the 1:1 one stands in, and the other way round).
    e.save_global_logo("tournament_wide", "wide.png", &png).unwrap();
    let wide = e.global_config()["tournament_logo_wide"].as_str().unwrap().to_string();
    assert!(wide.starts_with("assets/logos/"));
    assert_eq!(e.global_config()["tournament_logo"], "");
    let r = global_rows(&e);
    assert_eq!((&r["Tournament logo"], &r["Tournament logo wide"]), (&wide, &wide));
    // Both: each its own.
    e.save_global_logo("tournament", "square.png", &png).unwrap();
    let square = e.global_config()["tournament_logo"].as_str().unwrap().to_string();
    let r = global_rows(&e);
    assert_eq!((&r["Tournament logo"], &r["Tournament logo wide"]), (&square, &wide));
    // The open tournament keeps both; a new one starts with neither; switching back brings them back.
    let first = e.tournaments_info()["active"].clone();
    let info = e.tournaments_info();
    let t = find_t(&info, &first);
    assert_eq!((t["logo_square"].as_str().unwrap(), t["logo_wide"].as_str().unwrap()), (square.as_str(), wide.as_str()));
    e.new_tournament("Other", false).unwrap();
    let g = e.global_config();
    assert_eq!((&g["tournament_logo"], &g["tournament_logo_wide"]), (&json!(""), &json!("")));
    // (a logo for a tournament that isn't open: its own data only)
    let info = e.tournament_logo(first.as_str().unwrap(), "w2.png", &png, true).unwrap();
    let w2 = find_t(&info, &first)["logo_wide"].as_str().unwrap().to_string();
    assert_ne!(w2, wide);
    assert_eq!(e.global_config()["tournament_logo_wide"], "");
    e.open_tournament(&first, None).unwrap();
    let g = e.global_config();
    assert_eq!((g["tournament_logo"].as_str().unwrap(), g["tournament_logo_wide"].as_str().unwrap()), (square.as_str(), w2.as_str()));
    // A graphic's tournament logo: 1:1 <-> wide, the rest of the layer as it was.
    let ws = e.ws();
    let comp = ws.add_comp(
        Some(json!({"name": "T", "layers": [{"id": "a", "type": "image", "src": "{{Global!Tournament logo}}"},
                                            {"id": "b", "type": "image", "src": "{{Global!Left logo}}"}]})),
        None,
    );
    let cid = comp["id"].as_str().unwrap();
    assert_eq!(tournament_logo_kind(&ws.comp(cid).unwrap()), Some("square"));
    let c = ws.set_tournament_logo(cid, true).unwrap();
    let srcs: Vec<&Value> = c["layers"].as_array().unwrap().iter().map(|l| &l["src"]).collect();
    assert_eq!(srcs, vec!["{{Global!Tournament logo wide}}", "{{Global!Left logo}}"]);
    assert_eq!(tournament_logo_kind(&c), Some("wide"));
    let c = ws.set_tournament_logo(cid, false).unwrap();
    assert_eq!(c["layers"][0]["src"], "{{Global!Tournament logo}}");
    // Saved with the workspace.
    ws.close();
    e.stop();
    drop(e);
    let e2 = engine(tmp.path(), false);
    let g = e2.global_config();
    assert_eq!((g["tournament_logo"].as_str().unwrap(), g["tournament_logo_wide"].as_str().unwrap()), (square.as_str(), w2.as_str()));
    e2.stop();
}

#[test]
fn saved_tournament_old_workspace_becomes_a_tournament_and_switching_swaps_the_data() {
    let tmp = tempfile::tempdir().unwrap();
    // A workspace from before tournaments, with brackets and standings in Global.
    let folder = tmp.path().join("workspaces").join("show");
    std::fs::create_dir_all(folder.join("assets")).unwrap();
    let mut proj = blank_project();
    proj["name"] = json!("Show");
    proj["global"] = json!({"event": "NACE Fall", "tournament_logo": "assets/logos/nace.png",
        "tournament": {"top": {"size": 8, "teams": ["A", "B"], "scores": {"R1 M1": ["2", "0"]}}},
        "standings": {"teams": [{"name": "A", "w": "3", "l": "1"}]},
        "left": {"name": "Left team"}});
    std::fs::write(folder.join("project.json"), scc_core::pyjson::dumps(&proj)).unwrap();
    let e = engine(tmp.path(), false);
    let info = e.tournaments_info();
    assert_eq!(info["tournaments"].as_array().unwrap().len(), 1);
    let first = info["tournaments"][0].clone();
    assert_eq!((&first["name"], &first["logo"], &first["teams"], &first["standings"]),
               (&json!("NACE Fall"), &json!("assets/logos/nace.png"), &json!(2), &json!(1)));
    assert!(e.ws().get().get("tournaments").is_some()); // (saved, not made up each time)

    // A new one starts blank, and the graphics show it; the left team (not the tournament's) stays.
    let info = e.new_tournament("Winter Open", false).unwrap();
    assert_eq!(info["active"], "winter-open");
    let g = e.global_config();
    assert_eq!(g["event"], "Winter Open");
    assert_eq!(g["tournament"]["top"]["teams"].as_array().unwrap()[..2], [json!(""), json!("")]);
    assert_eq!(g["standings"]["teams"][0]["name"], "");
    assert_eq!(g["left"]["name"], "Left team");
    // Edits in Global are kept by the open tournament...
    e.set_global(&json!({"standings": {"teams": [{"name": "Z", "w": "1"}]}})).unwrap();
    assert_eq!(global_rows(&e)["Tournament name"], "Winter Open");
    // ...and switching back brings the first one's data back.
    e.open_tournament(&first["id"], None).unwrap();
    let g = e.global_config();
    assert_eq!((&g["event"], &g["tournament_logo"]), (&json!("NACE Fall"), &json!("assets/logos/nace.png")));
    assert_eq!(g["tournament"]["top"]["scores"]["R1 M1"], json!(["2", "0"]));
    assert_eq!(g["standings"]["teams"][0]["name"], "A");
    e.open_tournament(&json!("winter-open"), None).unwrap();
    assert_eq!(e.global_config()["standings"]["teams"][0]["name"], "Z");

    // A copy keeps the brackets; renaming follows into the event; delete opens another.
    e.open_tournament(&first["id"], None).unwrap();
    let info = e.new_tournament("NACE Fall Week 2", true).unwrap();
    assert_eq!(e.global_config()["tournament"]["top"]["teams"].as_array().unwrap()[..2], [json!("A"), json!("B")]);
    e.rename_tournament(&info["active"], "NACE Fall W2").unwrap();
    assert_eq!(e.global_config()["event"], "NACE Fall W2");
    let info = e.delete_tournament(&info["active"]).unwrap();
    assert_eq!(info["tournaments"].as_array().unwrap().len(), 2);
    assert!(info["tournaments"].as_array().unwrap().iter().any(|x| x["id"] == info["active"]));
    assert!(matches!(e.open_tournament(&json!("nope"), None), Err(Error::Key(_))));

    // A logo for one that isn't open goes into its own data only.
    let other = info["tournaments"].as_array().unwrap().iter().find(|x| x["id"] != info["active"]).unwrap().clone();
    let before = e.global_config()["tournament_logo"].clone();
    let info = e.tournament_logo(other["id"].as_str().unwrap(), "logo.png", &png(4, 4), false).unwrap();
    assert!(find_t(&info, &other["id"])["logo"].as_str().unwrap().starts_with("assets/logos/"));
    assert_eq!(e.global_config()["tournament_logo"], before);

    // It's all saved with the workspace.
    e.ws().close();
    e.stop();
    drop(e);
    let e2 = engine(tmp.path(), false);
    assert_eq!(e2.tournaments_info()["active"], info["active"]);
    assert_eq!(e2.tournaments_info()["tournaments"].as_array().unwrap().len(), 2);
    e2.stop();
}

#[test]
fn saved_tournament_last_tournament_cant_be_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine(tmp.path(), false);
    let only = e.tournaments_info()["tournaments"].clone();
    assert_eq!(only.as_array().unwrap().len(), 1);
    assert!(matches!(e.delete_tournament(&only[0]["id"]), Err(Error::Value(_))));
    e.stop();
}

#[test]
fn teams_csv() {
    let tmp = tempfile::tempdir().unwrap();
    let teams = Teams::open(tmp.path(), true);
    let n = teams
        .import_csv("Team,Abbreviation,Logo,Color\nSt. Clair Saints,SCC,saints.png,0b6b3a\nGeorge Mason,GMU,https://x/gmu.png,#123456\n,,,\n")
        .unwrap();
    assert_eq!(n, 2);
    assert_eq!(
        teams.find("scc", "").unwrap(),
        json!({"name": "St. Clair Saints", "short": "SCC", "logo": "library/teams/saints.png", "color": "#0b6b3a",
               "game": "", "overlay": "", "color2": "", "players": []})
    );
    assert_eq!(teams.find("george mason", "").unwrap()["logo"], "https://x/gmu.png");
    teams.import_csv("Name,Short name\nSt. Clair Saints,SAINTS\n").unwrap(); // updates, keeps the rest
    let again = Teams::open(tmp.path(), true); // (read back from the CSV)
    let sc = again.find("St. Clair Saints", "").unwrap();
    assert_eq!((again.list().len(), sc["short"].as_str().unwrap(), sc["color"].as_str().unwrap()), (2, "SAINTS", "#0b6b3a"));
    let logo = again.save_logo("Humber Hawks", "hawks.png", b"png", "").unwrap();
    assert_eq!(logo, "library/teams/Humber Hawks.png");
    assert!(tmp.path().join("teams").join("Humber Hawks.png").is_file());
    assert_eq!(again.find("Humber Hawks", "").unwrap()["logo"], json!(logo));
    assert!(matches!(again.import_csv("Name,Short name\n"), Err(Error::Value(_))));
    // The same school in two games, with rosters.
    again
        .import_csv(
            "Name,Game,Player 1,Player 1 ID,Player 1 country,Player 1 headshot,Player 2 ID,Player 2 country\n\
             St. Clair Saints,Rocket League,Jason,Jazii,Germany,jazii.png,Pzy,at\n\
             St. Clair Saints,Valorant,,Ace,ca,,,\n",
        )
        .unwrap();
    let rl = again.find("St. Clair Saints", "rocket league").unwrap();
    assert_eq!(rl["players"][0], json!({"name": "Jason", "ign": "Jazii", "country": "de", "photo": "library/teams/jazii.png", "main": ""}));
    assert_eq!(rl["players"][1]["country"], "at");
    assert_eq!(again.find("St. Clair Saints", "Valorant").unwrap()["players"][0]["ign"], "Ace");
    assert_eq!(again.list().len(), 5);
    let back = Teams::open(tmp.path(), true).find("St. Clair Saints", "Rocket League").unwrap();
    assert_eq!((back["short"].as_str().unwrap(), back["players"][1]["ign"].as_str().unwrap()), ("", "Pzy"));
    assert!(csv_text(&again.list()).lines().next().unwrap().contains("Player 5 headshot"));
    let names = vec![String::new(), String::new(), "Stats3".to_string()];
    let r = table(roster_rows(Some(&rl), "left", Some(&names), 5));
    assert_eq!(
        (r["Player 1"].as_str(), r["Player 1 flag"].as_str(), r["Player 2"].as_str(), r["Player 3"].as_str(), r["No headshots"].as_str()),
        ("Jason", "flags/de.svg", "Pzy", "Stats3", "")
    );
}
