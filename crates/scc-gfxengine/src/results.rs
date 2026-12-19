//! Port of apps/gfxengine/gfxengine/results.py: past match results (the
//! Recent Results graphic's matches, kept per tournament), importing them
//! from a spreadsheet, and the "Results" data table.

use crate::py::{self, g, list};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

pub const MAX: usize = 400;
pub const SLOTS: usize = 8;
pub const KEYS: [&str; 6] = ["label", "date", "team1", "score1", "team2", "score2"];

pub fn default() -> Value {
    json!([])
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

fn score(v: &Value) -> String {
    let s = py::cut(py::str_or_blank(v).trim(), 6);
    match py::parse_float(&s) {
        Some(f) if f.is_finite() && f == f.trunc() => format!("{}", f as i64),
        Some(f) if f.is_nan() => s,
        Some(_) => s,
        None => s,
    }
}

fn re(cell: &'static OnceLock<Regex>, p: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(p).unwrap())
}

pub fn clean(results: &Value) -> Value {
    static ISO: OnceLock<Regex> = OnceLock::new();
    let mut out = vec![];
    for r in list(results).iter().take(MAX) {
        if !r.is_object() {
            continue;
        }
        let id = py::cut(&py::or_str(g(r, "id")), 20);
        let mut x = Map::new();
        x.insert("id".into(), json!(if id.is_empty() { new_id() } else { id }));
        for k in KEYS {
            let v = if k.starts_with("score") { score(g(r, k)) } else { py::cut(&py::squash_ws(&py::or_str(g(r, k))), 120) };
            x.insert(k.into(), json!(v));
        }
        let date = x["date"].as_str().unwrap().to_string();
        if !date.is_empty() && !re(&ISO, r"^\d{4}-\d{2}-\d{2}$").is_match(&date) {
            x.insert("date".into(), json!(parse_date(&date)));
        }
        if !x["team1"].as_str().unwrap().is_empty() || !x["team2"].as_str().unwrap().is_empty() {
            out.push(Value::Object(x));
        }
    }
    Value::Array(out)
}

/// A date as YYYY-MM-DD, from the ways spreadsheets write them ("" if it isn't one).
pub fn parse_date(v: &str) -> String {
    static A: OnceLock<Regex> = OnceLock::new();
    static B: OnceLock<Regex> = OnceLock::new();
    let v = v.trim();
    if let Some(m) = re(&A, r"^(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})").captures(v) {
        return format!("{}-{:02}-{:02}", &m[1], m[2].parse::<u32>().unwrap_or(0), m[3].parse::<u32>().unwrap_or(0));
    }
    if let Some(m) = re(&B, r"^(\d{1,2})[-/.](\d{1,2})[-/.](\d{2,4})$").captures(v) {
        let y = m[3].parse::<i64>().unwrap_or(0) + if m[3].len() == 2 { 2000 } else { 0 };
        return format!("{}-{:02}-{:02}", y, m[1].parse::<u32>().unwrap_or(0), m[2].parse::<u32>().unwrap_or(0));
    }
    String::new()
}

fn s<'a>(r: &'a Value, k: &str) -> &'a str {
    r.get(k).and_then(Value::as_str).unwrap_or("")
}

/// The team's matches, newest first, the team on the left.
pub fn for_team(results: &Value, team: &str) -> Vec<Value> {
    let team_low = team.trim().to_lowercase();
    let mut ordered: Vec<(usize, &Value)> = list(results).iter().enumerate().collect();
    // sorted(key=(date, n), reverse=True)
    ordered.sort_by(|a, b| (s(b.1, "date"), b.0).cmp(&(s(a.1, "date"), a.0)));
    let mut out = vec![];
    for (_, r) in ordered {
        let (t1, t2) = (s(r, "team1").to_lowercase(), s(r, "team2").to_lowercase());
        if !team_low.is_empty() && team_low != t1 && team_low != t2 {
            continue;
        }
        let flip = !team_low.is_empty() && t2 == team_low && t1 != team_low;
        let (us, them) = if flip { (("team2", "score2"), ("team1", "score1")) } else { (("team1", "score1"), ("team2", "score2")) };
        let (a, b) = (s(r, us.1), s(r, them.1));
        let res = match (py::parse_float(a), py::parse_float(b)) {
            (Some(x), Some(y)) => {
                if x > y {
                    "W"
                } else if x < y {
                    "L"
                } else {
                    "D"
                }
            }
            _ => "",
        };
        out.push(json!({"label": s(r, "label"), "date": s(r, "date"), "team": s(r, us.0), "opponent": s(r, them.0),
            "score": if !a.is_empty() || !b.is_empty() { format!("{}-{}", a, b) } else { String::new() },
            "us": a, "them": b, "result": res}));
    }
    out
}

