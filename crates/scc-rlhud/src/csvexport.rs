//! Port of apps/rlhud/rlhud/csvexport.py: the players' stats into CSV files.
//!
//! The export itself is `scc_rlcsv` (shared with anything else that writes
//! the Rocket League CSV files); this is the HUD's side of it: made on the
//! HUD's settings and log, fed what the HUD's [`GameState`] holds after each
//! Stats API message.

use crate::config::Config;
use crate::game::GameState;
use scc_core::log::Log;
use scc_rlcsv::{ClockFn, CsvExport, View};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

/// `CsvExport(config, data_dir, log, clock)`.
pub fn new(config: Arc<Config>, data_dir: PathBuf, log: Arc<Log>, clock: Option<ClockFn>) -> CsvExport {
    CsvExport::new(Box::new(move || config.get()), &data_dir, Box::new(move |m: &str, level: &str| {
        log.log(m, level);
    }), clock)
}

/// `csv.feed(event, data, state)`: one Stats API message, after the
/// GameState took it (the state is only read when the export is on).
pub fn feed(csv: &CsvExport, event: &str, data: &Value, state: &GameState) -> Result<(), String> {
    csv.feed(event, data, || view(state))
}

/// What the export reads of the GameState.
pub fn view(state: &GameState) -> View {
    state.with(|g| View {
        match_guid: g.match_guid.clone(),
        players: g.players.clone(),
        teams: g.teams.to_vec(),
        arena: g.arena.clone(),
        overtime: g.overtime,
        clock: json!(g.clock),
        winner: g.winner.clone(),
        phase: g.phase.clone(),
        goal: g.goal.clone(),
    })
}

#[cfg(test)]
mod tests {
    //! tests/test_csvexport.py
    use super::*;
    use parking_lot::Mutex;
    use scc_rlcsv::{ALL_GOALS, ALL_MATCHES, ALL_PLAYERS, LIVE_FILE};
    use std::collections::BTreeMap;
    use std::path::Path;

    fn update(guid: &str, blue: i64, orange: i64, a: Option<Value>, b: Option<Value>, c: Option<Value>) -> Value {
        let mut p1 = json!({"Name": "DRALII", "PrimaryId": "Epic|1", "Shortcut": 1, "TeamNum": 0, "Score": 100, "Goals": blue,
                            "Shots": 2, "Assists": 0, "Saves": 1, "Touches": 10, "Demos": 1});
        let mut p2 = json!({"Name": "ATOMIC", "PrimaryId": "Steam|2", "Shortcut": 4, "TeamNum": 1, "Score": 80, "Goals": orange,
                            "Shots": 1, "Assists": 0, "Saves": 2, "Touches": 8, "Demos": 0});
        for (p, extra) in [(&mut p1, a), (&mut p2, b)] {
            if let Some(Value::Object(e)) = extra {
                for (k, v) in e {
                    p[k] = v;
                }
            }
        }
        let mut players = vec![p1, p2];
        if let Some(c) = c {
            players.push(c);
        }
        json!({"MatchGuid": guid, "Players": players,
               "Game": {"Teams": [{"Name": "BLUE", "TeamNum": 0, "Score": blue}, {"Name": "ORANGE", "TeamNum": 1, "Score": orange}],
                        "TimeSeconds": 120, "bOvertime": false, "Arena": "Stadium_P"}})
    }

    fn up(blue: i64, orange: i64) -> Value {
        update("G1", blue, orange, None, None, None)
    }

    /// `csv.DictReader` over a file written as utf-8-sig.
    fn read(path: &Path) -> Vec<BTreeMap<String, String>> {
        let text = std::fs::read_to_string(path).unwrap();
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let mut records = parse_csv(text);
        if records.is_empty() {
            return vec![];
        }
        let header = records.remove(0);
        records.into_iter().filter(|r| !r.is_empty()).map(|r| header.iter().cloned().zip(r).collect()).collect()
    }

