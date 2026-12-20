//! Port of apps/valhud/tests/test_replay.py: the answer key, the replay
//! report, rerunning the reader over a recording, raw digits, and a
//! recording read back by replay (the recorder itself is tested in
//! scc-valreader/tests/recorder.rs).
use scc_valhud::answerkey::AnswerKey;
use scc_valhud::replay;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

fn agents() -> Map<String, Value> {
    json!({"jett": "Jett", "omen": "Omen", "sova": "Sova", "sage": "Sage"}).as_object().unwrap().clone()
}

/// A 2v2, three rounds: Red 2 - Blue 1.
fn details() -> Value {
    json!({"matchInfo": {"matchId": "m1", "mapId": "/Game/Maps/Jam/Jam"},
           "players": [{"subject": "r1", "gameName": "TenZ", "tagLine": "NA1", "teamId": "Red", "characterId": "JETT"},
                       {"subject": "r2", "gameName": "Zekken", "tagLine": "1", "teamId": "Red", "characterId": "omen"},
                       {"subject": "b1", "gameName": "Derke", "tagLine": "FNC", "teamId": "Blue", "characterId": "sova"},
                       {"subject": "b2", "gameName": "Boaster", "tagLine": "FNC", "teamId": "Blue", "characterId": "sage"},
                       {"subject": "obs", "gameName": "Observer", "teamId": "Neutral", "characterId": ""}],
           "roundResults": [{"roundNum": 0, "winningTeam": "Red", "roundResult": "Eliminated"},
                            {"roundNum": 1, "winningTeam": "Blue", "roundResult": "Bomb detonated"},
                            {"roundNum": 2, "winningTeam": "Red", "roundResult": "Eliminated"}],
           "kills": [{"round": 0, "roundTime": 20000, "killer": "r1", "victim": "b1", "assistants": ["r2"]},
                     {"round": 0, "roundTime": 25000, "killer": "r1", "victim": "b2", "assistants": []},
                     {"round": 1, "roundTime": 30000, "killer": "b1", "victim": "r2", "assistants": []},
                     {"round": 2, "roundTime": 15000, "killer": "r2", "victim": "b2", "assistants": ["r1"]},
                     {"round": 2, "roundTime": 18000, "killer": "r2", "victim": "b1", "assistants": []}]})
}

fn score(red: i64, blue: i64) -> BTreeMap<String, i64> {
    BTreeMap::from([("Red".to_string(), red), ("Blue".to_string(), blue)])
}

fn kda(key: &AnswerKey, n: i64, who: &str) -> [i64; 3] {
    key.kda_after(n).into_iter().find(|(p, _)| p == who).map(|(_, k)| k).unwrap()
}

#[test]
fn scores_and_kda() {
    let key = AnswerKey::new(&details(), Some(&agents()));
    let ids: BTreeSet<&str> = key.players.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(ids, BTreeSet::from(["r1", "r2", "b1", "b2"]));
    assert_eq!(key.player("r1").unwrap().agent, "Jett");
    assert_eq!(key.score_after(0), score(0, 0));
    assert_eq!(key.score_after(2), score(1, 1));
    assert_eq!(key.score_after(3), score(2, 1));
    assert_eq!(kda(&key, 1, "r1"), [2, 0, 0]);
    assert_eq!(kda(&key, 1, "r2"), [0, 0, 1]);
    assert_eq!(kda(&key, 3, "b1"), [1, 2, 0]);
    assert_eq!(key.team_agents("Blue"), ["Sage", "Sova"]);
}

fn reading(t: f64, score: Option<(i64, i64)>, players: Vec<Value>) -> (f64, Value) {
    let mut u = json!({"source": "screen", "match": {}, "players": players});
    if let Some((l, r)) = score {
        u["match"]["score"] = json!({"left": l, "right": r});
    }
    (t, u)
}

fn p(team: &str, slot: i64, agent: Option<&str>, kda: Option<[i64; 3]>, name: Option<&str>) -> Value {
    let mut d = json!({"team": team, "slot": slot});
    if let Some(a) = agent {
        d["agent"] = json!(a);
    }
    if let Some([k, de, a]) = kda {
        d["kills"] = json!(k);
        d["deaths"] = json!(de);
        d["assists"] = json!(a);
    }
    if let Some(n) = name {
        d["name"] = json!(n);
    }
    d
}

#[test]
fn perfect_and_misread() {
    let key = AnswerKey::new(&details(), Some(&agents()));
    let seats = vec![p("left", 1, Some("Sova"), None, Some("Derke")), p("left", 2, Some("Sage"), None, Some("Boaster")),
                     p("right", 1, Some("Jett"), None, Some("TenZ")), p("right", 2, Some("Omen"), None, Some("Zekk"))];
    let r = vec![
        reading(0.0, Some((0, 0)), seats),
        reading(30.0, Some((0, 1)), vec![p("right", 1, None, Some([2, 0, 0]), None), p("right", 2, None, Some([0, 0, 1]), None),
                                         p("left", 1, None, Some([0, 1, 0]), None), p("left", 2, None, Some([0, 1, 0]), None)]),
        reading(60.0, Some((0, 11)), vec![]),
        reading(61.0, Some((1, 1)), vec![p("right", 2, None, Some([0, 1, 1]), None), p("left", 1, None, Some([1, 1, 0]), None)]),
        reading(90.0, Some((1, 2)), vec![p("right", 2, None, Some([3, 1, 1]), None)]),
    ];
    let out = replay::score_readings(&r, &key);
    assert_eq!(out["sides"], json!({"left": "Blue", "right": "Red"}));
    assert_eq!(out["players_matched"], 4);
    assert_eq!(out["score"]["rounds_shown"], 3);
    assert_eq!(out["score"]["wrong_scores_shown"], 1);
    assert_eq!(out["kda"]["per_round"][0]["players_right"], 4);
    assert_eq!(out["kda"]["kill_error"], 1);
    assert_eq!(out["names"], json!({"right": 3, "of": 4}));
    let mut with = out.clone();
    with["recording"] = json!("x");
    assert!(replay::summary(&with).contains("3 of 3 rounds"));
}

