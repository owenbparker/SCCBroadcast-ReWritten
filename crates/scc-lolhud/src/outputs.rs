//! Port of apps/lolhud/lolhud/outputs.py: writes the current HUD fields to
//! files that vMix / GT Title Designer can read (hud.csv, hud.json,
//! hud.xml), and the same texts for /hud.csv and /hud.xml.

use parking_lot::Mutex;
use scc_core::pyjson::py_str;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// Python's `csv.writer` (excel dialect) field.
fn csv_field(v: &Value) -> String {
    let s = match v {
        Value::Null => String::new(),
        other => py_str(other),
    };
    if s.contains(',') || s.contains('"') || s.contains('\r') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

fn csv_row(items: impl Iterator<Item = String>) -> String {
    let v: Vec<String> = items.collect();
    if v.len() == 1 && v[0].is_empty() {
        return "\"\"\r\n".into();
    }
    v.join(",") + "\r\n"
}

/// `to_csv(fields)`: the names, then the values (CRLF lines).
pub fn to_csv(fields: &Map<String, Value>) -> String {
    let mut out = csv_row(fields.keys().map(|k| csv_field(&Value::String(k.clone()))));
    out.push_str(&csv_row(fields.values().map(csv_field)));
    out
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

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('>', "&gt;").replace('<', "&lt;")
}

/// `to_xml(fields)`.
pub fn to_xml(fields: &Map<String, Value>) -> String {
    let mut rows = String::new();
    for (k, v) in fields {
        let t = xml_tag(k);
        rows.push_str(&format!("<{}>{}</{}>", t, escape(&py_str(v)), t));
    }
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<hud><row>{}</row></hud>\n", rows)
}

/// `_write(path, text)`: to a temp file, then swapped in, so vMix never reads
/// half a file; written in place if vMix has the file locked.
fn write(path: &Path, text: &str) {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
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

/// `FileWriter(out_dir)`.
pub struct FileWriter {
    pub out_dir: PathBuf,
    last: Mutex<Option<Map<String, Value>>>,
}

impl FileWriter {
    pub fn new(out_dir: &Path) -> FileWriter {
        let _ = std::fs::create_dir_all(out_dir);
        FileWriter { out_dir: out_dir.to_path_buf(), last: Mutex::new(None) }
    }

    pub fn write(&self, fields: &Map<String, Value>) {
        let mut last = self.last.lock();
        if last.as_ref() == Some(fields) {
            return;
        }
        *last = Some(fields.clone());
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

    // (test_hud.py OutputTests)
    #[test]
    fn xml_tags_are_valid() {
        let f = json!({"TRI-CODE LEFT": "A&B", "P1 NAME": "<x>"});
        let xml = to_xml(f.as_object().unwrap());
        assert!(xml.contains("<TRI_CODE_LEFT>A&amp;B</TRI_CODE_LEFT>"));
        assert!(xml.contains("<P1_NAME>&lt;x&gt;</P1_NAME>"));
    }

    #[test]
    fn csv_round_trip() {
        let f = crate::state::build_state(
            Some(&crate::state::tests::load()),
            &crate::state::tests::cfg(json!({})),
            &crate::state::tests::dirs(),
            Default::default(),
        );
        let csv = to_csv(f["fields"].as_object().unwrap());
        let rows: Vec<&str> = csv.split("\r\n").filter(|l| !l.is_empty()).collect();
        assert_eq!(rows.len(), 2);
        let names: Vec<&str> = rows[0].split(',').collect();
        let values: Vec<&str> = rows[1].split(',').collect();
        let i = names.iter().position(|n| *n == "KILLS LEFT").unwrap();
        assert_eq!(values[i], "6");
        assert_eq!(to_csv(json!({"A": "x,y", "B": null, "C": 1.5}).as_object().unwrap()), "A,B,C\r\n\"x,y\",,1.5\r\n");
    }

    #[test]
    fn file_writer() {
        let d = tempfile::tempdir().unwrap();
        FileWriter::new(d.path()).write(json!({"A": 1}).as_object().unwrap());
        let mut names: Vec<String> = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
        names.sort();
        assert_eq!(names, vec!["hud.csv", "hud.json", "hud.xml"]);
    }
}
