//! Port of apps/gfxengine/gfxengine/tournament.py: the two brackets the SCC
//! bracket graphics show (the knockout "top" bracket, single or double
//! elimination, and the GSL groups), and the "Tournament" data table.

use crate::py::{self, g, list};
use serde_json::{json, Map, Value};

pub const SIZES: [i64; 2] = [8, 16];
pub const FORMATS: [&str; 2] = ["single", "double"];
pub const GROUP_NAMES: [&str; 8] = ["A", "B", "C", "D", "E", "F", "G", "H"];
pub const GROUP_COUNTS: [i64; 3] = [4, 6, 8];
pub const GROUP_MATCHES: [&str; 5] = ["Opening 1", "Opening 2", "Winners", "Elimination", "Decider"];

fn score(v: &Value) -> String {
    py::cut(py::str_or_blank(v).trim(), 6)
}

fn scores(raw: &Value, keys: &[String]) -> Value {
    let mut out = Map::new();
    if let Some(raw) = raw.as_object() {
        for k in keys {
            if let Some(Value::Array(pair)) = raw.get(k) {
                if pair.len() == 2 && pair.iter().any(|x| !score(x).is_empty()) {
                    out.insert(k.clone(), json!([score(&pair[0]), score(&pair[1])]));
                }
            }
        }
    }
    Value::Object(out)
}

pub fn match_keys(size: i64) -> Vec<String> {
    let (mut keys, mut n, mut r) = (vec![], size / 2, 1);
    while n >= 1 {
        for m in 1..=n {
            keys.push(format!("R{} M{}", r, m));
        }
        n /= 2;
        r += 1;
    }
    keys
}

pub fn lower_counts(size: i64) -> Vec<i64> {
    let (mut out, mut n) = (vec![], size / 4);
    while n >= 1 {
        out.push(n);
        out.push(n);
        n /= 2;
    }
    out
}

pub fn lower_keys(size: i64) -> Vec<String> {
    let mut out = vec![];
    for (r, n) in lower_counts(size).into_iter().enumerate() {
        for m in 1..=n {
            out.push(format!("L{} M{}", r + 1, m));
        }
    }
    out
}

pub fn all_keys() -> Vec<String> {
    let mut k = match_keys(16);
    k.extend(lower_keys(16));
    k.push("GF".into());
    k.push("GF2".into());
    k
}

/// A team's letter, for a bracket box with no logo: "Team Shaun" -> "S".
pub fn initial(name: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(?i)^\s*team\s+").unwrap());
    let n = re.replace(name, "");
    n.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

pub fn default() -> Value {
    let groups: Vec<Value> =
        GROUP_NAMES.iter().map(|g| json!({"name": format!("GROUP {}", g), "teams": ["", "", "", ""], "scores": {}})).collect();
    json!({"top": {"size": 8, "format": "single", "reset": true, "short": false, "teams": vec![""; 16], "scores": {}},
           "group_count": 4, "groups": groups})
}

fn team_list(v: &Value, n: usize) -> Vec<Value> {
    let mut t: Vec<Value> = list(v).iter().map(|x| json!(py::clean_str(x, 120))).take(n).collect();
    while t.len() < n {
        t.push(json!(""));
    }
    t
}

pub fn clean(t: &Value) -> Value {
    let empty = py::obj();
    let t = if t.is_object() { t } else { &empty };
    let top = if g(t, "top").is_object() { g(t, "top") } else { &empty };
    let size = py::int_or(g(top, "size"), 8).unwrap_or(8);
    let size = if SIZES.contains(&size) { size } else { 8 };
    let fmt = match g(top, "format").as_str() {
        Some(f) if FORMATS.contains(&f) => f,
        _ => "single",
    };
    let raw_teams: Vec<Value> = list(g(top, "teams")).iter().map(|x| json!(py::clean_str(x, 120))).take(16).collect();
    let mut teams = raw_teams;
    while teams.len() < 16 {
        teams.push(json!(""));
    }
    let mut out = Map::new();
    out.insert(
        "top".into(),
        json!({"size": size, "format": fmt, "reset": g(top, "reset") != &json!(false), "short": py::truthy(g(top, "short")),
               "teams": teams, "scores": scores(g(top, "scores"), &all_keys())}),
    );
    let groups = list(g(t, "groups"));
    let count = py::int_or(g(t, "group_count"), 4).unwrap_or(4);
    out.insert("group_count".into(), json!(if GROUP_COUNTS.contains(&count) { count } else { 4 }));
    let gm: Vec<String> = GROUP_MATCHES.iter().map(|s| s.to_string()).collect();
    let mut gs = vec![];
    for (i, gname) in GROUP_NAMES.iter().enumerate() {
        let raw = groups.get(i).filter(|x| x.is_object()).unwrap_or(&empty);
        let name = if py::truthy(g(raw, "name")) { py::pystr(g(raw, "name")) } else { format!("GROUP {}", gname) };
        gs.push(json!({"name": py::cut(&name, 40), "teams": team_list(g(raw, "teams"), 4), "scores": scores(g(raw, "scores"), &gm)}));
    }
    out.insert("groups".into(), Value::Array(gs));
    Value::Object(out)
}

fn sc(v: &Value) -> Option<f64> {
    py::pyfloat(v)
}

/// (winner, loser) of a match, or ("", "") while it isn't decided.
pub fn result(a: &str, b: &str, score: &Value, byes: bool) -> (String, String) {
    if byes && !a.is_empty() && b.is_empty() {
        return (a.into(), String::new());
    }
    if byes && !b.is_empty() && a.is_empty() {
        return (b.into(), String::new());
    }
    if a.is_empty() || b.is_empty() || !py::truthy(score) {
        return (String::new(), String::new());
    }
    let (Some(sa), Some(sb)) = (sc(&score[0]), sc(&score[1])) else { return (String::new(), String::new()) };
    if sa == sb {
        return (String::new(), String::new());
    }
    if sa > sb {
        (a.into(), b.into())
    } else {
        (b.into(), a.into())
    }
}

type Slot = Option<String>;

fn entered(top: &Value) -> Vec<Slot> {
    let size = top["size"].as_i64().unwrap_or(8) as usize;
    let teams: Vec<String> = list(&top["teams"]).iter().take(size).map(py::pystr).collect();
    if teams.iter().any(|t| !t.is_empty()) {
        teams.into_iter().map(Some).collect()
    } else {
        vec![None; teams.len()]
    }
}

fn kind(a: &Slot, b: &Slot) -> &'static str {
    let n = (a.as_deref() != Some("")) as usize + (b.as_deref() != Some("")) as usize;
    ["none", "bye", "match"][n]
}