    fn parse_csv(text: &str) -> Vec<Vec<String>> {
        let mut out = Vec::new();
        let mut rec = Vec::new();
        let mut cell = String::new();
        let mut quoted = false;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if quoted {
                if c == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        cell.push('"');
                    } else {
                        quoted = false;
                    }
                } else {
                    cell.push(c);
                }
            } else if c == '"' {
                quoted = true;
            } else if c == ',' {
                rec.push(std::mem::take(&mut cell));
            } else if c == '\r' || c == '\n' {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                rec.push(std::mem::take(&mut cell));
                out.push(std::mem::take(&mut rec));
            } else {
                cell.push(c);
            }
        }
        if !cell.is_empty() || !rec.is_empty() {
            rec.push(cell);
            out.push(rec);
        }
        out
    }

    struct Harness {
        config: Arc<Config>,
        state: GameState,
        csv: CsvExport,
        clock: Arc<Mutex<f64>>,
    }

    impl Harness {
        fn new(tmp: &Path, clock: Arc<Mutex<f64>>) -> Harness {
            let config = Arc::new(Config::open(&tmp.join("config.json")));
            config
                .update(&json!({"csv_export": {"folder": tmp.join("out").to_string_lossy()},
                                "left": {"name": "SAINTS"}, "right": {"name": "FUEL / X"}}))
                .unwrap();
            let c = clock.clone();
            let csv = new(config.clone(), tmp.to_path_buf(), scc_core::log::get("rlhud-test"), Some(Box::new(move || *c.lock())));
            Harness { config, state: GameState::new(), csv, clock }
        }

        fn send(&self, event: &str, data: Value) {
            let _ = self.state.apply(event, &data, None);
            feed(&self.csv, event, &data, &self.state).unwrap();
            *self.clock.lock() += 1.0; // (past the quarter-second write limit)
        }
    }

    struct Setup {
        _dir: tempfile::TempDir,
        tmp: PathBuf,
        out: PathBuf,
        now: Arc<Mutex<f64>>,
        h: Harness,
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().to_path_buf();
        // (time.mktime((2026, 12, 16, 20, 47, 0, ...)): local time)
        use chrono::TimeZone;
        let t = chrono::Local.with_ymd_and_hms(2026, 12, 16, 20, 47, 0).single().unwrap().timestamp() as f64;
        let now = Arc::new(Mutex::new(t));
        let h = Harness::new(&tmp, now.clone());
        Setup { out: tmp.join("out"), tmp, now, h, _dir: dir }
    }

    impl Setup {
        fn match_file(&self) -> PathBuf {
            let files: Vec<_> = std::fs::read_dir(self.out.join("Matches")).unwrap().flatten().map(|e| e.path()).collect();
            assert_eq!(files.len(), 1, "{:?}", files);
            files[0].clone()
        }
    }

    fn col(rows: &[BTreeMap<String, String>], i: usize, k: &str) -> String {
        rows[i].get(k).cloned().unwrap_or_default()
    }

    #[test]
    fn live_and_match_files_update_as_the_game_sends() {
        let s = setup();
        let h = &s.h;
        h.send("MatchCreated", json!({}));
        h.send("UpdateState", up(0, 0));
        let live = read(&s.out.join(LIVE_FILE));
        assert_eq!(live.iter().map(|r| r["Player"].clone()).collect::<Vec<_>>(), ["DRALII", "ATOMIC"]);
        assert_eq!(col(&live, 0, "Team"), "SAINTS");
        assert_eq!(col(&live, 1, "Team"), "FUEL / X");
        assert_eq!(col(&live, 0, "Status"), "Live");
        assert_eq!(col(&live, 0, "Shooting %"), "0.0");
        let name = s.match_file().file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.contains("SAINTS vs FUEL  X"), "{}", name); // (no slash in a file name)
        assert!(name.starts_with("2026-12-16 2047"), "{}", name);
        h.send("GoalScored", json!({"Scorer": {"Name": "DRALII", "TeamNum": 0}, "GoalSpeed": 101.4}));
        h.send("UpdateState", up(1, 0));
        let live = read(&s.match_file());
        assert_eq!(col(&live, 0, "Goals"), "1");
        assert_eq!(col(&live, 0, "Shooting %"), "50.0");
        assert_eq!(col(&live, 0, "Blue goals"), "1");
        let goals = read(&s.out.join(ALL_GOALS));
        assert_eq!(goals.len(), 1);
        assert_eq!(
            (col(&goals, 0, "Scorer"), col(&goals, 0, "Team"), col(&goals, 0, "Goal #"), col(&goals, 0, "Clock")),
            ("DRALII".into(), "SAINTS".into(), "1".into(), "2:00".into())
        );
        assert!(!s.out.join(ALL_MATCHES).exists()); // (only finished matches)
    }

    #[test]
    fn match_end_is_final_and_added_once() {
        let s = setup();
        let h = &s.h;
        h.send("MatchCreated", json!({}));
        h.send("UpdateState", up(2, 1));
        h.send("MatchEnded", json!({"WinnerTeamNum": 0}));
        h.send("UpdateState", up(2, 1));
        h.send("PodiumStart", json!({}));
        h.send("MatchDestroyed", json!({}));
        let rows = read(&s.match_file());
        assert_eq!(rows.iter().map(|r| r["Status"].clone()).collect::<Vec<_>>(), ["Final", "Final"]);
        assert_eq!(rows.iter().map(|r| r["Result"].clone()).collect::<Vec<_>>(), ["Win", "Loss"]);
        let matches = read(&s.out.join(ALL_MATCHES));
        assert_eq!(matches.len(), 1);
        assert_eq!(
            (col(&matches, 0, "Winner"), col(&matches, 0, "Blue goals"), col(&matches, 0, "Orange goals")),
            ("SAINTS".into(), "2".into(), "1".into())
        );
        assert_eq!(col(&matches, 0, "Blue shots"), "2");
        assert_eq!(read(&s.out.join(ALL_PLAYERS)).len(), 2);
        // a restart on the end screen: nothing added twice
        let h2 = Harness::new(&s.tmp, s.now.clone());
        h2.send("UpdateState", up(2, 1));
        h2.send("MatchEnded", json!({"WinnerTeamNum": 0}));
        assert_eq!(read(&s.out.join(ALL_MATCHES)).len(), 1);
        assert_eq!(read(&s.out.join(ALL_PLAYERS)).len(), 2);
        // the next match: a new file, added under the first
        h2.send("MatchCreated", json!({}));
        h2.send("UpdateState", update("G2", 0, 3, None, None, None));
        h2.send("MatchEnded", json!({"WinnerTeamNum": 1}));
        assert_eq!(std::fs::read_dir(s.out.join("Matches")).unwrap().count(), 2);
        let matches = read(&s.out.join(ALL_MATCHES));
        assert_eq!(matches.iter().map(|m| m["Winner"].clone()).collect::<Vec<_>>(), ["SAINTS", "FUEL / X"]);
        assert_eq!(read(&s.out.join(ALL_PLAYERS)).len(), 4);
    }

    #[test]
    fn restart_mid_match_carries_on_and_keeps_players_who_left() {
        let s = setup();
        let h = &s.h;
        h.send("MatchCreated", json!({}));
        let third = json!({"Name": "ZEN", "PrimaryId": "Epic|3", "TeamNum": 1, "Score": 300, "Goals": 2, "Shots": 3, "Touches": 20});
        h.send("UpdateState", update("G1", 0, 2, None, None, Some(third)));
        h.send("GoalScored", json!({"Scorer": {"Name": "ZEN", "TeamNum": 1}}));
        let first = s.match_file();
        // the HUD restarts: ZEN has left meanwhile, and the same match carries on
        let h2 = Harness::new(&s.tmp, s.now.clone());
        h2.send("UpdateState", up(0, 2));
        assert_eq!(s.match_file(), first);
        let rows: BTreeMap<String, BTreeMap<String, String>> = read(&first).into_iter().map(|r| (r["Player"].clone(), r)).collect();
        assert_eq!(rows.keys().cloned().collect::<Vec<_>>(), ["ATOMIC", "DRALII", "ZEN"]);
        assert_eq!((rows["ZEN"]["Goals"].as_str(), rows["ZEN"]["Left early"].as_str()), ("2", "Yes"));
        // the next goal after the restart is numbered on
        h2.send("GoalScored", json!({"Scorer": {"Name": "ATOMIC", "TeamNum": 1}}));
        let goals = read(&s.out.join(ALL_GOALS));
        assert_eq!(goals.iter().map(|g| g["Goal #"].clone()).collect::<Vec<_>>(), ["1", "2"]);
    }

    #[test]
    fn file_open_in_excel_is_written_later_and_nothing_dropped() {
        let s = setup();
        let h = &s.h;
        h.send("MatchCreated", json!({}));
        h.send("UpdateState", up(0, 0));
        // (a file another program holds: here, a folder in its place)
        let blocked = s.out.join(LIVE_FILE);
        std::fs::remove_file(&blocked).unwrap();
        std::fs::create_dir(&blocked).unwrap();
        h.send("UpdateState", up(1, 0));
        let info = h.csv.info();
        assert!(info["waiting"].as_array().unwrap().contains(&json!(LIVE_FILE)), "{}", info);
        assert!(info["error"].as_str().unwrap().contains("open in another program"));
        assert_eq!(col(&read(&s.match_file()), 0, "Goals"), "1"); // (the other files still written)
        std::fs::remove_dir(&blocked).unwrap();
        h.csv.retry();
        assert_eq!(col(&read(&blocked), 0, "Goals"), "1");
        assert_eq!(h.csv.info()["error"], "");
    }

    #[test]
    fn off_and_demo_never_write() {
        let s = setup();
        s.h.config.update(&json!({"csv_export": {"on": false}})).unwrap();
        s.h.send("UpdateState", up(0, 0));
        assert!(!s.out.exists());
    }

    #[test]
    fn old_file_with_other_columns_is_kept() {
        let s = setup();
        std::fs::create_dir_all(&s.out).unwrap();
        let old = s.out.join(ALL_MATCHES);
        std::fs::write(&old, "Something,Else\n1,2\n").unwrap();
        s.h.send("UpdateState", up(1, 0));
        s.h.send("MatchEnded", json!({"WinnerTeamNum": 0}));
        let kept: Vec<_> = std::fs::read_dir(&s.out)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("All matches (before"))
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(read(&old).len(), 1);
    }

    #[test]
    fn no_match_guid_offline() {
        let s = setup();
        let h = &s.h;
        h.send("MatchCreated", json!({}));
        h.send("UpdateState", update("", 0, 0, None, None, None));
        h.send("UpdateState", update("", 1, 0, None, None, None));
        let rows = read(&s.match_file());
        assert!(col(&rows, 0, "Match ID").starts_with("local-"));
        assert_eq!(col(&rows, 0, "Goals"), "1");
    }
}