/// The "Results" data table. find(name) -> a team from the team list.
pub fn rows(results: &Value, team: &str, find: Option<&dyn Fn(&str) -> Option<Value>>, title: &str, source: &str) -> Vec<Vec<String>> {
    let none = |_: &str| None;
    let find: &dyn Fn(&str) -> Option<Value> = match find {
        Some(f) => f,
        None => &none,
    };
    let info = if !team.is_empty() { find(team) } else { None }.unwrap_or_else(py::obj);
    let matches = for_team(&clean(results), team);
    let wins = matches.iter().filter(|m| m["result"] == "W").count();
    let losses = matches.iter().filter(|m| m["result"] == "L").count();
    let st = |v: &Value, k: &str| py::or_str(g(v, k));
    let short = st(&info, "short");
    let mut out: Vec<Vec<String>> = vec![
        vec!["Field".into(), "Value".into()],
        vec!["Team".into(), team.into()],
        vec!["Team short".into(), if short.is_empty() { team.into() } else { short }],
        vec!["Team logo".into(), py::str_or_blank(g(&info, "logo"))],
        vec!["Title".into(), title.into()],
        vec!["Count".into(), matches.len().to_string()],
        vec!["Record".into(), if matches.is_empty() { String::new() } else { format!("{}-{}", wins, losses) }],
        vec!["Wins".into(), wins.to_string()],
        vec!["Losses".into(), losses.to_string()],
        vec!["Source".into(), source.into()],
    ];
    for n in 1..=SLOTS {
        let k = format!("Match {}", n);
        let Some(m) = matches.get(n - 1) else {
            for x in [" label", " date", " team", " team logo", " opponent", " opponent short", " opponent logo", " score",
                " team score", " opponent score", " result", " won", " show"] {
                out.push(vec![format!("{}{}", k, x), String::new()]);
            }
            continue;
        };
        let us = find(m["team"].as_str().unwrap()).unwrap_or_else(py::obj);
        let them = find(m["opponent"].as_str().unwrap()).unwrap_or_else(py::obj);
        let ms = |x: &str| py::pystr(&m[x]);
        let us_logo = st(&us, "logo");
        let them_short = st(&them, "short");
        out.push(vec![format!("{} label", k), ms("label")]);
        out.push(vec![format!("{} date", k), ms("date")]);
        out.push(vec![format!("{} team", k), ms("team")]);
        out.push(vec![format!("{} team logo", k), if us_logo.is_empty() { st(&info, "logo") } else { us_logo }]);
        out.push(vec![format!("{} opponent", k), ms("opponent")]);
        out.push(vec![format!("{} opponent short", k), if them_short.is_empty() { ms("opponent") } else { them_short }]);
        out.push(vec![format!("{} opponent logo", k), py::str_or_blank(g(&them, "logo"))]);
        out.push(vec![format!("{} score", k), ms("score")]);
        out.push(vec![format!("{} team score", k), ms("us")]);
        out.push(vec![format!("{} opponent score", k), ms("them")]);
        out.push(vec![format!("{} result", k), ms("result")]);
        out.push(vec![format!("{} won", k), if m["result"] == "W" { "1" } else { "" }.into()]);
        out.push(vec![format!("{} show", k), "1".into()]);
    }
    out
}

// --- importing a spreadsheet --------------------------------------------------------

fn column_re(k: &str) -> &'static Regex {
    static R: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    let all = R.get_or_init(|| {
        [
            ("label", r"label|week|round|stage|game|match|title|name"),
            ("date", r"date|day|played|when"),
            ("team1", r"team ?1|team ?a|^home|^left|^team$|^us$|^our team"),
            ("team2", r"team ?2|team ?b|^away|^right|opponent|^vs\.?$|^versus"),
            ("score1", r"score ?1|score ?a|home score|left score|team ?1 score|team ?a score|^score$|^us$|^for$|our score"),
            ("score2", r"score ?2|score ?b|away score|right score|team ?2 score|team ?b score|opponent score|their score|^them$|^against$"),
        ]
        .into_iter()
        .map(|(k, p)| (k, Regex::new(p).unwrap()))
        .collect()
    });
    &all.iter().find(|(n, _)| *n == k).unwrap().1
}

/// Which column is which, from a heading row (None if it isn't one).
fn columns(head: &[String]) -> Option<Vec<(&'static str, usize)>> {
    let head: Vec<String> = head.iter().map(|h| h.trim().to_lowercase()).collect();
    let mut found: Vec<(&'static str, usize)> = vec![];
    for k in ["score1", "score2", "team1", "team2", "date", "label"] {
        for (i, h) in head.iter().enumerate() {
            if found.iter().any(|f| f.1 == i) || h.is_empty() {
                continue;
            }
            if column_re(k).is_match(h) {
                found.push((k, i));
                break;
            }
        }
    }
    if found.iter().any(|f| f.0 == "team1") && found.iter().any(|f| f.0 == "team2") {
        Some(found)
    } else {
        None
    }
}

fn score_in_one() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^\s*(\d+)\s*[-–:]\s*(\d+)\s*$")
}

