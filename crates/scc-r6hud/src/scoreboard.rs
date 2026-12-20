//! Port of apps/r6hud/r6hud/scoreboard.py: reads the players' stats off
//! Siege's scoreboard (Tab, or the end of the match), with Windows' text
//! recognition (`scc_shared::ocrtable`, shared with the Overwatch HUD).
//!
//! Siege's scoreboard is two tables of five, one team over the other: each
//! row the operator, the player's name, then their points, kills, assists
//! and deaths (and ping). Its column titles are icons, not words, so which
//! number is which comes from where it stands: the points are the column
//! with the biggest numbers, and the order after it is postgame.board_cols
//! ("score,kills,assists,deaths" unless set otherwise). Ping and anything
//! else after them is left out.
//!
//! What this gives (per map, as the game counts it): kills, assists, deaths
//! and points. Rounds come from the HUD's round score. Entry, KOST and
//! plants aren't on the scoreboard: they stay as typed (or as a match replay
//! read them).

use crate::names::same_player;
use crate::py_str;
use scc_core::pyjson::truthy;
use scc_core::util::get;
use scc_shared::ocrtable::{self, median, Row, W};
use serde_json::{json, Map, Value};
use std::path::Path;

pub const ORDER: [&str; 4] = ["score", "kills", "assists", "deaths"];
pub const KNOWN: [&str; 5] = ["score", "kills", "assists", "deaths", "ping"];

/// `ocrtable.FONT = ocrtable.FONT or WEB_DIR/fonts/Inter.ttf`.
pub fn set_font(web: &Path) {
    ocrtable::set_font(Some(web.join("fonts").join("Inter.ttf")));
}

/// `order_of(text)`: "score,kills,assists,deaths" -> the columns' order (bad
/// names dropped).
pub fn order_of(text: &Value) -> Vec<String> {
    let t = if truthy(text) { py_str(text) } else { String::new() };
    let cols: Vec<String> = t.split(',').map(|c| c.trim().to_lowercase()).filter(|c| !c.is_empty() && KNOWN.contains(&c.as_str())).collect();
    if cols.iter().any(|c| c == "kills") && cols.iter().any(|c| c == "deaths") {
        cols
    } else {
        ORDER.iter().map(|s| s.to_string()).collect()
    }
}

fn cmp_f(a: f64, b: f64) -> std::cmp::Ordering {
    a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
}

/// `_clusters(rows, tall)`: the x positions the rows' numbers line up in,
/// left to right: [(x, [values])] for columns at least half the rows have a
/// number in.
pub fn clusters(rows: &[Row], tall: f64) -> Vec<(f64, Vec<i64>)> {
    let mut pts: Vec<(f64, i64)> = rows.iter().flat_map(|r| r.nums.iter().filter_map(|(v, x)| v.map(|v| (*x, v)))).collect();
    pts.sort_by(|a, b| cmp_f(a.0, b.0).then(a.1.cmp(&b.1)));
    let mut groups: Vec<Vec<(f64, i64)>> = Vec::new();
    for (x, v) in pts {
        match groups.last_mut() {
            Some(g) if x - g.last().unwrap().0 < 12f64.max(tall * 0.9) => g.push((x, v)),
            _ => groups.push(vec![(x, v)]),
        }
    }
    let need = 2usize.max(rows.len().div_ceil(2));
    groups.into_iter().filter(|g| g.len() >= need).map(|g| (median(g.iter().map(|p| p.0)), g.iter().map(|p| p.1).collect())).collect()
}

