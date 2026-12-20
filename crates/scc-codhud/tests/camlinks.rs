//! apps/codhud/tests/test_camlinks.py: CamLinkTests (cam links, VDO.Ninja
//! etc., as in the VALORANT HUD). ServerTests is in tests/app.rs.

use scc_codhud::cams::{cam_links, clean_link};
use serde_json::{json, Value};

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
