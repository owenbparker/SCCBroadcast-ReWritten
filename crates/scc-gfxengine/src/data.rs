//! Port of apps/gfxengine/gfxengine/data.py: data sources, the tables
//! graphics read from.
//!
//! A source is a Google Sheet, a CSV / TSV / Excel / text / JSON file (added
//! to the engine, or a file elsewhere on this PC that is watched for changes),
//! or a web address giving CSV or JSON. Each is read into a table (rows of
//! text) and read again every few seconds.
//!
//! In text, {{Name!B2}} is the cell B2 of the source called Name,
//! {{Name!Team#3}} the "Team" column of the 3rd row under the headers, and
//! {{Name!Score}} the cell next to the one saying "Score" in column A.

use crate::error::{val, R};
use crate::project::Workspace;
use crate::py::{self, g, list};
use parking_lot::Mutex;
use scc_core::pyjson;
use scc_shared::enginelink::Event;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub const TEXT_EXTS: [&str; 6] = [".csv", ".tsv", ".txt", ".json", ".xlsx", ".xlsm"];
pub const MAX_ROWS: usize = 2000;
pub const MAX_COLS: usize = 100;

pub type Rows = Vec<Vec<String>>;

/// A Google Sheets link (edit, view, or published) -> its CSV export link.
pub fn gsheet_csv_url(url: &str, sheet: &str) -> R<String> {
    if url.contains("output=csv") || url.contains("format=csv") || url.contains("tqx=out:csv") {
        return Ok(url.to_string());
    }
    let re = regex::Regex::new(r"/spreadsheets/d/(e/)?([\w-]+)").unwrap();
    let Some(m) = re.captures(url) else { return Err(val("That isn't a Google Sheets link")) };
    let gid_re = regex::Regex::new(r"[#&?]gid=(\d+)").unwrap();
    let gid = gid_re.captures(url).map(|c| c[1].to_string());
    let id = &m[2];
    if m.get(1).is_some() {
        return Ok(format!(
            "https://docs.google.com/spreadsheets/d/e/{}/pub?output=csv{}",
            id,
            gid.map(|g| format!("&gid={}", g)).unwrap_or_default()
        ));
    }
    if !sheet.is_empty() {
        return Ok(format!(
            "https://docs.google.com/spreadsheets/d/{}/gviz/tq?tqx=out:csv&sheet={}",
            id,
            scc_core::util::quote(sheet)
        ));
    }
    Ok(format!(
        "https://docs.google.com/spreadsheets/d/{}/export?format=csv{}",
        id,
        gid.map(|g| format!("&gid={}", g)).unwrap_or_default()
    ))
}

fn clip(rows: Vec<Vec<String>>) -> Rows {
    let mut rows: Rows = rows.into_iter().take(MAX_ROWS).map(|r| r.into_iter().take(MAX_COLS).collect()).collect();
    while rows.last().is_some_and(|r| r.iter().all(|c| c.is_empty())) {
        rows.pop();
    }
    rows
}

/// `_clip` of JSON values: None is "", the rest `str(c)`.
fn clip_values(rows: Vec<Vec<Value>>) -> Rows {
    clip(rows
        .into_iter()
        .map(|r| r.iter().map(|c| if c.is_null() { String::new() } else { py::str_any(c) }).collect())
        .collect())
}

pub fn parse_csv(text: &str, delimiter: Option<char>) -> Rows {
    let d = delimiter.unwrap_or_else(|| {
        let sample: String = text.chars().take(4096).collect();
        if sample.matches('\t').count() > sample.matches(',').count() {
            '\t'
        } else {
            ','
        }
    });
    clip(crate::csvpy::read(text, d))
}

fn dumps_or_str(v: &Value) -> Value {
    match v {
        Value::String(_) => v.clone(),
        other => Value::String(pyjson::dumps(other)),
    }
}

