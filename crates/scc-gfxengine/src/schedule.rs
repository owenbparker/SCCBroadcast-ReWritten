//! Port of apps/gfxengine/gfxengine/schedule.py: the upcoming matches the
//! Schedule graphic lists, and the "Schedule" data table.

use crate::py::{self, g, list};
use chrono::Datelike;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

pub const COUNTS: [i64; 3] = [1, 2, 3];
pub const SLOTS: usize = 3;
pub const MAX: usize = 40;
pub const KEYS: [&str; 7] = ["tournament", "game", "type", "team1", "team2", "date", "time"];

fn re_date() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^\d{4}-\d{2}-\d{2}").unwrap())
}
fn re_time() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^\d{1,2}:\d{2}").unwrap())
}

pub fn default() -> Value {
    json!({"count": 3, "matches": []})
}

pub fn clean(s: &Value) -> Value {
    let count = py::int_or(g(s, "count"), 3).unwrap_or(3);
    let mut matches = vec![];
    for m in list(g(s, "matches")) {
        if !m.is_object() {
            continue;
        }
        let mut x = Map::new();
        for k in KEYS {
            x.insert(k.into(), json!(py::clean_str(g(m, k), 120)));
        }
        // (re.match: only the start has to look right)
        if !re_date().is_match(x["date"].as_str().unwrap()) {
            x.insert("date".into(), json!(""));
        }
        if !re_time().is_match(x["time"].as_str().unwrap()) {
            x.insert("time".into(), json!(""));
        }
        matches.push(Value::Object(x));
    }
    matches.truncate(MAX);
    json!({"count": if COUNTS.contains(&count) { count } else { 3 }, "matches": matches})
}

/// "WED 11/11  |  7:30 PM" (as much of it as is set).
pub fn when(m: &Value) -> String {
    let mut parts = vec![];
    let date = m["date"].as_str().unwrap_or("");
    if !date.is_empty() {
        // (date.fromisoformat: exactly YYYY-MM-DD)
        if date.len() == 10 {
            if let Ok(d) = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d") {
                parts.push(format!("{} {}/{}", d.format("%a").to_string().to_uppercase(), d.month(), d.day()));
            }
        }
    }
    let time = m["time"].as_str().unwrap_or("");
    if !time.is_empty() {
        let mut it = time.split(':');
        let h: i64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let mi: i64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        parts.push(format!("{}:{:02} {}", h12, mi, if h < 12 { "AM" } else { "PM" }));
    }
    parts.join("  |  ")
}

/// The "Schedule" data table. find(name) -> a team from the team list.
pub fn rows(s: &Value, find: Option<crate::py::FindTeam>) -> Vec<Vec<String>> {
    rows_clean(&clean(s), find)
}

/// [`rows`] of a schedule already cleaned (as in a cleaned Global).
pub fn rows_clean(s: &Value, find: Option<crate::py::FindTeam>) -> Vec<Vec<String>> {
    let ms = list(&s["matches"]);
    let shown = (s["count"].as_i64().unwrap_or(3) as usize).min(ms.len());
    let mut out = vec![vec!["Field".to_string(), "Value".to_string()], vec!["Count".into(), shown.to_string()]];
    let blank: Value = Value::Object(KEYS.iter().map(|k| (k.to_string(), json!(""))).collect());
    for n in 1..=SLOTS.max(ms.len()) {
        let m = if n <= ms.len() { &ms[n - 1] } else { &blank };
        let st = |k: &str| m[k].as_str().unwrap_or("").to_string();
        let game: Vec<String> = [st("game"), st("type")].into_iter().filter(|x| !x.is_empty()).collect();
        let teams: Vec<String> = [st("team1"), st("team2")].into_iter().filter(|x| !x.is_empty()).collect();
        out.push(vec![format!("Match {} tournament", n), st("tournament")]);
        out.push(vec![format!("Match {} game", n), game.join(" | ")]);
        out.push(vec![format!("Match {} teams", n), teams.join(" vs. ")]);
        out.push(vec![format!("Match {} when", n), when(m)]);
        out.push(vec![format!("Match {} show", n), if n <= shown { "1" } else { "" }.into()]);
        for t in 1..=2 {
            let name = st(&format!("team{}", t));
            let info = if !name.is_empty() { find.and_then(|f| f(&name)) } else { None }.unwrap_or_else(py::obj);
            out.push(vec![format!("Match {} team {}", n, t), name.clone()]);
            out.push(vec![format!("Match {} team {} logo", n, t), py::str_or_blank(g(&info, "logo"))]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rows_and_when() {
        let s = json!({"count": 2, "matches": [{"tournament": "NACE", "game": "ROCKET LEAGUE", "type": "PLAYOFFS",
            "team1": "George Mason", "team2": "St. Clair Saints", "date": "2026-11-11", "time": "19:30"}, {"date": "bad", "time": "7:5"}]});
        let r = rows(&s, None);
        let d: std::collections::HashMap<_, _> = r.iter().map(|x| (x[0].clone(), x[1].clone())).collect();
        assert_eq!(d["Match 1 when"], "WED 11/11  |  7:30 PM");
        assert_eq!(d["Match 1 game"], "ROCKET LEAGUE | PLAYOFFS");
        assert_eq!(d["Match 1 teams"], "George Mason vs. St. Clair Saints");
        assert_eq!(d["Count"], "2");
        assert_eq!(d["Match 3 show"], "");
        assert_eq!(clean(&s)["matches"][1]["date"], "");
        assert_eq!(clean(&s)["matches"][1]["time"], "");
    }
}