/// `columns(rows, order, tall)`: each stat's x for a team's rows: {stat: x}
/// (in the order's order).
pub fn columns(rows: &[Row], order: &[String], tall: f64) -> Vec<(String, f64)> {
    let cl = clusters(rows, tall);
    if cl.is_empty() {
        return vec![];
    }
    let start = match order.iter().position(|c| c == "score") {
        Some(i) => {
            // (the points: the biggest numbers, with room for the columns around them)
            let mut fits: Vec<usize> = (0..cl.len()).filter(|&s| s >= i && s - i + order.len() <= cl.len()).collect();
            if fits.is_empty() {
                fits = (0..cl.len()).collect();
            }
            let key = |k: usize| median(cl[k].1.iter().map(|v| *v as f64));
            let mut s = fits[0];
            for &k in &fits[1..] {
                // (max of (median, -k): the first of equal medians)
                if key(k) > key(s) {
                    s = k;
                }
            }
            s.saturating_sub(i)
        }
        None => 0,
    };
    order.iter().enumerate().filter(|(k, _)| start + k < cl.len()).map(|(k, c)| (c.clone(), cl[start + k].0)).collect()
}

/// `_values(row, cols)`.
pub fn values(row: &Row, cols: &[(String, f64)]) -> Map<String, Value> {
    let mut xs: Vec<f64> = cols.iter().map(|c| c.1).collect();
    xs.sort_by(|a, b| cmp_f(*a, *b));
    let gap = xs.windows(2).map(|w| w[1] - w[0]).fold(None, |m: Option<f64>, d| Some(m.map_or(d, |m| m.min(d)))).unwrap_or(200.0);
    let mut out = Map::new();
    for (c, _) in cols {
        if c != "ping" {
            out.insert(c.clone(), Value::Null);
        }
    }
    for (value, x) in &row.nums {
        let Some(value) = value else { continue };
        let mut best = &cols[0];
        for c in &cols[1..] {
            if (c.1 - x).abs() < (best.1 - x).abs() {
                best = c;
            }
        }
        let (col, cx) = best;
        if out.contains_key(col) && (cx - x).abs() < gap * 0.6 && out[col].is_null() {
            out.insert(col.clone(), json!(value));
        }
    }
    out
}

/// `split_teams(rows, width)`: the two tables: side by side (rows starting
/// far apart) or one over the other (split at the biggest gap between rows).
/// First = top / left.
pub fn split_teams(rows: &[Row], width: f64) -> [Vec<Row>; 2] {
    if rows.is_empty() {
        return [vec![], vec![]];
    }
    let mut xs: Vec<f64> = rows.iter().map(|r| r.x).collect();
    xs.sort_by(|a, b| cmp_f(*a, *b));
    let by_y = |mut v: Vec<Row>| {
        v.sort_by(|a, b| cmp_f(a.y, b.y));
        v
    };
    if let Some(split_x) = xs.windows(2).find(|w| w[1] - w[0] > width * 0.25).map(|w| w[1]) {
        return [
            by_y(rows.iter().filter(|r| r.x < split_x).cloned().collect()),
            by_y(rows.iter().filter(|r| r.x >= split_x).cloned().collect()),
        ];
    }
    let rows = by_y(rows.to_vec());
    if rows.len() < 2 {
        return [rows, vec![]];
    }
    let gaps: Vec<(f64, usize)> = (0..rows.len() - 1).map(|i| (rows[i + 1].y - rows[i].y, i)).collect();
    let step = median(gaps.iter().map(|g| g.0));
    // (max of (gap, i): the last of equal gaps)
    let (big, mut at) = gaps.iter().copied().fold(gaps[0], |m, g| if g.0 > m.0 || (g.0 == m.0 && g.1 > m.1) { g } else { m });
    if big < step * 1.4 && rows.len() <= 5 {
        return [rows, vec![]];
    }
    if big < step * 1.4 {
        // (evenly spaced: five and five)
        at = 4;
    }
    let (a, b) = rows.split_at((at + 1).min(rows.len()));
    [a.to_vec(), b.to_vec()]
}