#[test]
fn new_reader_rerun_over_a_recording() {
    let roster = json!({"left": [{"name": "Derke", "agent": "Sova", "puuid": "b1", "team_id": "Blue"},
                                 {"name": "Boaster", "agent": "Sage", "puuid": "b2", "team_id": "Blue"}],
                        "right": [{"name": "TenZ", "agent": "Jett", "puuid": "r1", "team_id": "Red"},
                                  {"name": "Zekken", "agent": "Omen", "puuid": "r2", "team_id": "Red"}]});
    let seen = [("left", 1, "Sova"), ("left", 2, "Sage"), ("right", 1, "Jett"), ("right", 2, "Omen")];
    let mut events = vec![(0.0, "reading", json!({"source": "riot", "riot_roster": roster}))];
    let mut t = 1.0;
    let mut scores = vec![(0, 0); 8];
    scores.extend([(0, 1); 3]);
    scores.extend([(0, 11); 3]);
    scores.extend([(0, 1); 2]);
    scores.extend([(1, 1); 3]);
    scores.extend([(1, 2); 3]);
    for (l, r) in scores {
        let sc = json!({"left": l, "right": r});
        let obs = json!({"source": "screen", "match": {"score": sc},
                         "players": seen.iter().map(|(a, b, _)| json!({"team": a, "slot": b, "alive": true})).collect::<Vec<_>>(),
                         "seen_agents": seen.iter().map(|(a, b, c)| json!([a, b, c])).collect::<Vec<_>>()});
        events.push((t, "obs", obs));
        events.push((t, "reading", json!({"source": "screen", "match": {"score": sc},
                                          "players": seen.iter().map(|(a, b, c)| json!({"team": a, "slot": b, "agent": c})).collect::<Vec<_>>()})));
        t += 0.5;
    }
    let tmp = tempfile::tempdir().unwrap();
    let lines: Vec<String> = events.iter().map(|(t, k, d)| json!({"t": t, "kind": k, "data": d}).to_string()).collect();
    std::fs::write(tmp.path().join("events.jsonl"), lines.join("\n") + "\n").unwrap();
    std::fs::write(tmp.path().join("match-details.json"), details().to_string()).unwrap();
    let live = replay::report(tmp.path(), Some(&agents()), "reading");
    let new = replay::report(tmp.path(), Some(&agents()), "rerun");
    assert_eq!(live["score"]["wrong_scores_shown"], 1);
    assert_eq!(new["score"]["wrong_scores_shown"], 0);
    assert_eq!(new["score"]["rounds_shown"], 3);
    assert_eq!(new["names"], json!({"right": 4, "of": 4}));
}

#[test]
fn a_recording_read_back() {
    use scc_valreader::pil::Image;
    use scc_valreader::recorder::MatchRecorder;
    let tmp = tempfile::tempdir().unwrap();
    let rec = MatchRecorder::new(tmp.path().join("recordings"), Box::new(|| true), "v1");
    rec.set_frame_every(0.0);
    rec.seen("select", "");
    let folder = rec.current().unwrap();
    rec.attach("riot-core-game.json", &json!({"MatchID": "m1"}), None);
    rec.seen("match", "Lotus");
    rec.frame(&Image::new_rgb(64, 36, [0, 0, 0]));
    rec.event("reading", &json!({"source": "screen", "match": {"score": {"left": 1, "right": 0}}}));
    rec.stop("test");
    rec.attach("match-details.json", &details(), Some("m1"));
    assert!(folder.join("match-details.json").is_file());
    assert_eq!(replay::load_readings(&folder, "reading").len(), 1);
    assert!(replay::report(&folder, Some(&agents()), "reading").get("rounds").is_some());
}

#[test]
fn ocr_and_shape() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("events.jsonl"), json!({"t": 1, "kind": "obs", "data": {
        "match": {"score": {"left": 1, "right": 1}, "score_shape": {"left": 12, "right": 11}},
        "players": [{"team": "left", "slot": 1, "kills": 1, "deaths": 2, "assists": 3, "kda_shape": [11, 2, 3]},
                    {"team": "left", "slot": 2, "kills": 4, "deaths": 0, "assists": 0}]}}).to_string() + "\n").unwrap();
    let ocr = replay::raw_readings(folder.path(), "ocr")[0].1.clone();
    let shape = replay::raw_readings(folder.path(), "shape")[0].1.clone();
    assert_eq!(ocr["match"]["score"], json!({"left": 1, "right": 1}));
    assert_eq!(shape["match"]["score"], json!({"left": 12, "right": 11}));
    assert_eq!(shape["players"][0]["kills"], 11);
    assert!(shape["players"][1].get("kills").is_none());
}