fn shown(x: &Slot) -> String {
    x.clone().unwrap_or_default()
}

fn play(a: &Slot, b: &Slot, score: &Value) -> (Slot, Slot) {
    if a.as_deref() == Some("") || b.as_deref() == Some("") {
        return (if a.as_deref() == Some("") { b.clone() } else { a.clone() }, Some(String::new()));
    }
    let (Some(a), Some(b)) = (a, b) else { return (None, None) };
    let (w, l) = result(a, b, score, false);
    (if w.is_empty() { None } else { Some(w) }, if l.is_empty() { None } else { Some(l) })
}

fn blank_score() -> Value {
    json!(["", ""])
}

fn score_of(scores: &Value, key: &str) -> Value {
    scores.get(key).cloned().unwrap_or_else(blank_score)
}

fn mk(a: &Slot, b: &Slot, score: Value, w: &Slot, with_kind: bool) -> Value {
    let mut m = json!({"teams": [shown(a), shown(b)], "score": score, "winner": shown(w)});
    if with_kind {
        m["kind"] = json!(kind(a, b));
    }
    m
}

/// ([[match...] per round], champion) of a single elimination bracket.
pub fn top_rounds(top: &Value) -> (Vec<Vec<Value>>, String) {
    let mut cur = entered(top);
    let (mut rounds, mut r) = (vec![], 1);
    while cur.len() > 1 {
        let (mut matches, mut wins) = (vec![], vec![]);
        for m in 0..cur.len() / 2 {
            let (a, b) = (&cur[2 * m], &cur[2 * m + 1]);
            let score = score_of(&top["scores"], &format!("R{} M{}", r, m + 1));
            let (w, _) = play(a, b, &score);
            matches.push(mk(a, b, score, &w, true));
            wins.push(w);
        }
        rounds.push(matches);
        cur = wins;
        r += 1;
    }
    let champ = cur.first().map(shown).unwrap_or_default();
    (rounds, champ)
}

pub fn entrants(top: &Value) -> i64 {
    let size = top["size"].as_i64().unwrap_or(8);
    let n = list(&top["teams"]).iter().take(size as usize).filter(|x| py::truthy(x)).count() as i64;
    if (2..size).contains(&n) {
        n
    } else {
        size
    }
}

pub struct Double {
    pub upper: Vec<Vec<Value>>,
    pub lower: Vec<Vec<Value>>,
    pub gf: Value,
    pub gf2: Option<Value>,
}