/// Matches from a spreadsheet's rows (see the Python).
pub fn from_rows(rows: &[Vec<String>]) -> Value {
    let rows: Vec<&Vec<String>> = rows.iter().filter(|r| r.iter().any(|c| !c.trim().is_empty())).collect();
    if rows.is_empty() {
        return json!([]);
    }
    let cols = columns(rows[0]);
    let body = if cols.is_some() { &rows[1..] } else { &rows[..] };
    let mut out = vec![];
    for r in body {
        let cell = |i: Option<usize>| i.and_then(|i| r.get(i)).map(|c| c.trim().to_string()).unwrap_or_default();
        let mut x: Map<String, Value> = Map::new();
        if let Some(cols) = &cols {
            for k in KEYS {
                x.insert(k.into(), json!(cell(cols.iter().find(|c| c.0 == k).map(|c| c.1))));
            }
            if x["score2"].as_str().unwrap().is_empty() {
                let s1 = x["score1"].as_str().unwrap().to_string();
                if let Some(m) = score_in_one().captures(&s1) {
                    x.insert("score1".into(), json!(&m[1]));
                    x.insert("score2".into(), json!(&m[2]));
                }
            }
        } else {
            let mut cells: Vec<String> = (0..r.len()).map(|i| cell(Some(i))).collect();
            let one = cells.iter().position(|c| score_in_one().is_match(c));
            match one {
                Some(o) if o > 0 && o < cells.len() - 1 => {
                    let m = score_in_one().captures(&cells[o]).unwrap();
                    let (before, after) = (&cells[..o], &cells[o + 1..]);
                    x.insert("team1".into(), json!(before[before.len() - 1]));
                    x.insert("score1".into(), json!(&m[1]));
                    x.insert("score2".into(), json!(&m[2]));
                    x.insert("team2".into(), json!(after[0]));
                    x.insert("label".into(), json!(if before.len() > 1 { before[0].clone() } else { String::new() }));
                    x.insert("date".into(), json!(if before.len() > 2 { before[1].clone() } else { String::new() }));
                }
                _ => {
                    while cells.len() < 6 {
                        cells.push(String::new());
                    }
                    for (k, v) in ["label", "date", "team1", "score1", "score2", "team2"].iter().zip(cells.iter()) {
                        x.insert(k.to_string(), json!(v));
                    }
                }
            }
        }
        let date = x.get("date").and_then(Value::as_str).unwrap_or("").to_string();
        if !date.is_empty() {
            x.insert("date".into(), json!(parse_date(&date)));
        }
        let t1 = x.get("team1").and_then(Value::as_str).unwrap_or("");
        let t2 = x.get("team2").and_then(Value::as_str).unwrap_or("");
        if !t1.is_empty() || !t2.is_empty() {
            out.push(Value::Object(x));
        }
    }
    clean(&Value::Array(out))
}

fn merge_key(r: &Value) -> (String, String, String, String) {
    let mut t = [s(r, "team1").to_lowercase(), s(r, "team2").to_lowercase()];
    t.sort();
    (s(r, "date").to_string(), s(r, "label").to_lowercase(), t[0].clone(), t[1].clone())
}

/// Imported matches added to the ones there (the same match is updated, not added again).
pub fn merge(old: &Value, new: &Value) -> Value {
    let mut old: Vec<Value> = clean(old).as_array().cloned().unwrap_or_default();
    let mut at: std::collections::HashMap<(String, String, String, String), usize> =
        old.iter().enumerate().map(|(i, r)| (merge_key(r), i)).collect();
    for r in clean(new).as_array().cloned().unwrap_or_default() {
        let k = merge_key(&r);
        if let Some(&i) = at.get(&k) {
            let keep = old[i]["id"].clone();
            let mut r2 = r.clone();
            r2["id"] = keep;
            old[i] = r2;
        } else {
            at.insert(k, old.len());
            old.push(r);
        }
    }
    old.truncate(MAX);
    Value::Array(old)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rows_of(t: &[&[&str]]) -> Vec<Vec<String>> {
        t.iter().map(|r| r.iter().map(|s| s.to_string()).collect()).collect()
    }
    #[test]
    fn import_and_for_team() {
        let r = from_rows(&rows_of(&[&["Date", "Label", "Team 1", "Score 1", "Score 2", "Team 2"], &["10/2/26", "W1", "SCC", "3", "1", "GMU"]]));
        assert_eq!(r[0]["date"], "2026-10-02");
        assert_eq!(r[0]["team1"], "SCC");
        assert_eq!(r[0]["score2"], "1");
        let r2 = from_rows(&rows_of(&[&["W2", "2026-10-09", "GMU", "2-0", "SCC"]]));
        assert_eq!(r2[0]["team1"], "GMU");
        assert_eq!(r2[0]["label"], "W2");
        let all = merge(&r, &r2);
        let m = for_team(&all, "scc");
        assert_eq!(m[0]["result"], "L");
        assert_eq!(m[0]["team"], "SCC");
        assert_eq!(m[0]["score"], "0-2");
        assert_eq!(m[1]["result"], "W");
        let again = merge(&all, &r2);
        assert_eq!(again.as_array().unwrap().len(), 2);
        assert_eq!(score(&json!("3.0")), "3");
        assert_eq!(score(&json!(2)), "2");
        assert_eq!(score(&json!("x")), "x");
    }
}
