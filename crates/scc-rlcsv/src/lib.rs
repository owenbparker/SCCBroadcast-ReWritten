//! Rocket League stats to CSV, by itself, as the game sends them (owen, 2026-12-16).
//!
//! The Rust side of SCCBE `apps/rlhud/rlhud/csvexport.py` (PR #179): same
//! files, same columns, same remembered state (`csv-export.json`), so either
//! app carries on the other's files.
//!
//! - `Live - players.csv`: the match now, one row a player, rewritten as the
//!   game sends (the caller limits it to 4 a second, `WRITE_EVERY`).
//! - `Matches/<date> <hhmm> <Blue> vs <Orange>.csv`: that match, Live then
//!   Final (or Not finished), with Win / Loss.
//! - `All players.csv`, `All matches.csv`, `All goals.csv`: only ever added to.
//!
//! Never loses data: the All files are append-only (an older file with other
//! columns is renamed `(before ...)`), numbers never go down within a match,
//! players who leave keep their last stats (Left early = Yes), a restart
//! carries on the same match file, a finished match is added once, and a
//! file another program holds (Excel) stays queued until it can be written.
//! Times come from the caller ([`Stamp`]), so the crate needs no clock.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const LIVE_FILE: &str = "Live - players.csv";
pub const ALL_PLAYERS: &str = "All players.csv";
pub const ALL_MATCHES: &str = "All matches.csv";
pub const ALL_GOALS: &str = "All goals.csv";
pub const MATCH_DIR: &str = "Matches";
pub const WRITE_EVERY: f64 = 0.25;
pub const RETRY_EVERY: f64 = 3.0;
pub const KEEP_MATCHES: usize = 200;
const BOM: &str = "\u{feff}";
pub const SIDES: [&str; 2] = ["Blue", "Orange"];

pub const PLAYER_COLUMNS: [&str; 26] = [
    "Match ID",
    "Date",
    "Start time",
    "Status",
    "Arena",
    "Event",
    "Stage",
    "Blue team",
    "Orange team",
    "Blue goals",
    "Orange goals",
    "Side",
    "Team",
    "Player",
    "Platform ID",
    "Score",
    "Goals",
    "Assists",
    "Saves",
    "Shots",
    "Shooting %",
    "Touches",
    "Demos",
    "Result",
    "Left early",
    "Updated",
];
pub const MATCH_COLUMNS: [&str; 21] = [
    "Match ID",
    "Date",
    "Start time",
    "End time",
    "Status",
    "Arena",
    "Event",
    "Stage",
    "Best of",
    "Blue team",
    "Orange team",
    "Blue goals",
    "Orange goals",
    "Winner",
    "Overtime",
    "Blue shots",
    "Orange shots",
    "Blue saves",
    "Orange saves",
    "Blue demos",
    "Orange demos",
];
pub const GOAL_COLUMNS: [&str; 16] = [
    "Match ID",
    "Date",
    "Time",
    "Arena",
    "Blue team",
    "Orange team",
    "Goal #",
    "Side",
    "Team",
    "Scorer",
    "Assist",
    "Goal speed (km/h)",
    "Clock",
    "Overtime",
    "Blue goals",
    "Orange goals",
];
const COUNTED: [&str; 7] = ["Score", "Goals", "Assists", "Saves", "Shots", "Touches", "Demos"];

/// The time now, formatted by the caller (local time).
#[derive(Clone, Debug)]
pub struct Stamp {
    pub epoch: f64,
    pub date: String, // 2026-12-16
    pub time: String, // 20:47:05
    pub hhmm: String, // 2047
}

/// One player, as the game's UpdateState has them (GameState's player).
#[derive(Clone, Debug, Default)]
pub struct Player {
    pub team: u8, // 0 Blue, 1 Orange
    pub name: String,
    pub id: String, // PrimaryId
    pub score: i64,
    pub goals: i64,
    pub assists: i64,
    pub saves: i64,
    pub shots: i64,
    pub touches: i64,
    pub demos: i64,
    pub left: bool,
}

