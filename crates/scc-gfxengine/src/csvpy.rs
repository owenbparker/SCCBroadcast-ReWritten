//! Python's `csv.reader` / `csv.writer` (the default "excel" dialect), so the
//! team list (library/teams.csv), the data sources and the exports read and
//! write CSV exactly as the Python app does.

/// `list(csv.reader(io.StringIO(text), delimiter=d))`: a blank line is `[]`.
pub fn read(text: &str, delimiter: char) -> Vec<Vec<String>> {
    #[derive(PartialEq, Clone, Copy)]
    enum S {
        StartRecord,
        StartField,
        InField,
        InQuoted,
        QuoteInQuoted,
    }
    let mut rows = vec![];
    let mut fields: Vec<String> = vec![];
    let mut field = String::new();
    let mut st = S::StartRecord;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let nl = c == '\n' || c == '\r';
        if nl && c == '\r' && st != S::InQuoted && chars.peek() == Some(&'\n') {
            chars.next();
        }
        match st {
            S::StartRecord if nl => rows.push(vec![]),
            S::StartRecord | S::StartField => {
                if nl {
                    fields.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut fields));
                    st = S::StartRecord;
                } else if c == '"' {
                    st = S::InQuoted;
                } else if c == delimiter {
                    fields.push(String::new());
                    st = S::StartField;
                } else {
                    field.push(c);
                    st = S::InField;
                }
            }
            S::InField => {
                if nl {
                    fields.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut fields));
                    st = S::StartRecord;
                } else if c == delimiter {
                    fields.push(std::mem::take(&mut field));
                    st = S::StartField;
                } else {
                    field.push(c);
                }
            }
            S::InQuoted => {
                if c == '"' {
                    st = S::QuoteInQuoted;
                } else {
                    field.push(c);
                }
            }
            S::QuoteInQuoted => {
                if c == '"' {
                    field.push('"');
                    st = S::InQuoted;
                } else if c == delimiter {
                    fields.push(std::mem::take(&mut field));
                    st = S::StartField;
                } else if nl {
                    fields.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut fields));
                    st = S::StartRecord;
                } else {
                    field.push(c);
                    st = S::InField;
                }
            }
        }
    }
    if st != S::StartRecord {
        fields.push(field);
        rows.push(fields);
    }
    rows
}

fn needs_quotes(f: &str, delimiter: char) -> bool {
    f.contains(delimiter) || f.contains('"') || f.contains('\n') || f.contains('\r')
}

/// One `writer.writerow(row)` (QUOTE_MINIMAL), with its line ending.
pub fn row(fields: &[String], delimiter: char, lineterminator: &str) -> String {
    let mut out = String::new();
    if fields.len() == 1 && fields[0].is_empty() {
        out.push_str("\"\"");
    } else {
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                out.push(delimiter);
            }
            if needs_quotes(f, delimiter) {
                out.push('"');
                out.push_str(&f.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(f);
            }
        }
    }
    out.push_str(lineterminator);
    out
}

/// A whole file: `csv.writer(buf, lineterminator=...)` over rows.
pub fn write(rows: &[Vec<String>], lineterminator: &str) -> String {
    rows.iter().map(|r| row(r, ',', lineterminator)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter().map(|r| r.iter().map(|s| s.to_string()).collect()).collect()
    }
    #[test]
    fn reads_like_python() {
        assert_eq!(read("a,b\n1,2\n", ','), v(&[&["a", "b"], &["1", "2"]]));
        assert_eq!(read("a,\n\n\"x,\"\"y\"\"\nz\",3", ','), v(&[&["a", ""], &[], &["x,\"y\"\nz", "3"]]));
        assert_eq!(read("a\r\nb\r\n", ','), v(&[&["a"], &["b"]]));
        assert_eq!(read("\"ab\"c,d", ','), v(&[&["abc", "d"]]));
        assert_eq!(read("a\tb", '\t'), v(&[&["a", "b"]]));
        assert_eq!(read("", ','), Vec::<Vec<String>>::new());
    }
    #[test]
    fn writes_like_python() {
        assert_eq!(row(&["a".into(), "b,c".into(), "d\"e".into(), "".into()], ',', "\n"), "a,\"b,c\",\"d\"\"e\",\n");
        assert_eq!(row(&["".into()], ',', "\r\n"), "\"\"\r\n");
    }
}