/// `parse(rows, width, order)`: rows read off the picture -> {"teams":
/// [[{"name", "score", "kills", "assists", "deaths"}...] x2]}.
pub fn parse(rows: &[Row], width: f64, order: &[String]) -> Value {
    // (a row whose name couldn't be read still counts: its numbers go to a
    // player by where the row is)
    let rows: Vec<Row> = rows.iter().filter(|r| r.nums.len() >= 3).cloned().collect();
    let mut teams: Vec<Value> = Vec::new();
    for group in split_teams(&rows, width) {
        let group: Vec<Row> = group.into_iter().take(5).collect();
        if group.is_empty() {
            teams.push(json!([]));
            continue;
        }
        let tall = if group.len() > 1 { median(group.windows(2).map(|w| (w[1].y - w[0].y).abs())) / 2.0 } else { 20.0 };
        let cols = columns(&group, order, tall);
        if cols.iter().any(|c| c.0 == "kills") {
            teams.push(Value::Array(
                group
                    .iter()
                    .map(|r| {
                        let mut o = Map::new();
                        o.insert("name".into(), json!(r.name));
                        o.extend(values(r, &cols));
                        Value::Object(o)
                    })
                    .collect(),
            ));
        } else {
            teams.push(json!([]));
        }
    }
    teams.truncate(2);
    while teams.len() < 2 {
        teams.push(json!([]));
    }
    json!({ "teams": teams })
}

/// `read(image, order)`: a picture of the scoreboard (grey) -> parse()'s
/// result.
pub fn read(image: &image::GrayImage, order: &[String]) -> Result<Value, String> {
    ocrtable::debug_take();
    let words = ocrtable::ocr_words(image)?;
    let mut rows = ocrtable::image_rows(image, &words)?;
    let named: Vec<Row> = rows.iter().filter(|r| !r.name.is_empty()).cloned().collect();
    for i in 0..rows.len() {
        if rows[i].name.is_empty() && !rows[i].nums.is_empty() {
            let name = read_name(image, &rows[i], &named)?;
            rows[i].name = name;
        }
    }
    Ok(parse(&rows, image.width() as f64, order))
}

/// `f"{x:.0f}"`.
fn f0(x: f64) -> String {
    format!("{:.0}", x)
}

/// `read_name(image, row, named)`: a name the first reading missed: the
/// row's part between the table's names and its first number, enlarged,
/// light text made dark on white.
pub fn read_name(image: &image::GrayImage, row: &Row, named: &[Row]) -> Result<String, String> {
    let xs: Vec<f64> = if named.is_empty() { vec![row.x] } else { named.iter().map(|r| r.x).collect() };
    let x0 = (median(xs) as i64 - 30).max(0);
    let x1 = row.nums.iter().map(|n| n.1).fold(f64::INFINITY, f64::min) as i64 - 40;
    let hs: Vec<f64> = named.windows(2).map(|w| (w[1].y - w[0].y).abs()).filter(|d| *d > 5.0).collect();
    let h = (if hs.is_empty() { 40.0 } else { hs.iter().copied().fold(f64::INFINITY, f64::min) }) * 0.45;
    if x1 - x0 < 20 {
        return Ok(String::new());
    }
    let crop = ocrtable::crop(image, x0, ((row.y - h) as i64).max(0), x1, (image.height() as i64).min((row.y + h) as i64));
    for variant in [crop.clone(), ocrtable::invert(&ocrtable::autocontrast(&crop))] {
        let big = ocrtable::resize(&variant, variant.width() * 3, variant.height() * 3);
        let mut words: Vec<W> = ocrtable::ocr(&big)?.into_iter().filter(|w| !ocrtable::junk(w)).collect();
        if !words.is_empty() {
            words.sort_by(|a, b| cmp_f(a.1, b.1));
            let name = words.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(" ");
            ocrtable::debug(format!("name at {} read again: {}", f0(row.y), crate::py::repr_str(&name)));
            return Ok(name);
        }
    }
    ocrtable::debug(format!("name at {}: not read", f0(row.y)));
    Ok(String::new())
}

/// `read_screen(image, order)`: the game's picture -> parse()'s result, or
/// no teams when there's no scoreboard on it (a quick look first).
pub fn read_screen(image: &image::GrayImage, order: &[String]) -> Result<Value, String> {
    if ocrtable::board_rows(&ocrtable::quick_words(image, 1920.0)?, 2) < 6 {
        return Ok(json!({"teams": [[], []]}));
    }
    read(image, order)
}