/// The match, as the HUD has it after a message.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub guid: String,
    pub arena: String,
    pub event: String,
    pub stage: String,
    pub best_of: String,
    pub team_names: [String; 2], // Players & Teams names (else the game's)
    pub goals: [i64; 2],
    pub overtime: bool,
    pub clock: i64,
    pub players: Vec<Player>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Match {
    pub guid: String,
    pub file: String,
    pub started: f64,
    pub ended: Option<f64>,
    pub status: String,
    pub date: String,
    pub time: String,
    #[serde(default)]
    pub players: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    pub head: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub goals: i64,
    #[serde(default)]
    pub totals_written: bool,
    #[serde(default)]
    pub winner: Option<u8>,
    #[serde(default)]
    pub updated: Option<f64>,
    /// fields this crate doesn't know, kept
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Saved {
    #[serde(default)]
    pub matches: BTreeMap<String, Match>,
    #[serde(default)]
    pub order: Vec<String>,
}

pub fn safe_name(text: &str, limit: usize) -> String {
    let t: String = text
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && !c.is_control())
        .collect();
    let t: String = t.trim_matches(|c| c == ' ' || c == '.').chars().take(limit).collect();
    if t.is_empty() {
        "Team".into()
    } else {
        t
    }
}

pub fn clock(seconds: i64, overtime: bool) -> String {
    let s = seconds.max(0);
    format!("{}{}:{:02}", if overtime { "+" } else { "" }, s / 60, s % 60)
}

fn cell(v: &str) -> String {
    if v.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

fn val_text(v: Option<&serde_json::Value>) -> String {
    match v {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Number(n)) => {
            if let Some(f) = n.as_f64().filter(|_| n.is_f64()) {
                format!("{f:?}")
            } else {
                n.to_string()
            }
        }
        Some(other) => other.to_string(),
    }
}

pub type Row = BTreeMap<String, serde_json::Value>;

pub fn csv_text(columns: &[&str], rows: &[Row], header: bool) -> String {
    let mut out = String::new();
    if header {
        out += &(columns.iter().map(|c| cell(c)).collect::<Vec<_>>().join(",") + "\r\n");
    }
    for r in rows {
        out += &(columns.iter().map(|c| cell(&val_text(r.get(*c)))).collect::<Vec<_>>().join(",") + "\r\n");
    }
    out
}

fn num(v: &serde_json::Value) -> i64 {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).unwrap_or(0)
}

fn pct(goals: i64, shots: i64) -> serde_json::Value {
    if shots > 0 {
        serde_json::json!(((1000.0 * goals as f64 / shots as f64).round()) / 10.0)
    } else {
        serde_json::json!(0.0)
    }
}

pub struct Exporter {
    pub folder: PathBuf,
    pub state_path: PathBuf,
    pub saved: Saved,
    pub current: Option<String>,
    pending: BTreeMap<String, String>,
    appends: Vec<(String, &'static [&'static str], Vec<Row>)>,
    pub last_error: String,
}

impl Exporter {
    /// folder: where the CSVs go; data_dir: where csv-export.json is kept.
    pub fn new(folder: impl Into<PathBuf>, data_dir: &Path) -> Self {
        let state_path = data_dir.join("csv-export.json");
        let saved =
            fs::read_to_string(&state_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Exporter {
            folder: folder.into(),
            state_path,
            saved,
            current: None,
            pending: BTreeMap::new(),
            appends: vec![],
            last_error: String::new(),
        }
    }

    pub fn waiting(&self) -> Vec<String> {
        self.pending.keys().cloned().chain(self.appends.iter().map(|a| a.0.clone())).collect()
    }

    fn store(&mut self) -> io::Result<()> {
        if self.saved.order.len() > KEEP_MATCHES {
            let drop: Vec<String> = self.saved.order.drain(..self.saved.order.len() - KEEP_MATCHES).collect();
            for g in drop {
                self.saved.matches.remove(&g);
            }
        }
        if let Some(d) = self.state_path.parent() {
            fs::create_dir_all(d)?;
        }
        let tmp = self.state_path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec(&self.saved).unwrap_or_default())?;
        fs::rename(tmp, &self.state_path)
    }