pub fn double_rounds(top: &Value) -> (Double, String) {
    let sc = &top["scores"];
    let mut cur = entered(top);
    let (mut upper, mut drops, mut r) = (vec![], vec![], 1);
    while cur.len() > 1 {
        let (mut matches, mut wins, mut losses) = (vec![], vec![], vec![]);
        for m in 0..cur.len() / 2 {
            let (a, b) = (&cur[2 * m], &cur[2 * m + 1]);
            let score = score_of(sc, &format!("R{} M{}", r, m + 1));
            let (w, l) = play(a, b, &score);
            matches.push(mk(a, b, score, &w, true));
            wins.push(w);
            losses.push(l);
        }
        upper.push(matches);
        drops.push(losses);
        cur = wins;
        r += 1;
    }
    let up_champ = cur.first().cloned().unwrap_or(None);
    let mut lower: Vec<Vec<Value>> = vec![];
    let first = drops.first().cloned().unwrap_or_default();
    let entries: Vec<(Slot, Slot)> = (0..first.len() / 2).map(|i| (first[2 * i].clone(), first[2 * i + 1].clone())).collect();
    let mut li = 1;
    let mut play_round = |pairs: Vec<(Slot, Slot)>, lower: &mut Vec<Vec<Value>>| -> Vec<Slot> {
        let (mut matches, mut wins) = (vec![], vec![]);
        for (m, (a, b)) in pairs.iter().enumerate() {
            let score = score_of(sc, &format!("L{} M{}", li, m + 1));
            let (w, _) = play(a, b, &score);
            matches.push(mk(a, b, score, &w, true));
            wins.push(w);
        }
        lower.push(matches);
        li += 1;
        wins
    };
    let mut cur = play_round(entries, &mut lower);
    for d in drops.iter().skip(1) {
        let pairs: Vec<(Slot, Slot)> = cur.iter().cloned().zip(d.iter().rev().cloned()).collect();
        cur = play_round(pairs, &mut lower);
        if cur.len() > 1 {
            let pairs: Vec<(Slot, Slot)> = (0..cur.len() / 2).map(|i| (cur[2 * i].clone(), cur[2 * i + 1].clone())).collect();
            cur = play_round(pairs, &mut lower);
        }
    }
    let low_champ = cur.first().cloned().unwrap_or(None);
    let gs = score_of(sc, "GF");
    let (w, _) = play(&up_champ, &low_champ, &gs);
    let gf = json!({"teams": [shown(&up_champ), shown(&low_champ)], "score": gs, "winner": shown(&w)});
    let mut gf2 = None;
    let mut champion = w.clone();
    if top.get("reset") != Some(&json!(false)) {
        let mut x = json!({"teams": ["", ""], "score": score_of(sc, "GF2"), "winner": ""});
        let wtrue = w.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
        let lc = low_champ.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
        let uc = up_champ.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
        if wtrue && lc && w == low_champ && uc {
            x["teams"] = json!([shown(&up_champ), shown(&low_champ)]);
            let s2 = x["score"].clone();
            let (c, _) = play(&up_champ, &low_champ, &s2);
            champion = c;
            x["winner"] = json!(shown(&champion));
        }
        gf2 = Some(x);
    }
    (Double { upper, lower, gf, gf2 }, shown(&champion))
}

/// ({match: {"teams", "score", "winner", "loser"}} in order, 1st, 2nd).
pub fn group_matches(group: &Value) -> (Vec<(String, Value)>, String, String) {
    let t: Vec<String> = list(&group["teams"]).iter().map(py::pystr).collect();
    let tt = |i: usize| t.get(i).cloned().unwrap_or_default();
    let sc = &group["scores"];
    let mut out = vec![];
    let mut playg = |name: &str, a: String, b: String| {
        let score = score_of(sc, name);
        let (w, l) = result(&a, &b, &score, false);
        out.push((name.to_string(), json!({"teams": [a, b], "score": score, "winner": w, "loser": l})));
        (w, l)
    };
    let (w1, l1) = playg("Opening 1", tt(0), tt(1));
    let (w2, l2) = playg("Opening 2", tt(2), tt(3));
    let (first, wl) = playg("Winners", w1, w2);
    let (ew, _) = playg("Elimination", l1, l2);
    let (second, _) = playg("Decider", wl, ew);
    (out, first, second)
}

/// The "Tournament" data table. find(name) -> a team from the team list.
pub fn rows(t: &Value, find: Option<crate::py::FindTeam>) -> Vec<Vec<String>> {
    rows_clean(&clean(t), find)
}

