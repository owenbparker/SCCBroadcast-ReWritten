//! Port of apps/gfxengine/gfxengine/standings.py: the tournament standings
//! (the teams the Standings graphics list, 8 or 16), and the "Standings"
//! data table.

use crate::py::{self, g, list};
use serde_json::{json, Value};

pub const COUNTS: [i64; 2] = [8, 16];
pub const ROWS: usize = 16;

/// What a box can show: key -> (its title over the column, in the Tournament page's list).
pub fn stat_title(k: &str) -> Option<(&'static str, &'static str)> {
    Some(match k {
        "record" => ("W-L", "Record (W-L)"),
        "wins" => ("W", "Wins"),
        "losses" => ("L", "Losses"),
        "points" => ("PTS", "Points"),
        "winpct" => ("WIN %", "Win %"),
        "diff" => ("+/-", "Map difference (+/-)"),
        _ => return None,
    })
}

fn num(v: &Value) -> String {
    let s = py::cut(py::str_or_blank(v).trim(), 6);
    if py::parse_float(&s).is_some() {
        s
    } else {
        String::new()
    }
}

fn team(t: &Value) -> Value {
    let e = py::obj();
    let t = if t.is_object() { t } else { &e };
    json!({"name": py::clean_str(g(t, "name"), 120), "w": num(g(t, "w")), "l": num(g(t, "l")),
           "pts": num(g(t, "pts")), "diff": num(g(t, "diff"))})
}

pub fn default() -> Value {
    json!({"title": "", "subtitle": "LEADERBOARD", "count": 8, "stat": "record", "stat2": "",
           "teams": (0..ROWS).map(|_| team(&Value::Null)).collect::<Vec<_>>()})
}

pub fn clean(s: &Value) -> Value {
    let e = py::obj();
    let s = if s.is_object() { s } else { &e };
    let count = py::int_or(g(s, "count"), 8).unwrap_or(8);
    let mut teams: Vec<Value> = if g(s, "teams").is_array() { list(g(s, "teams")).iter().map(team).take(ROWS).collect() } else { vec![] };
    while teams.len() < ROWS {
        teams.push(team(&Value::Null));
    }
    let stat = g(s, "stat").as_str().filter(|k| stat_title(k).is_some()).unwrap_or("record").to_string();
    let stat2 = g(s, "stat2").as_str().filter(|k| stat_title(k).is_some() && *k != stat).unwrap_or("").to_string();
    let subtitle = if g(s, "subtitle").is_null() { "LEADERBOARD".to_string() } else { py::pystr(g(s, "subtitle")) };
    json!({"title": py::clean_str(g(s, "title"), 80), "subtitle": py::cut(subtitle.trim(), 80),
           "count": if COUNTS.contains(&count) { count } else { 8 }, "stat": stat, "stat2": stat2, "teams": teams})
}

fn int_of(v: &str) -> i64 {
    match py::parse_float(v) {
        Some(f) if f.is_finite() => f.trunc() as i64,
        _ => 0,
    }
}