    /// The match file for this guid: an earlier one (also from before a restart), else a new one.
    pub fn open(&mut self, snap: &Snapshot, now: &Stamp) -> io::Result<()> {
        if !self.saved.matches.contains_key(&snap.guid) {
            let name = format!(
                "{} {} {} vs {}",
                now.date,
                now.hhmm,
                safe_name(&snap.team_names[0], 40),
                safe_name(&snap.team_names[1], 40)
            );
            let used: Vec<String> = self.saved.matches.values().map(|m| m.file.clone()).collect();
            let (mut file, mut n) = (format!("{name}.csv"), 2);
            while used.contains(&file) || self.folder.join(MATCH_DIR).join(&file).exists() {
                file = format!("{name} ({n}).csv");
                n += 1;
            }
            let m = Match {
                guid: snap.guid.clone(),
                file,
                started: now.epoch,
                status: "Live".into(),
                date: now.date.clone(),
                time: now.time.clone(),
                ..Default::default()
            };
            self.saved.matches.insert(snap.guid.clone(), m);
            self.saved.order.push(snap.guid.clone());
            self.store()?;
        }
        self.current = Some(snap.guid.clone());
        Ok(())
    }

    fn cur(&mut self) -> Option<&mut Match> {
        let g = self.current.clone()?;
        self.saved.matches.get_mut(&g)
    }