/// [`rows`] of a bracket already cleaned (as in a cleaned Global).
pub fn rows_clean(t: &Value, find: Option<crate::py::FindTeam>) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = vec![vec!["Field".into(), "Value".into()]];
    let team = |out: &mut Vec<Vec<String>>, label: &str, name: &str, score: Option<&Value>| {
        let info = if !name.is_empty() { find.and_then(|f| f(name)) } else { None }.unwrap_or_else(py::obj);
        let short = py::or_str(g(&info, "short"));
        out.push(vec![label.into(), name.into()]);
        out.push(vec![format!("{} short", label), if short.is_empty() { name.into() } else { short }]);
        out.push(vec![format!("{} logo", label), py::str_or_blank(g(&info, "logo"))]);
        out.push(vec![format!("{} initial", label), initial(name)]);
        if let Some(s) = score {
            out.push(vec![format!("{} score", label), py::pystr(s)]);
        }
    };
    let top = &t["top"];
    out.push(vec!["Top teams".into(), entrants(top).to_string()]);
    out.push(vec!["Top size".into(), py::pystr(&top["size"])]);
    out.push(vec!["Top format".into(), py::pystr(&top["format"])]);
    out.push(vec!["Top reset".into(), if top["reset"] == json!(true) { "on" } else { "off" }.into()]);
    out.push(vec!["Top short names".into(), if top["short"] == json!(true) { "on" } else { "off" }.into()]);
    let matches = |out: &mut Vec<Vec<String>>, prefix: &str, rounds: &[Vec<Value>]| {
        for (r, ms) in rounds.iter().enumerate() {
            for (m, mt) in ms.iter().enumerate() {
                for s in 0..2 {
                    team(out, &format!("Top {}{} M{} team {}", prefix, r + 1, m + 1, s + 1), mt["teams"][s].as_str().unwrap_or(""), Some(&mt["score"][s]));
                }
                out.push(vec![format!("Top {}{} M{} winner", prefix, r + 1, m + 1), py::pystr(&mt["winner"])]);
                let k = mt.get("kind").and_then(Value::as_str).unwrap_or("match");
                out.push(vec![format!("Top {}{} M{} kind", prefix, r + 1, m + 1), k.into()]);
            }
        }
    };
    if top["format"] == "double" {
        let (d, champion) = double_rounds(top);
        matches(&mut out, "R", &d.upper);
        matches(&mut out, "L", &d.lower);
        let blank = json!({"teams": ["", ""], "score": ["", ""]});
        for (key, m) in [("GF", Some(&d.gf)), ("GF2", d.gf2.as_ref())] {
            let mm = m.unwrap_or(&blank);
            for s in 0..2 {
                team(&mut out, &format!("Top {} team {}", key, s + 1), mm["teams"][s].as_str().unwrap_or(""), Some(&mm["score"][s]));
            }
            out.push(vec![format!("Top {} winner", key), m.map(|x| py::pystr(&x["winner"])).unwrap_or_default()]);
        }
        team(&mut out, "Top champion", &champion, None);
        let last_up = &d.upper[d.upper.len() - 1][0];
        let last_low = &d.lower[d.lower.len() - 1][0];
        let semis = [(last_up, 0), (last_up, 1), (last_low, 0), (last_low, 1)];
        for (i, (m, s)) in semis.iter().enumerate() {
            team(&mut out, &format!("Top semi {}", i + 1), m["teams"][*s].as_str().unwrap_or(""), Some(&m["score"][*s]));
        }
        for s in 0..2 {
            team(&mut out, &format!("Top final {}", s + 1), d.gf["teams"][s].as_str().unwrap_or(""), Some(&d.gf["score"][s]));
        }
    } else {
        let (rounds, champion) = top_rounds(top);
        matches(&mut out, "R", &rounds);
        team(&mut out, "Top champion", &champion, None);
        if rounds.len() >= 2 {
            let mut i = 1;
            for m in &rounds[rounds.len() - 2] {
                for s in 0..2 {
                    team(&mut out, &format!("Top semi {}", i), m["teams"][s].as_str().unwrap_or(""), Some(&m["score"][s]));
                    i += 1;
                }
            }
        }
        let fin = &rounds[rounds.len() - 1][0];
        for s in 0..2 {
            team(&mut out, &format!("Top final {}", s + 1), fin["teams"][s].as_str().unwrap_or(""), Some(&fin["score"][s]));
        }
    }
    out.push(vec!["Groups".into(), py::pystr(&t["group_count"])]);
    for (gname, group) in GROUP_NAMES.iter().zip(list(&t["groups"])) {
        out.push(vec![format!("Group {} name", gname), py::pystr(&group["name"])]);
        let (ms, first, second) = group_matches(group);
        for (name, m) in &ms {
            for s in 0..2 {
                team(&mut out, &format!("Group {} {} team {}", gname, name, s + 1), m["teams"][s].as_str().unwrap_or(""), Some(&m["score"][s]));
            }
        }
        team(&mut out, &format!("Group {} 1st", gname), &first, None);
        team(&mut out, &format!("Group {} 2nd", gname), &second, None);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(rows: &[Vec<String>]) -> std::collections::HashMap<String, String> {
        rows.iter().skip(1).map(|r| (r[0].clone(), r[1].clone())).collect()
    }

    #[test]
    fn team_initial() {
        assert_eq!(initial("Team Shaun"), "S");
        assert_eq!(initial("  team   fuel"), "F");
        assert_eq!(initial("Saints"), "S");
        assert_eq!(initial(""), "");
    }

    #[test]
    fn knockout_winners_go_through() {
        let mut t = default();
        t["top"]["teams"] = json!(["A", "B", "C", "D", "E", "F", "G", "H", "", "", "", "", "", "", "", ""]);
        t["top"]["scores"] = json!({"R1 M1": ["2", "1"], "R1 M2": ["0", "2"], "R2 M1": ["1", "2"]});
        let r = d(&rows(&t, None));
        assert_eq!(r["Top R2 M1 team 1"], "A");
        assert_eq!(r["Top R2 M1 team 2"], "D");
        assert_eq!(r["Top R3 M1 team 1"], "D");
        assert_eq!(r["Top R1 M1 winner"], "A");
        assert_eq!(r["Top champion"], "");
        assert_eq!(r["Top teams"], "8");
    }

    #[test]
    fn byes() {
        let mut t = default();
        t["top"]["size"] = json!(16);
        let mut teams: Vec<String> = (1..=12).map(|i| format!("T{}", i)).collect();
        teams.extend(vec![String::new(); 4]);
        t["top"]["teams"] = json!(teams);
        let r = d(&rows(&t, None));
        assert_eq!(r["Top teams"], "12");
        assert_eq!(r["Top R1 M7 kind"], "none");
        assert_eq!(r["Top R1 M1 kind"], "match");
        let mut t2 = default();
        t2["top"]["teams"] = json!(["A", "", "C", "D"]);
        let r = d(&rows(&t2, None));
        assert_eq!(r["Top R1 M1 kind"], "bye");
        assert_eq!(r["Top R2 M1 team 1"], "A");
    }

    #[test]
    fn double_elimination() {
        let mut t = default();
        t["top"]["format"] = json!("double");
        t["top"]["teams"] = json!(["A", "B", "C", "D", "E", "F", "G", "H"]);
        let mut sc = Map::new();
        for k in ["R1 M1", "R1 M2", "R1 M3", "R1 M4", "R2 M1", "R2 M2", "R3 M1"] {
            sc.insert(k.into(), json!(["2", "0"]));
        }
        for k in ["L1 M1", "L1 M2", "L2 M1", "L2 M2", "L3 M1", "L4 M1"] {
            sc.insert(k.into(), json!(["2", "0"]));
        }
        sc.insert("GF".into(), json!(["0", "2"]));
        sc.insert("GF2".into(), json!(["2", "1"]));
        t["top"]["scores"] = Value::Object(sc);
        let r = d(&rows(&t, None));
        assert_eq!(r["Top GF team 1"], "A");
        assert_eq!(r["Top GF2 team 1"], "A");
        assert_eq!(r["Top champion"], "A");
        assert_eq!(r["Top format"], "double");
    }

    #[test]
    fn groups() {
        let mut t = default();
        t["groups"][0]["teams"] = json!(["A", "B", "C", "D"]);
        t["groups"][0]["scores"] = json!({"Opening 1": ["2", "0"], "Opening 2": ["2", "1"], "Winners": ["1", "2"],
                                          "Elimination": ["2", "0"], "Decider": ["2", "0"]});
        let r = d(&rows(&t, None));
        assert_eq!(r["Group A 1st"], "C");
        assert_eq!(r["Group A 2nd"], "A");
        assert_eq!(r["Groups"], "4");
        let c = clean(&json!({"group_count": 6, "groups": [{"name": "X"}]}));
        assert_eq!(c["group_count"], 6);
        assert_eq!(c["groups"].as_array().unwrap().len(), 8);
        assert_eq!(c["groups"][0]["name"], "X");
    }
}