pub fn parse_json(text: &str) -> R<Rows> {
    let mut data = pyjson::loads(text).map_err(|e| val(pyjson::loads_error(text).unwrap_or_else(|| e.to_string())))?;
    if let Value::Object(o) = &data {
        let lists: Vec<&Value> = o.values().filter(|v| v.is_array()).collect();
        if o.len() == 1 && !lists.is_empty() {
            data = lists[0].clone();
        } else {
            return Ok(clip_values(o.iter().map(|(k, v)| vec![json!(k), dumps_or_str(v)]).collect()));
        }
    }
    if let Value::Array(items) = &data {
        if items.first().is_some_and(Value::is_object) {
            let mut headers: Vec<String> = vec![];
            for item in items {
                // (an item that isn't a dict: Python fails on `for k in item` of a str... as its chars)
                if let Some(o) = item.as_object() {
                    for k in o.keys() {
                        if !headers.contains(k) {
                            headers.push(k.clone());
                        }
                    }
                }
            }
            let mut rows: Vec<Vec<Value>> = vec![headers.iter().map(|h| json!(h)).collect()];
            for item in items {
                rows.push(
                    headers
                        .iter()
                        .map(|h| match item.get(h) {
                            None => json!(""),
                            Some(v) => dumps_or_str(v),
                        })
                        .collect(),
                );
            }
            return Ok(clip_values(rows));
        }
        return Ok(clip_values(
            items.iter().map(|r| if let Value::Array(a) = r { a.clone() } else { vec![r.clone()] }).collect(),
        ));
    }
    Ok(vec![vec![py::str_any(&data)]])
}

pub fn parse_text(text: &str) -> Rows {
    clip(splitlines(text).into_iter().map(|l| vec![l]).collect())
}