    /// An UpdateState: the match's numbers; true when anything changed (then write).
    pub fn update(&mut self, snap: &Snapshot, now: &Stamp) -> io::Result<bool> {
        if snap.guid.is_empty() {
            return Ok(false);
        }
        self.open(snap, now)?;
        let m = self.cur().expect("opened");
        if m.status != "Live" {
            return Ok(false);
        }
        let before = serde_json::to_string(&(&m.head, &m.players)).unwrap_or_default();
        let j = |v: &str| serde_json::Value::String(v.to_string());
        m.head = [
            ("Arena", j(&snap.arena)),
            ("Event", j(&snap.event)),
            ("Stage", j(&snap.stage)),
            ("Blue team", j(&snap.team_names[0])),
            ("Orange team", j(&snap.team_names[1])),
            ("Blue goals", snap.goals[0].into()),
            ("Orange goals", snap.goals[1].into()),
            ("Best of", j(&snap.best_of)),
            ("Overtime", j(if snap.overtime { "Yes" } else { "No" })),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let mut here = vec![];
        for p in &snap.players {
            if p.team > 1 {
                continue;
            }
            let key = format!("{}:{}", p.team, if p.id.is_empty() { &p.name } else { &p.id });
            here.push(key.clone());
            let old = m.players.get(&key).cloned().unwrap_or_default();
            let mut row: Row = BTreeMap::new();
            row.insert("Side".into(), j(SIDES[p.team as usize]));
            row.insert(
                "Player".into(),
                j(if p.name.is_empty() { old.get("Player").and_then(|v| v.as_str()).unwrap_or("") } else { &p.name }),
            );
            row.insert("Platform ID".into(), j(&p.id));
            for (k, v) in COUNTED.iter().zip([p.score, p.goals, p.assists, p.saves, p.shots, p.touches, p.demos]) {
                row.insert(k.to_string(), v.max(old.get(*k).map(num).unwrap_or(0)).into());
            }
            row.insert("Shooting %".into(), pct(num(&row["Goals"]), num(&row["Shots"])));
            row.insert("Left early".into(), j(if p.left { "Yes" } else { "No" }));
            m.players.insert(key, row);
        }
        for (k, r) in m.players.iter_mut() {
            if !here.contains(k) {
                r.insert("Left early".into(), j("Yes"));
            }
        }
        let changed = serde_json::to_string(&(&m.head, &m.players)).unwrap_or_default() != before;
        if changed {
            m.updated = Some(now.epoch);
        }
        Ok(changed)
    }

    /// The per-player rows of the current match, Blue first, best score first.
    pub fn rows(&self, updated: &str) -> Vec<Row> {
        let Some(m) = self.current.as_ref().and_then(|g| self.saved.matches.get(g)) else { return vec![] };
        let mut players: Vec<&Row> = m.players.values().collect();
        let side = |r: &Row| if r.get("Side").and_then(|v| v.as_str()) == Some("Blue") { 0 } else { 1 };
        players.sort_by(|a, b| {
            (side(a), -num(&a["Score"]), val_text(a.get("Player")).to_lowercase()).cmp(&(
                side(b),
                -num(&b["Score"]),
                val_text(b.get("Player")).to_lowercase(),
            ))
        });
        players
            .into_iter()
            .map(|r| {
                let mut row = m.head.clone();
                row.extend(r.clone());
                let s = val_text(r.get("Side"));
                let result = match (m.status.as_str(), m.winner) {
                    ("Final", Some(w)) => {
                        if SIDES[w as usize] == s {
                            "Win"
                        } else {
                            "Loss"
                        }
                    }
                    _ => "",
                };
                for (k, v) in [
                    ("Match ID", m.guid.clone()),
                    ("Date", m.date.clone()),
                    ("Start time", m.time.clone()),
                    ("Status", m.status.clone()),
                    ("Team", val_text(m.head.get(&format!("{s} team")))),
                    ("Result", result.into()),
                    ("Updated", updated.into()),
                ] {
                    row.insert(k.into(), v.into());
                }
                row
            })
            .collect()
    }

    /// GoalScored: a row in All goals.csv, now.
    pub fn goal(
        &mut self,
        snap: &Snapshot,
        scorer: &str,
        team: Option<u8>,
        assist: &str,
        speed: Option<f64>,
        now: &Stamp,
    ) {
        let Some(m) = self.cur() else { return };
        if m.status != "Live" {
            return;
        }
        m.goals += 1;
        let number = m.goals;
        let (guid, date) = (m.guid.clone(), m.date.clone());
        let side = team.filter(|t| *t < 2).map(|t| t as usize);
        let mut row: Row = BTreeMap::new();
        for (k, v) in [
            ("Match ID", guid.into()),
            ("Date", date.into()),
            ("Time", now.time.clone().into()),
            ("Arena", snap.arena.clone().into()),
            ("Blue team", snap.team_names[0].clone().into()),
            ("Orange team", snap.team_names[1].clone().into()),
            ("Goal #", number.into()),
            ("Side", side.map(|s| SIDES[s]).unwrap_or("").into()),
            ("Team", side.map(|s| snap.team_names[s].clone()).unwrap_or_default().into()),
            ("Scorer", scorer.into()),
            ("Assist", assist.into()),
            ("Goal speed (km/h)", speed.map(serde_json::Value::from).unwrap_or(serde_json::Value::Null)),
            ("Clock", clock(snap.clock, snap.overtime).into()),
            ("Overtime", (if snap.overtime { "Yes" } else { "No" }).into()),
            ("Blue goals", snap.goals[0].into()),
            ("Orange goals", snap.goals[1].into()),
        ] {
            row.insert(k.into(), v);
        }
        self.appends.push((ALL_GOALS.into(), &GOAL_COLUMNS, vec![row]));
        let _ = self.store();
    }

    /// MatchEnded ("Final") or the lobby closing early ("Not finished"): added to the All files once.
    pub fn finish(&mut self, snap: &Snapshot, winner: Option<u8>, status: &str, now: &Stamp) -> io::Result<()> {
        if self.cur().map(|m| m.status != "Live").unwrap_or(true) {
            return Ok(());
        }
        self.update(snap, now)?;
        let m = self.cur().expect("current");
        m.status = status.into();
        m.ended = Some(now.epoch);
        m.winner = winner.filter(|w| *w < 2).or_else(|| match status {
            "Final" if snap.goals[0] > snap.goals[1] => Some(0),
            "Final" if snap.goals[1] > snap.goals[0] => Some(1),
            _ => None,
        });
        let already = m.totals_written;
        m.totals_written = true;
        let (head, guid, date, start, win) = (m.head.clone(), m.guid.clone(), m.date.clone(), m.time.clone(), m.winner);
        let rows = self.rows(&now.time);
        if !already {
            let mut mr = head.clone();
            for (k, v) in [
                ("Match ID", guid),
                ("Date", date),
                ("Start time", start),
                ("End time", now.time.clone()),
                ("Status", status.to_string()),
                ("Winner", win.map(|w| val_text(head.get(&format!("{} team", SIDES[w as usize])))).unwrap_or_default()),
            ] {
                mr.insert(k.into(), v.into());
            }
            for s in SIDES {
                for k in ["Shots", "Saves", "Demos"] {
                    let total: i64 = rows.iter().filter(|r| val_text(r.get("Side")) == s).map(|r| num(&r[k])).sum();
                    mr.insert(format!("{s} {}", k.to_lowercase()), total.into());
                }
            }
            self.appends.push((ALL_MATCHES.into(), &MATCH_COLUMNS, vec![mr]));
            self.appends.push((ALL_PLAYERS.into(), &PLAYER_COLUMNS, rows));
        }
        self.store()
    }

    /// Queue the live + match files with the current rows (call after update()/finish()).
    pub fn queue_live(&mut self, updated: &str) {
        let Some(file) = self.current.as_ref().and_then(|g| self.saved.matches.get(g)).map(|m| m.file.clone()) else {
            return;
        };
        let text = csv_text(&PLAYER_COLUMNS, &self.rows(updated), true);
        self.pending.insert(format!("{MATCH_DIR}/{file}"), text.clone());
        self.pending.insert(LIVE_FILE.into(), text);
    }

    /// Write what's queued; what can't be written yet (a file open in Excel) stays queued.
    pub fn write_out(&mut self, before_stamp: &str) {
        if let Err(e) = fs::create_dir_all(self.folder.join(MATCH_DIR)) {
            self.last_error = format!("Stats to CSV: couldn't make the folder {} ({e})", self.folder.display());
            return;
        }
        let mut failed = None;
        for (rel, text) in std::mem::take(&mut self.pending) {
            let path = self.folder.join(&rel);
            let tmp = path.with_extension("csv.tmp");
            let r = fs::write(&tmp, format!("{BOM}{text}")).and_then(|_| fs::rename(&tmp, &path));
            if let Err(e) = r {
                failed = Some(format!(
                    "Stats to CSV: \"{rel}\" is open in another program (Excel?); it's written again once closed ({e})"
                ));
                self.pending.insert(rel, text);
            }
        }
        while let Some((rel, columns, rows)) = self.appends.first().cloned() {
            match append(&self.folder.join(&rel), columns, &rows, before_stamp) {
                Ok(()) => {
                    self.appends.remove(0);
                }
                Err(e) => {
                    failed = Some(format!("Stats to CSV: \"{rel}\" is open in another program (Excel?); the rows are added once it's closed ({e})"));
                    break;
                }
            }
        }
        self.last_error = failed.unwrap_or_default();
    }
}

/// Rows added to an All file: the header only on a new file; an older file
/// with other columns renamed "<name> (before <stamp>).csv", never overwritten.
pub fn append(path: &Path, columns: &[&str], rows: &[Row], before_stamp: &str) -> io::Result<()> {
    let mut new = fs::metadata(path).map(|m| m.len() == 0).unwrap_or(true);
    if !new {
        let text = fs::read_to_string(path)?;
        let first = text.trim_start_matches(BOM).lines().next().unwrap_or("").to_string();
        if first != csv_text(columns, &[], true).trim_end() {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("old");
            fs::rename(path, path.with_file_name(format!("{stem} (before {before_stamp}).csv")))?;
            new = true;
        }
    }
    let text = csv_text(columns, rows, new);
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(if new { format!("{BOM}{text}") } else { text }.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(n: f64) -> Stamp {
        Stamp { epoch: n, date: "2026-12-16".into(), time: "20:47:00".into(), hhmm: "2047".into() }
    }

    fn snap(guid: &str, b: i64, o: i64, zen: bool) -> Snapshot {
        let mut players = vec![
            Player {
                team: 0,
                name: "DRALII".into(),
                id: "Epic|1".into(),
                score: 100,
                goals: b,
                shots: 2,
                saves: 1,
                touches: 10,
                demos: 1,
                ..Default::default()
            },
            Player {
                team: 1,
                name: "ATOMIC".into(),
                id: "Steam|2".into(),
                score: 80,
                goals: o,
                shots: 1,
                saves: 2,
                touches: 8,
                ..Default::default()
            },
        ];
        if zen {
            players.push(Player {
                team: 1,
                name: "ZEN".into(),
                id: "Epic|3".into(),
                score: 300,
                goals: 2,
                shots: 3,
                ..Default::default()
            });
        }
        Snapshot {
            guid: guid.into(),
            arena: "Stadium_P".into(),
            team_names: ["SAINTS".into(), "FUEL / X".into()],
            goals: [b, o],
            clock: 120,
            players,
            ..Default::default()
        }
    }

    fn read(p: &Path) -> Vec<Vec<String>> {
        fs::read_to_string(p)
            .unwrap()
            .trim_start_matches(BOM)
            .lines()
            .map(|l| l.split(',').map(String::from).collect())
            .collect()
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("scc-rlcsv-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn live_final_once_and_restart() {
        let d = tmp("a");
        let out = d.join("out");
        let mut x = Exporter::new(&out, &d);
        assert!(x.update(&snap("G1", 0, 0, true), &stamp(1.0)).unwrap());
        x.queue_live("20:47:00");
        x.write_out("x");
        let files: Vec<_> =
            fs::read_dir(out.join(MATCH_DIR)).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(files, vec!["2026-12-16 2047 SAINTS vs FUEL  X.csv".to_string()]);
        let live = read(&out.join(LIVE_FILE));
        assert_eq!(live[0], PLAYER_COLUMNS.iter().map(|c| c.to_string()).collect::<Vec<_>>());
        assert_eq!(live.len(), 4);
        x.goal(&snap("G1", 1, 0, true), "DRALII", Some(0), "", Some(101.4), &stamp(2.0));
        // restart: ZEN gone, same file, ZEN kept as left early
        let mut y = Exporter::new(&out, &d);
        y.update(&snap("G1", 1, 0, false), &stamp(3.0)).unwrap();
        let rows = y.rows("t");
        let zen = rows.iter().find(|r| val_text(r.get("Player")) == "ZEN").unwrap();
        assert_eq!(val_text(zen.get("Left early")), "Yes");
        assert_eq!(num(&zen["Goals"]), 2);
        y.finish(&snap("G1", 1, 0, false), Some(0), "Final", &stamp(4.0)).unwrap();
        y.finish(&snap("G1", 1, 0, false), Some(0), "Final", &stamp(5.0)).unwrap();
        y.queue_live("t");
        y.write_out("x");
        let mut z = Exporter::new(&out, &d);
        z.update(&snap("G1", 1, 0, false), &stamp(6.0)).unwrap();
        z.finish(&snap("G1", 1, 0, false), Some(0), "Final", &stamp(6.0)).unwrap();
        z.write_out("x");
        let matches = read(&out.join(ALL_MATCHES));
        assert_eq!(matches.len(), 2); // header + one match
        assert_eq!(matches[1][13], "SAINTS");
        assert_eq!(read(&out.join(ALL_PLAYERS)).len(), 4);
        let m = read(&out.join(MATCH_DIR).join(&files[0]));
        assert!(m[1].contains(&"Final".to_string()) && m[1].contains(&"Win".to_string()));
        assert!(!out.join(ALL_GOALS).exists()); // (x's goal was queued, never written: x wasn't flushed)
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn old_columns_kept_and_locked_file_queued() {
        let d = tmp("b");
        let out = d.join("out");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join(ALL_GOALS), "Something,Else\r\n1,2\r\n").unwrap();
        let mut x = Exporter::new(&out, &d);
        x.update(&snap("G", 0, 0, false), &stamp(1.0)).unwrap();
        x.goal(&snap("G", 1, 0, false), "DRALII", Some(0), "", None, &stamp(2.0));
        x.write_out("2026-12-16 204700");
        assert!(out.join("All goals (before 2026-12-16 204700).csv").exists());
        assert_eq!(read(&out.join(ALL_GOALS)).len(), 2);
        // a folder where the live file should be stands in for a locked file
        fs::create_dir_all(out.join(LIVE_FILE)).unwrap();
        x.queue_live("t");
        x.write_out("x");
        assert_eq!(x.waiting(), vec![LIVE_FILE.to_string()]);
        assert!(x.last_error.contains("open in another program"));
        fs::remove_dir_all(out.join(LIVE_FILE)).unwrap();
        x.write_out("x");
        assert!(x.waiting().is_empty() && x.last_error.is_empty());
        let _ = fs::remove_dir_all(&d);
    }
}
