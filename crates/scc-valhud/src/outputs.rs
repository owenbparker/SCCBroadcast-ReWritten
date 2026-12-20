//! Port of apps/valhud/valhud/outputs.py: writes the current HUD fields to
//! files that vMix / GT Title Designer can read.

use parking_lot::Mutex;
use scc_core::pyjson::py_str;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

fn cell(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        other => py_str(other),
    }
}

/// Python's `csv.writer` (QUOTE_MINIMAL) cell.
fn csv_cell(text: &str, only: bool) -> String {
    if text.is_empty() && only {
        return "\"\"".into();
    }
    if text.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

/// `to_csv(fields)`: a header row and a value row, "\r\n" line ends.
pub fn to_csv(fields: &Map<String, Value>) -> String {
    let only = fields.len() == 1;
    let head: Vec<String> = fields.keys().map(|k| csv_cell(k, only)).collect();
    let row: Vec<String> = fields.values().map(|v| csv_cell(&cell(v), only)).collect();
    format!("{}\r\n{}\r\n", head.join(","), row.join(","))
}

/// `xml_tag(name)`.
pub fn xml_tag(name: &str) -> String {
    let tag: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if tag.chars().next().map(|c| c.is_alphabetic()).unwrap_or(false) {
        tag
    } else {
        format!("F_{}", tag)
    }
}

/// `xml.sax.saxutils.escape`.
fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn to_xml(fields: &Map<String, Value>) -> String {
    let rows: String = fields
        .iter()
        .map(|(k, v)| {
            let t = xml_tag(k);
            format!("<{0}>{1}</{0}>", t, escape(&py_str(v)))
        })
        .collect();
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<hud><row>{}</row></hud>\n", rows)
}

/// `_write(path, text)`: through a temp file (one per thread), so vMix never
/// reads half a file; written in place if vMix has it locked.
fn write(path: &Path, text: &str) {
    let tid = format!("{:?}", std::thread::current().id()).chars().filter(char::is_ascii_digit).collect::<String>();
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", tid));
    let tmp = PathBuf::from(tmp);
    if std::fs::write(&tmp, text).is_err() {
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            let _ = std::fs::write(path, text);
        }
        let _ = std::fs::remove_file(&tmp);
    }
}

pub struct FileWriter {
    pub out_dir: PathBuf,
    last: Mutex<Option<Map<String, Value>>>,
}

impl FileWriter {
    pub fn new(out_dir: PathBuf) -> FileWriter {
        let _ = std::fs::create_dir_all(&out_dir);
        FileWriter { out_dir, last: Mutex::new(None) }
    }

    pub fn write(&self, fields: &Map<String, Value>) {
        {
            let mut last = self.last.lock();
            if last.as_ref() == Some(fields) {
                return;
            }
            *last = Some(fields.clone());
        }
        write(&self.out_dir.join("hud.csv"), &to_csv(fields));
        write(
            &self.out_dir.join("hud.json"),
            &scc_core::pyjson::dumps_indent(&Value::Array(vec![Value::Object(fields.clone())]), 2),
        );
        write(&self.out_dir.join("hud.xml"), &to_xml(fields));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn csv_and_xml() {
        let mut f = Map::new();
        f.insert("TEAM LEFT".into(), json!("A, B"));
        f.insert("1 X".into(), json!(3));
        assert_eq!(to_csv(&f), "TEAM LEFT,1 X\r\n\"A, B\",3\r\n");
        assert_eq!(to_xml(&f), "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<hud><row><TEAM_LEFT>A, B</TEAM_LEFT><F_1_X>3</F_1_X></row></hud>\n");
    }
}