/// What a box shows for a team ("" while nothing's entered).
pub fn value(t: &Value, stat: &str) -> String {
    let w = py::pystr(&t["w"]);
    let l = py::pystr(&t["l"]);
    match stat {
        "record" => {
            if !w.is_empty() || !l.is_empty() {
                format!("{}-{}", if w.is_empty() { "0" } else { &w }, if l.is_empty() { "0" } else { &l })
            } else {
                String::new()
            }
        }
        "wins" => w,
        "losses" => l,
        "points" => py::pystr(&t["pts"]),
        "diff" => {
            let d = py::pystr(&t["diff"]);
            if !d.is_empty() && py::parse_float(&d).unwrap_or(0.0) > 0.0 {
                format!("+{}", d.trim_start_matches('+'))
            } else {
                d
            }
        }
        "winpct" => {
            let played = int_of(&w) + int_of(&l);
            if played != 0 {
                format!("{}%", py::round0(100.0 * int_of(&w) as f64 / played as f64))
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

/// The "Standings" data table. find(name) -> a team from the team list.
pub fn rows(s: &Value, find: Option<crate::py::FindTeam>, event: &str) -> Vec<Vec<String>> {
    rows_clean(&clean(s), find, event)
}

/// [`rows`] of standings already cleaned (as in a cleaned Global).
pub fn rows_clean(s: &Value, find: Option<crate::py::FindTeam>, event: &str) -> Vec<Vec<String>> {
    let stat = py::pystr(&s["stat"]);
    let stat2 = py::pystr(&s["stat2"]);
    let title = py::pystr(&s["title"]);
    let r = |a: &str, b: String| vec![a.to_string(), b];
    let mut out = vec![
        r("Field", "Value".into()),
        r("Title", if title.is_empty() { event.to_string() } else { title }),
        r("Subtitle", py::pystr(&s["subtitle"])),
        r("Teams", py::pystr(&s["count"])),
        r("Stat 1 title", stat_title(&stat).unwrap().0.into()),
        r("Stat 2 title", if stat2.is_empty() { String::new() } else { stat_title(&stat2).unwrap().0.into() }),
        r("Stat 2 shown", if stat2.is_empty() { "" } else { "1" }.into()),
        r("One stat", if stat2.is_empty() { "1" } else { "" }.into()),
        r("Stat titles shown", "1".into()),
    ];
    let count = s["count"].as_i64().unwrap_or(8) as usize;
    for (i, t) in list(&s["teams"]).iter().take(count).enumerate() {
        let n = i + 1;
        let name = py::pystr(&t["name"]);
        let info = if !name.is_empty() { find.and_then(|f| f(&name)) } else { None }.unwrap_or_else(py::obj);
        let short = py::or_str(g(&info, "short"));
        out.push(vec![format!("Team {}", n), name.clone()]);
        out.push(vec![format!("Team {} short", n), if short.is_empty() { name.clone() } else { short }]);
        out.push(vec![format!("Team {} logo", n), py::str_or_blank(g(&info, "logo"))]);
        out.push(vec![format!("Team {} shown", n), if name.is_empty() { "" } else { "1" }.into()]);
        out.push(vec![format!("Team {} stat 1", n), value(t, &stat)]);
        out.push(vec![format!("Team {} stat 2", n), if stat2.is_empty() { String::new() } else { value(t, &stat2) }]);
        out.push(vec![format!("Team {} stat 2 shown", n), if !name.is_empty() && !stat2.is_empty() { "1" } else { "" }.into()]);
        out.push(vec![format!("Team {} wins", n), py::pystr(&t["w"])]);
        out.push(vec![format!("Team {} losses", n), py::pystr(&t["l"])]);
        out.push(vec![format!("Team {} points", n), py::pystr(&t["pts"])]);
        out.push(vec![format!("Team {} diff", n), value(t, "diff")]);
        out.push(vec![format!("Team {} record", n), value(t, "record")]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn values_and_rows() {
        let t = json!({"name": "A", "w": "6", "l": "1", "pts": "", "diff": "5"});
        assert_eq!(value(&t, "record"), "6-1");
        assert_eq!(value(&t, "diff"), "+5");
        assert_eq!(value(&t, "winpct"), "86%");
        let c = clean(&json!({"stat": "wins", "stat2": "wins", "teams": [{"name": " X ", "w": "abc"}]}));
        assert_eq!(c["stat2"], "");
        assert_eq!(c["teams"][0]["name"], "X");
        assert_eq!(c["teams"][0]["w"], "");
        assert_eq!(c["teams"].as_array().unwrap().len(), 16);
        let r = rows(&c, None, "EVENT");
        assert_eq!(r[1], vec!["Title".to_string(), "EVENT".into()]);
    }
}