/// `read_bytes(data, order)`: a saved picture (PNG, JPG...).
pub fn read_bytes(data: &[u8], order: &[String]) -> Result<Value, String> {
    let img = image::load_from_memory(data).map_err(|e| e.to_string())?.to_rgb8();
    let (w, h) = img.dimensions();
    read(&ocrtable::to_gray(img.as_raw(), w, h), order)
}

/// `assign(teams, rosters, current)`: which table is which side: {"left":
/// [...], "right": [...]} and whether the top table went right. By the
/// players' names (the rosters' in-game names, else the names already in
/// the stats), else top = left.
pub fn assign(teams: &Value, rosters: &Value, current: &Value) -> (Value, bool) {
    let list: Vec<Value> = teams.as_array().cloned().unwrap_or_default();
    let a = list.first().cloned().unwrap_or(json!([]));
    let b = list.get(1).cloned().unwrap_or(json!([]));
    let s = |v: &Value| if truthy(v) { py_str(v) } else { String::new() };
    let names = |side: &str| -> Vec<String> {
        let mut out: Vec<String> = crate::py_iter(get(rosters, side)).iter().map(s).collect();
        for p in get(current, side).as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            out.push(s(get(p, "name")));
        }
        out
    };
    let hits = |team: &Value, names: &[String]| -> usize {
        team.as_array()
            .map(|t| t.iter().filter(|p| names.iter().any(|n| !n.is_empty() && same_player(&s(get(p, "name")), n))).count())
            .unwrap_or(0)
    };
    let (ln, rn) = (names("left"), names("right"));
    let straight = hits(&a, &ln) + hits(&b, &rn);
    let crossed = hits(&a, &rn) + hits(&b, &ln);
    let swap = crossed > straight;
    let (l, r) = if swap { (b, a) } else { (a, b) };
    (json!({"left": l, "right": r}), swap)
}

/// `SAMPLE`: a made-up scoreboard (name, points, K, A, D, ping).
pub const SAMPLE: [[(&str, i64, i64, i64, i64, i64); 5]; 2] = [
    [("Rexen", 3120, 14, 3, 6, 21), ("Spoit", 2450, 9, 5, 8, 18), ("Canadian", 1980, 7, 2, 7, 30), ("Ambi", 1500, 5, 6, 9, 25), ("Surf", 980, 3, 1, 10, 9)],
    [("Guardz", 2890, 12, 4, 7, 40), ("hashom-7", 2210, 10, 2, 8, 33), ("jlaD", 1750, 8, 3, 9, 22), ("Tr1ixd", 1210, 6, 1, 10, 28), ("P9", 860, 4, 0, 11, 51)],
];

/// The SAMPLE's rows as the reader gives them (the tests' `rows()`).
pub fn sample_rows(teams: &[Vec<(String, Vec<i64>)>], top: f64, gap: f64, x0: f64, cols: &[f64]) -> Vec<Row> {
    let mut out = Vec::new();
    for (t, team) in teams.iter().enumerate() {
        for (i, (name, nums)) in team.iter().enumerate() {
            out.push(Row {
                name: name.clone(),
                y: top + t as f64 * gap + i as f64 * 54.0,
                x: x0,
                nums: nums.iter().zip(cols).map(|(v, x)| (Some(*v), *x)).collect(),
            });
        }
    }
    out
}

/// SAMPLE as (name, [points, K, A, D, ping]) per team.
pub fn sample_teams() -> Vec<Vec<(String, Vec<i64>)>> {
    SAMPLE.iter().map(|t| t.iter().map(|p| (p.0.to_string(), vec![p.1, p.2, p.3, p.4, p.5])).collect()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders() {
        assert_eq!(order_of(&json!("kills, assists, deaths, score")), vec!["kills", "assists", "deaths", "score"]);
        assert_eq!(order_of(&json!("nonsense")), ORDER.to_vec());
    }
}