/// `str.splitlines()`.
pub fn splitlines(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' => {
                if it.peek() == Some(&'\n') {
                    it.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            '\n' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                out.push(std::mem::take(&mut cur))
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// An Excel serial date as openpyxl gives it (`str(datetime)`).
fn excel_date_text(serial: f64, is_1904: bool) -> String {
    let base = if is_1904 {
        chrono::NaiveDate::from_ymd_opt(1904, 1, 1).unwrap()
    } else {
        chrono::NaiveDate::from_ymd_opt(1899, 12, 30).unwrap()
    };
    let days = serial.floor();
    let secs = ((serial - days) * 86400.0).round() as i64;
    if !is_1904 && serial < 1.0 {
        // (a time on its own: datetime.time)
        let t = chrono::NaiveTime::from_num_seconds_from_midnight_opt(secs.clamp(0, 86399) as u32, 0).unwrap();
        return t.format("%H:%M:%S").to_string();
    }
    let dt = base.and_hms_opt(0, 0, 0).unwrap() + chrono::Duration::days(days as i64) + chrono::Duration::seconds(secs);
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

fn cell_text(c: &calamine::Data, is_1904: bool) -> String {
    use calamine::Data;
    match c {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) => {
            if f.fract() == 0.0 && f.is_finite() {
                format!("{}", *f as i64)
            } else {
                pyjson::py_float(*f)
            }
        }
        Data::Bool(b) => if *b { "True" } else { "False" }.into(),
        Data::DateTime(d) => excel_date_text(d.as_f64(), is_1904),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.replace('T', " "),
        Data::Error(e) => e.to_string(),
    }
}

/// (rows, sheet names) of an Excel workbook.
pub fn parse_xlsx(blob: &[u8], sheet: &str) -> R<(Rows, Vec<String>)> {
    use calamine::Reader;
    let mut wb = calamine::Xlsx::new(std::io::Cursor::new(blob.to_vec()))
        .map_err(|e| val(format!("File is not a zip file ({})", e)))?;
    let sheets = wb.sheet_names().to_vec();
    if sheets.is_empty() {
        return Err(val("list index out of range"));
    }
    let name = if !sheet.is_empty() && sheets.iter().any(|s| s == sheet) { sheet.to_string() } else { sheets[0].clone() };
    let is_1904 = false;
    let range = wb.worksheet_range(&name).map_err(|e| val(e.to_string()))?;
    let mut rows: Rows = vec![];
    if let (Some((r0, c0)), Some((r1, c1))) = (range.start(), range.end()) {
        // (openpyxl starts at A1: the empty rows and columns before the data are there too)
        for r in 0..=r1 {
            let mut row = Vec::with_capacity(c1 as usize + 1);
            for c in 0..=c1 {
                if r < r0 || c < c0 {
                    row.push(String::new());
                } else {
                    row.push(range.get_value((r, c)).map(|d| cell_text(d, is_1904)).unwrap_or_default());
                }
            }
            rows.push(row);
            if rows.len() >= MAX_ROWS {
                break;
            }
        }
    }
    Ok((clip(rows), sheets))
}

/// `blob.decode("utf-8-sig", "replace")`.
pub fn decode_utf8_sig(blob: &[u8]) -> String {
    let b = blob.strip_prefix(b"\xef\xbb\xbf").unwrap_or(blob);
    String::from_utf8_lossy(b).into_owned()
}

/// (rows, sheet names) for a file's contents, by its extension.
pub fn parse(name: &str, blob: &[u8], sheet: &str) -> R<(Rows, Vec<String>)> {
    let ext = py::ext_lower(&name.to_lowercase());
    if ext == ".xlsx" || ext == ".xlsm" {
        return parse_xlsx(blob, sheet);
    }
    let text = decode_utf8_sig(blob);
    Ok(match ext.as_str() {
        ".json" => (parse_json(&text)?, vec![]),
        ".txt" => (parse_text(&text), vec![]),
        ".tsv" => (parse_csv(&text, Some('\t')), vec![]),
        ".csv" => (parse_csv(&text, None), vec![]),
        _ => {
            let stripped = text.trim_start();
            if stripped.starts_with('{') || stripped.starts_with('[') {
                (parse_json(&text)?, vec![])
            } else {
                (parse_csv(&text, None), vec![])
            }
        }
    })
}

/// Rows as JSON.
pub fn rows_json(rows: &Rows) -> Value {
    py::rows(rows.clone())
}

fn fetch(url: &str) -> Result<(Vec<u8>, String), String> {
    crate::net::get(crate::net::agent(), url, &[("User-Agent", "SCC-GFX-Engine")], 15.0).map_err(|e| e.reason())
}

type Listener = Arc<dyn Fn() + Send + Sync>;

/// `Sources`: reads every data source, now and every few seconds after.
pub struct Sources {
    ws: Arc<Workspace>,
    /// id -> {"rows", "sheets", "updated", "error"} (in that order, as the Python's dicts).
    tables: Mutex<HashMap<String, Value>>,
    pub rev: AtomicU64,
    listeners: Mutex<Vec<Listener>>,
    next: Mutex<HashMap<String, f64>>,
    stop: Event,
}

impl Sources {
    pub fn new(ws: Arc<Workspace>) -> Arc<Sources> {
        let s = Arc::new(Sources {
            ws,
            tables: Mutex::new(HashMap::new()),
            rev: AtomicU64::new(0),
            listeners: Mutex::new(vec![]),
            next: Mutex::new(HashMap::new()),
            stop: Event::default(),
        });
        let w = Arc::downgrade(&s);
        std::thread::Builder::new().name("gfx-sources".into()).spawn(move || Sources::run(w)).ok();
        s
    }

    pub fn on_change(&self, f: impl Fn() + Send + Sync + 'static) {
        self.listeners.lock().push(Arc::new(f));
    }

    pub fn stop(&self) {
        self.stop.set();
    }

    pub fn rev(&self) -> u64 {
        self.rev.load(Ordering::SeqCst)
    }

    /// {source name: rows} for the outputs, plus each table's status.
    pub fn snapshot(&self) -> Value {
        let project = self.ws.snapshot();
        let sources = list(g(&project, "sources"));
        let t = self.tables.lock();
        let mut tables = Map::new();
        let mut status = Map::new();
        for s in sources {
            let id = py::pystr(g(s, "id"));
            let entry = t.get(&id);
            tables.insert(
                py::pystr(g(s, "name")),
                entry.and_then(|e| e.get("rows")).cloned().unwrap_or_else(|| json!([])),
            );
            let mut st = Map::new();
            if let Some(Value::Object(e)) = entry {
                for (k, v) in e {
                    if k != "rows" {
                        st.insert(k.clone(), v.clone());
                    }
                }
            }
            status.insert(id, Value::Object(st));
        }
        json!({"rev": self.rev(), "tables": tables, "status": status})
    }

    pub fn table(&self, sid: &str) -> Value {
        self.tables.lock().get(sid).cloned().unwrap_or_else(|| json!({}))
    }

    pub fn refresh(&self, sid: Option<&str>) {
        let project = self.ws.snapshot();
        for s in list(g(&project, "sources")) {
            if sid.is_none() || g(s, "id").as_str() == sid {
                self.read(s);
            }
        }
    }

    fn read_source(&self, source: &Value) -> Result<(Rows, Vec<String>), String> {
        let kind = g(source, "type").as_str().unwrap_or("");
        let sheet = py::str_or_blank(g(source, "sheet"));
        if kind == "gsheet" {
            let url = py::str_or_blank(g(source, "url"));
            let (blob, _) = fetch(&gsheet_csv_url(&url, &sheet).map_err(|e| e.message())?)?;
            let head: Vec<u8> = blob.iter().skip_while(|b| b.is_ascii_whitespace()).take(15).map(|b| b.to_ascii_lowercase()).collect();
            if head.starts_with(b"<!doctype") || head.starts_with(b"<html") {
                return Err("Google wants a sign-in: share the sheet as \"Anyone with the link can view\"".into());
            }
            Ok((parse_csv(&decode_utf8_sig(&blob), None), vec![]))
        } else if kind == "url" {
            let url = py::str_or_blank(g(source, "url"));
            let (blob, ctype) = fetch(&url)?;
            let mut name = url.split('?').next().unwrap_or("").to_string();
            if ctype.contains("json") && !name.ends_with(".json") {
                name.push_str(".json");
            }
            parse(&name, &blob, &sheet).map_err(|e| e.message())
        } else {
            let mut path = py::str_or_blank(g(source, "path"));
            if path.starts_with("assets/") {
                path = self.ws.asset_path(&path).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            }
            let blob = std::fs::read(&path).map_err(|e| format!("{}: {}", crate::error::io_message(&e), crate::error::py_repr(&path)))?;
            parse(&path, &blob, &sheet).map_err(|e| e.message())
        }
    }

    fn read(&self, source: &Value) {
        let id = py::pystr(g(source, "id"));
        let entry = match self.read_source(source) {
            Ok((rows, sheets)) => json!({"rows": rows, "sheets": sheets, "updated": scc_core::util::now(), "error": null}),
            Err(e) => {
                let mut entry = self.table(&id);
                entry["error"] = json!(e);
                if entry.get("rows").is_none() {
                    entry["rows"] = json!([]);
                }
                entry
            }
        };
        let changed = {
            let mut t = self.tables.lock();
            let old = t.get(&id);
            let changed = old.and_then(|o| o.get("rows")) != entry.get("rows")
                || old.map(|o| g(o, "error")).unwrap_or(&Value::Null) != g(&entry, "error");
            let err = g(&entry, "error").clone();
            t.insert(id, entry);
            if changed {
                self.rev.fetch_add(1, Ordering::SeqCst);
            }
            if changed && py::truthy(&err) {
                crate::log().warn(format!("Data source {}: {}", py::pystr(g(source, "name")), py::pystr(&err)));
            }
            changed
        };
        if changed {
            let ls: Vec<Listener> = self.listeners.lock().clone();
            for f in ls {
                f();
            }
        }
    }

    fn run(w: std::sync::Weak<Sources>) {
        loop {
            let Some(me) = w.upgrade() else { return };
            if me.stop.wait(0.5) {
                return;
            }
            let now = scc_core::util::now();
            let project = me.ws.snapshot();
            for s in list(g(&project, "sources")) {
                let every = py::pyfloat(g(s, "refresh")).filter(|f| *f != 0.0).unwrap_or(5.0).max(1.0);
                let id = py::pystr(g(s, "id"));
                let due = {
                    let mut n = me.next.lock();
                    if now >= *n.get(&id).unwrap_or(&0.0) {
                        n.insert(id, now + every);
                        true
                    } else {
                        false
                    }
                };
                if due {
                    let me2 = me.clone();
                    let s = s.clone();
                    std::thread::Builder::new().name("gfx-source-read".into()).spawn(move || me2.read(&s)).ok();
                }
            }
        }
    }

    pub fn forget(&self, sid: &str) {
        self.tables.lock().remove(sid);
        self.rev.fetch_add(1, Ordering::SeqCst);
        self.next.lock().remove(sid);
    }
}

// --- references -------------------------------------------------------

pub fn col_index(letters: &str) -> i64 {
    let mut n: i64 = 0;
    for ch in letters.to_uppercase().chars() {
        n = n * 26 + (ch as i64 - 64);
    }
    n - 1
}

pub fn col_letters(index: i64) -> String {
    let mut out = String::new();
    let mut index = index + 1;
    while index > 0 {
        let rem = (index - 1) % 26;
        index = (index - 1) / 26;
        out.insert(0, (65 + rem as u8) as char);
    }
    out
}

/// A cell's text by reference: "B2", "Team#3" or "Score".
pub fn lookup(rows: &Rows, reference: &str) -> String {
    let r = reference.trim();
    let cell = regex::Regex::new(r"^([A-Za-z]{1,3})(\d{1,5})$").unwrap();
    if let Some(m) = cell.captures(r) {
        let row: i64 = m[2].parse::<i64>().unwrap() - 1;
        let c = col_index(&m[1]);
        if row >= 0 && (row as usize) < rows.len() && c >= 0 && (c as usize) < rows[row as usize].len() {
            return rows[row as usize][c as usize].clone();
        }
        return String::new();
    }
    if r.contains('#') && !rows.is_empty() {
        let (header, n) = r.rsplit_once('#').unwrap();
        let headers: Vec<String> = rows[0].iter().map(|h| h.trim().to_lowercase()).collect();
        let hl = header.trim().to_lowercase();
        let nt = n.trim();
        if headers.contains(&hl) && !nt.is_empty() && nt.chars().all(|c| c.is_ascii_digit()) {
            let c = headers.iter().position(|h| *h == hl).unwrap();
            let rr: usize = nt.parse().unwrap_or(usize::MAX);
            return rows.get(rr).and_then(|row| row.get(c)).cloned().unwrap_or_default();
        }
    }
    for row in rows {
        if !row.is_empty() && row[0].trim().to_lowercase() == r.to_lowercase() {
            return row.get(1).cloned().unwrap_or_default();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parsing_and_lookup() {
        assert_eq!(
            gsheet_csv_url("https://docs.google.com/spreadsheets/d/abc_1/edit#gid=42", "").unwrap(),
            "https://docs.google.com/spreadsheets/d/abc_1/export?format=csv&gid=42"
        );
        assert_eq!(
            gsheet_csv_url("https://docs.google.com/spreadsheets/d/abc/edit", "Tab 1").unwrap(),
            "https://docs.google.com/spreadsheets/d/abc/gviz/tq?tqx=out:csv&sheet=Tab%201"
        );
        assert!(gsheet_csv_url("https://x.com", "").is_err());
        let rows = parse_csv("Team,Score\nA,1\nB,2\n,\n", None);
        assert_eq!(rows.len(), 3);
        assert_eq!(lookup(&rows, "B2"), "1");
        assert_eq!(lookup(&rows, "Score#2"), "2");
        assert_eq!(lookup(&rows, "a"), "1");
        assert_eq!(col_letters(27), "AB");
        assert_eq!(col_index("AB"), 27);
        let j = parse_json(r#"{"a": 1, "b": "x", "c": [1, 2]}"#).unwrap();
        assert_eq!(j, vec![vec!["a", "1"], vec!["b", "x"], vec!["c", "[1, 2]"]]);
        let j = parse_json(r#"[{"a": 1}, {"b": true}]"#).unwrap();
        assert_eq!(j, vec![vec!["a", "b"], vec!["1", ""], vec!["", "true"]]);
        let j = parse_json(r#"[[1, null, {"x": true}], 2]"#).unwrap();
        assert_eq!(j, vec![vec!["1", "", "{'x': True}"], vec!["2"]]);
        assert_eq!(parse_text("a\r\nb\n"), vec![vec!["a"], vec!["b"]]);
    }
}
