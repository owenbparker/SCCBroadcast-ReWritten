//! Valve's KeyValues text format (libraryfolders.vdf, appmanifest_730.acf,
//! cs2_video.txt), read into JSON objects: `"key" "value"` pairs and
//! `"key" { ... }` blocks, `//` comments. Keys keep their case; look them up
//! with [`get_ci`] (Valve writes them in either case).

use serde_json::{Map, Value};

fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = text.chars().peekable();
    while let Some(&c) = it.peek() {
        if c.is_whitespace() {
            it.next();
        } else if c == '/' {
            it.next();
            if it.peek() == Some(&'/') {
                for c in it.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            } else {
                out.push("/".into());
            }
        } else if c == '{' || c == '}' {
            it.next();
            out.push(c.to_string());
        } else if c == '"' {
            it.next();
            let mut s = String::from("\"");
            while let Some(c) = it.next() {
                match c {
                    '"' => break,
                    '\\' => match it.next() {
                        Some('n') => s.push('\n'),
                        Some('t') => s.push('\t'),
                        Some(o) => s.push(o),
                        None => break,
                    },
                    o => s.push(o),
                }
            }
            out.push(s);
        } else {
            let mut s = String::from("\"");
            while let Some(&c) = it.peek() {
                if c.is_whitespace() || c == '{' || c == '}' || c == '"' {
                    break;
                }
                s.push(c);
                it.next();
            }
            out.push(s);
        }
    }
    out
}

fn block(toks: &[String], i: &mut usize) -> Map<String, Value> {
    let mut m = Map::new();
    while *i < toks.len() {
        let t = &toks[*i];
        if t == "}" {
            *i += 1;
            return m;
        }
        *i += 1;
        let Some(key) = t.strip_prefix('"') else { continue };
        let key = key.to_string();
        let Some(next) = toks.get(*i) else { break };
        if next == "{" {
            *i += 1;
            let inner = block(toks, i);
            m.insert(key, Value::Object(inner));
        } else if let Some(v) = next.strip_prefix('"') {
            *i += 1;
            m.insert(key, Value::String(v.to_string()));
        }
    }
    m
}

/// The whole file as one object (`{"libraryfolders": {"0": {...}}}`).
pub fn parse(text: &str) -> Value {
    let toks = tokens(text);
    let mut i = 0;
    Value::Object(block(&toks, &mut i))
}

/// `obj[key]`, matching the key in any case.
pub fn get_ci<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object()?.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
}

/// A string at a path of keys (any case), e.g. `str_at(v, &["AppState", "installdir"])`.
pub fn str_at(v: &Value, path: &[&str]) -> Option<String> {
    let mut cur = v;
    for k in path {
        cur = get_ci(cur, k)?;
    }
    cur.as_str().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_folders() {
        let v = parse(
            r#""libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"apps"
		{
			"228980"		"0"
		}
	}
	// a comment
	"1" { "path" "D:\\SteamLibrary" "apps" { "730" "12345" } }
}"#,
        );
        assert_eq!(str_at(&v, &["libraryfolders", "0", "path"]).unwrap(), r"C:\Program Files (x86)\Steam");
        assert_eq!(str_at(&v, &["LibraryFolders", "1", "apps", "730"]).unwrap(), "12345");
    }

    #[test]
    fn video_cfg() {
        let v = parse("\"video.cfg\"\n{\n\t\"setting.fullscreen\"\t\t\"0\"\n\t\"setting.nowindowborder\"\t\t\"1\"\n}\n");
        assert_eq!(str_at(&v, &["video.cfg", "setting.nowindowborder"]).unwrap(), "1");
    }
}
