//! Port of apps/owhud/owhud/scoreboard.py: reads the post-game stats off a
//! screenshot (or the game's picture) of Overwatch's scoreboard.
//!
//! The text is read with Windows' built-in text recognition
//! (Windows.Media.Ocr). That finds the players' rows by their names, but it
//! skips short numbers standing on their own, so each row's numbers are cut
//! out of the picture one by one and read again (`scc_shared::ocrtable`,
//! shared with the R6 HUD). Two tables (or a table either side of the
//! screen) are the two teams. Windows only; elsewhere the stats are typed in.
//!
//! `sample()` (the build's self-test picture, drawn with Pillow) isn't
//! ported: the app's build checks text recognition its own way.

use scc_shared::ocrtable::{self, lines, median, number, split_rows, tokens, Row, W};
use serde_json::{json, Map, Value};

pub const COLS: [&str; 5] = ["kills", "assists", "deaths", "damage", "healing"];

fn header_col(t: &str) -> Option<&'static str> {
    match t.to_uppercase().as_str() {
        "E" => Some("kills"),
        "A" => Some("assists"),
        "D" => Some("deaths"),
        "DMG" => Some("damage"),
        "H" => Some("healing"),
        _ => None,
    }
}

/// A column -> x map, in insertion order (a Python dict).
pub type Cols = Vec<(&'static str, f64)>;

fn cols_set(c: &mut Cols, k: &'static str, v: f64) {
    match c.iter_mut().find(|(x, _)| *x == k) {
        Some(e) => e.1 = v,
        None => c.push((k, v)),
    }
}

fn cols_get(c: &Cols, k: &str) -> Option<f64> {
    c.iter().find(|(x, _)| *x == k).map(|x| x.1)
}

/// What `rows_of` finds: a player's row, or a header line.
#[derive(Clone, Debug)]
pub enum Found {
    Header { header: Cols, y: f64, x: f64 },
    Row(Row),
}

/// `rows_of(words)`: each line that looks like a player's (a name and at
/// least 4 numbers), and the header lines ("E A D DMG H MIT").
pub fn rows_of(words: &[W]) -> Vec<Found> {
    if words.is_empty() {
        return vec![];
    }
    let tall = {
        let m = median(words.iter().map(|w| w.4));
        if m == 0.0 {
            1.0
        } else {
            m
        }
    };
    let mut out = Vec::new();
    for line in lines(words) {
        for part in split_rows(&line, tall) {
            let toks = tokens(&part);
            let mut labels: Cols = Vec::new();
            for t in &toks {
                if let Some(c) = header_col(&t.0) {
                    cols_set(&mut labels, c, t.1 + t.3 / 2.0);
                }
            }
            if labels.len() >= 4 {
                out.push(Found::Header { header: labels, y: line.y, x: toks[0].1 });
                continue;
            }
            // (a number before the name: the ultimate charge)
            let start = toks.iter().position(|t| number(&t.0).is_none()).unwrap_or(toks.len());
            let toks = &toks[start..];
            let nums: Vec<(Option<i64>, f64)> = toks.iter().filter_map(|t| number(&t.0).map(|n| (Some(n), t.1 + t.3 / 2.0))).collect();
            let first = toks.iter().position(|t| number(&t.0).is_some()).unwrap_or(toks.len());
            let name: Vec<&str> = toks[..first].iter().filter(|t| !t.0.ends_with('%')).map(|t| t.0.as_str()).collect();
            let name = crate::workshop::py_strip(&name.join(" ")).to_string();
            if nums.len() >= 4 && !name.is_empty() {
                out.push(Found::Row(Row { name, y: line.y, x: toks[0].1, nums }));
            }
        }
    }
    out
}

fn cmp(a: f64, b: f64) -> std::cmp::Ordering {
    a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
}

/// `_columns(rows, header)`: each stat's x: from the header if there is one,
/// else from the rows with the most numbers.
pub fn columns(rows: &[&Row], header: Option<&Cols>) -> Cols {
    if let Some(h) = header {
        if h.len() == COLS.len() {
            return h.clone();
        }
    }
    // The columns the rows' numbers line up in; DMG is the one with the
    // biggest numbers that has three columns to its left and one to its right.
    let mut pts: Vec<(f64, i64)> = rows.iter().flat_map(|r| r.nums.iter().filter_map(|(v, x)| v.map(|v| (*x, v)))).collect();
    pts.sort_by(|a, b| cmp(a.0, b.0).then(a.1.cmp(&b.1)));
    let mut clusters: Vec<Vec<(f64, i64)>> = Vec::new();
    for (x, v) in pts {
        match clusters.last_mut() {
            Some(c) if x - c.last().unwrap().0 < 20.0 => c.push((x, v)),
            _ => clusters.push(vec![(x, v)]),
        }
    }
    let need = 2.max(rows.len() / 2);
    let keep: Vec<&Vec<(f64, i64)>> = clusters.iter().filter(|c| c.len() >= need).collect();
    let xs: Vec<f64> = keep.iter().map(|c| median(c.iter().map(|p| p.0))).collect();
    if keep.len() >= COLS.len() {
        let options = 3..keep.len() - 1;
        let d = match header.and_then(|h| cols_get(h, "damage")) {
            Some(hd) => {
                let mut best = options.start;
                for i in options.clone() {
                    if (xs[i] - hd).abs() < (xs[best] - hd).abs() {
                        best = i;
                    }
                }
                best
            }
            None => {
                let med = |i: usize| median(keep[i].iter().map(|p| p.1 as f64));
                let mut best = options.start;
                for i in options.clone() {
                    if med(i) > med(best) {
                        best = i;
                    }
                }
                best
            }
        };
        return COLS.iter().copied().zip(xs[d - 3..d + 2].iter().copied()).collect();
    }
    let counts: Vec<usize> = rows.iter().map(|r| r.nums.len()).collect();
    let mut uniq: Vec<usize> = counts.clone();
    uniq.sort();
    uniq.dedup();
    let most = uniq.iter().copied().max_by_key(|c| (counts.iter().filter(|x| *x == c).count(), *c)).unwrap_or(0);
    let full: Vec<&&Row> = rows.iter().filter(|r| r.nums.len() == most).collect();
    let xs: Vec<f64> = (0..most).map(|i| median(full.iter().map(|r| r.nums[i].1))).collect();
    let mut cols: Cols = COLS.iter().copied().zip(xs).collect();
    if let Some(h) = header {
        for (k, v) in h {
            cols_set(&mut cols, k, *v);
        }
    }
    cols
}

/// `_values(row, cols)`: the row's numbers by stat, each to the nearest
/// column (None: not read).
pub fn values(row: &Row, cols: &Cols) -> Vec<(&'static str, Option<i64>)> {
    let mut xs: Vec<f64> = cols.iter().map(|c| c.1).collect();
    xs.sort_by(|a, b| cmp(*a, *b));
    let gap = xs.windows(2).map(|w| w[1] - w[0]).fold(None, |m: Option<f64>, g| Some(m.map_or(g, |m| m.min(g)))).unwrap_or(200.0);
    let mut out: Vec<(&'static str, Option<i64>)> = COLS.iter().map(|c| (*c, None)).collect();
    for (value, x) in &row.nums {
        let Some(value) = value else { continue };
        let mut best = &cols[0];
        for c in &cols[1..] {
            if (c.1 - x).abs() < (best.1 - x).abs() {
                best = c;
            }
        }
        if (best.1 - x).abs() < gap * 0.6 {
            if let Some(e) = out.iter_mut().find(|(k, _)| *k == best.0) {
                if e.1.is_none() {
                    e.1 = Some(*value);
                }
            }
        }
    }
    out
}

/// A player read off a scoreboard: `{"name", "kills"... (None: not read)}`.
fn player(name: &str, vals: &[(&'static str, Option<i64>)]) -> Value {
    let mut m = Map::new();
    m.insert("name".into(), json!(name));
    for (k, v) in vals {
        m.insert((*k).into(), json!(v));
    }
    Value::Object(m)
}

/// `parse(words, width, rows)`: the players on a scoreboard: `{"teams":
/// [[player, ...], [player, ...]]}`. The first team is the table at the top
/// (or on the left). `rows`: the rows read from the picture (else they're
/// the lines of words with numbers).
pub fn parse(words: &[W], width: f64, rows: Option<Vec<Row>>) -> Value {
    let mut found = rows_of(words);
    if let Some(rows) = rows {
        found.retain(|f| matches!(f, Found::Header { .. }));
        found.extend(rows.into_iter().map(Found::Row));
    }
    let mut rows: Vec<&Row> = found.iter().filter_map(|f| if let Found::Row(r) = f { Some(r) } else { None }).collect();
    if rows.is_empty() {
        return json!({"teams": [[], []]});
    }
    let heads: Vec<(&Cols, f64, f64)> =
        found.iter().filter_map(|f| if let Found::Header { header, y, x } = f { Some((header, *y, *x)) } else { None }).collect();
    // Two tables: side by side (the rows start far apart), or one under the other.
    let mut xs: Vec<f64> = rows.iter().map(|r| r.x).collect();
    xs.sort_by(|a, b| cmp(*a, *b));
    let split_x = xs.windows(2).find(|w| w[1] - w[0] > width * 0.25).map(|w| w[1]);
    let (groups, heads_of): (Vec<Vec<&Row>>, Vec<Vec<&(&Cols, f64, f64)>>) = match split_x {
        Some(sx) => (
            vec![rows.iter().copied().filter(|r| r.x < sx).collect(), rows.iter().copied().filter(|r| r.x >= sx).collect()],
            vec![heads.iter().filter(|h| h.2 < sx).collect(), heads.iter().filter(|h| h.2 >= sx).collect()],
        ),
        None => {
            rows.sort_by(|a, b| cmp(a.y, b.y));
            let mut hy: Vec<f64> = heads.iter().map(|h| h.1).collect();
            hy.sort_by(|a, b| cmp(*a, *b));
            let groups = match hy.get(1) {
                Some(&s) if rows.iter().any(|r| r.y < s) && rows.iter().any(|r| r.y > s) => {
                    vec![rows.iter().copied().filter(|r| r.y < s).collect(), rows.iter().copied().filter(|r| r.y > s).collect()]
                }
                _ => {
                    let cut = rows.len().min(5);
                    vec![rows[..cut].to_vec(), rows[cut..].to_vec()]
                }
            };
            (groups, vec![heads.iter().collect(), heads.iter().collect()])
        }
    };
    let mut teams = Vec::new();
    for (mut group, hs) in groups.into_iter().zip(heads_of) {
        group.sort_by(|a, b| cmp(a.y, b.y));
        group.truncate(5);
        if group.is_empty() {
            teams.push(json!([]));
            continue;
        }
        let cols = columns(&group, hs.first().map(|h| h.0));
        teams.push(Value::Array(group.iter().map(|r| player(&r.name, &values(r, &cols))).collect()));
    }
    json!({"teams": teams})
}

/// The error a reading without Windows' text recognition gives (Python's
/// ImportError of the winrt packages, or WindowsOcr's RuntimeError).
#[derive(Debug, Clone, PartialEq)]
pub enum ReadError {
    NoOcr,
    Runtime(String),
}

fn ocr_err(e: String) -> ReadError {
    if cfg!(windows) {
        ReadError::Runtime(e)
    } else {
        ReadError::NoOcr
    }
}

/// `read(image)`: a screenshot -> `parse()`'s result.
pub fn read(image: &image::GrayImage) -> Result<Value, ReadError> {
    let _ = ocrtable::debug_take();
    let words = ocrtable::ocr_words(image).map_err(ocr_err)?;
    let rows = ocrtable::image_rows(image, &words).map_err(ocr_err)?;
    Ok(parse(&words, image.width() as f64, Some(rows)))
}

/// `read_screen(image)`: the game's picture -> `parse()`'s result, or no
/// teams when there's no scoreboard on it (a quick look first: the full
/// reading only when at least 6 lines look like players' rows).
pub fn read_screen(image: &image::GrayImage) -> Result<Value, ReadError> {
    read_screen_with(image, &|i| ocrtable::quick_words(i, 1920.0).map_err(ocr_err), &read)
}

/// `read_screen` with the quick look and the reading given (the tests' stand-ins).
pub fn read_screen_with(
    image: &image::GrayImage,
    quick: &dyn Fn(&image::GrayImage) -> Result<Vec<W>, ReadError>,
    full: &dyn Fn(&image::GrayImage) -> Result<Value, ReadError>,
) -> Result<Value, ReadError> {
    if ocrtable::board_rows(&quick(image)?, 2) < 6 {
        return Ok(json!({"teams": [[], []]}));
    }
    full(image)
}

/// `read_bytes(data)`: a PNG / JPG / WebP screenshot read. A picture that
/// can't be opened is Pillow's `UnidentifiedImageError` (an OSError).
pub fn read_bytes(data: &[u8]) -> Result<Value, ReadError> {
    let img = image::load_from_memory(data).map_err(|_| ReadError::Runtime("cannot identify image file".into()))?;
    let rgb = img.to_rgb8();
    let gray = ocrtable::to_gray(rgb.as_raw(), rgb.width(), rgb.height());
    read(&gray)
}

/// `_key(name)`: a name compared loosely ("0" as "o", "1" as "i", "5" as "s").
pub fn key(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| match c {
            '0' => 'o',
            '1' => 'i',
            '5' => 's',
            c => c,
        })
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect()
}

fn name_of(p: &Value) -> String {
    match p.get("name") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => scc_core::pyjson::py_str(v),
    }
}

/// `merge(current, teams)`: the HUD's stats with a screenshot's read in
/// (`{"left": [...], "right": [...]}`), and which team on the screenshot
/// went to which side (`{"swapped", "players", "missing"}`).
///
/// The screenshot's teams go to the sides whose players' names they match
/// (else top/left team -> left). A player goes to the row with their name,
/// or the first row without a match; a number that couldn't be read keeps
/// what was there.
pub fn merge(current: &Value, teams: &[Value]) -> (Value, Value) {
    let score = |team: &[Value], players: &[Value]| -> usize {
        let names: Vec<String> = players.iter().filter(|p| scc_core::pyjson::truthy(p.get("name").unwrap_or(&Value::Null))).map(|p| key(&name_of(p))).collect();
        team.iter().filter(|p| names.contains(&key(&name_of(p)))).count()
    };
    let arr = |v: Option<&Value>| v.and_then(Value::as_array).cloned().unwrap_or_default();
    let a = arr(teams.first());
    let b = arr(teams.get(1));
    let cl = arr(current.get("left"));
    let cr = arr(current.get("right"));
    let swap = score(&a, &cr) + score(&b, &cl) > score(&a, &cl) + score(&b, &cr);
    let by_side = [("left", if swap { &b } else { &a }), ("right", if swap { &a } else { &b })];
    let mut out = Map::new();
    let mut missing: Vec<String> = Vec::new();
    for (side, team) in by_side {
        let mut rows: Vec<Value> = arr(current.get(side));
        if team.is_empty() {
            out.insert(side.into(), Value::Array(rows));
            continue;
        }
        let mut free: Vec<usize> = (0..rows.len()).collect();
        let mut place: Vec<(usize, usize)> = Vec::new();
        for (i, p) in team.iter().enumerate() {
            let k = key(&name_of(p));
            if let Some(pos) = free.iter().position(|&j| !name_of(&rows[j]).is_empty() && key(&name_of(&rows[j])) == k) {
                place.push((i, free.remove(pos)));
            }
        }
        for (i, p) in team.iter().enumerate() {
            if !place.iter().any(|(x, _)| *x == i) && !free.is_empty() {
                // (a slot nobody's name matched: keep its typed name only if empty)
                let pos = free.iter().position(|&j| name_of(&rows[j]).is_empty()).unwrap_or(0);
                let j = free.remove(pos);
                place.push((i, j));
                rows[j]["name"] = p.get("name").cloned().unwrap_or(Value::Null);
                rows[j]["hero"] = json!("");
            }
        }
        for (i, j) in &place {
            let p = &team[*i];
            if p.get("hero").is_some_and(scc_core::pyjson::truthy) {
                rows[*j]["hero"] = p["hero"].clone();
            }
            for k in COLS {
                let v = p.get(k).cloned().unwrap_or(Value::Null);
                if v.is_null() {
                    missing.push(format!("{} {}", scc_core::pyjson::py_str(&rows[*j]["name"]), k));
                } else {
                    rows[*j][k] = v;
                }
            }
        }
        out.insert(side.into(), Value::Array(rows));
    }
    let players = a.len() + b.len();
    (Value::Object(out), json!({"swapped": swap, "players": players, "missing": missing}))
}
