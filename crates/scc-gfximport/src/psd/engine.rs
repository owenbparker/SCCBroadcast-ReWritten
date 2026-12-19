//! Type layers' EngineData (psd-tools' psd/engine_data.py): a PostScript-like
//! text of `<< /Key value >>` dicts, `[ ]` lists, numbers, booleans and
//! `(\xfe\xff...)` UTF-16 strings.

/// One EngineData value.
#[derive(Debug, Clone, PartialEq)]
pub enum EVal {
    Dict(Vec<(String, EVal)>),
    List(Vec<EVal>),
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    /// `/Name` used as a value.
    Name(String),
    /// `(hwid)` and other unknown tags.
    Tag(String),
}

impl EVal {
    pub fn get(&self, key: &str) -> Option<&EVal> {
        match self {
            EVal::Dict(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn idx(&self, i: usize) -> Option<&EVal> {
        match self {
            EVal::List(l) => l.get(i),
            _ => None,
        }
    }
    pub fn len(&self) -> usize {
        match self {
            EVal::List(l) => l.len(),
            EVal::Dict(d) => d.len(),
            EVal::Str(s) => s.chars().count(),
            _ => 0,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Python `float(x)`.
    pub fn float(&self) -> Option<f64> {
        match self {
            EVal::Int(v) => Some(*v as f64),
            EVal::Float(v) => Some(*v),
            EVal::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            _ => None,
        }
    }
    /// Python `int(x)`.
    pub fn int(&self) -> Option<i64> {
        match self {
            EVal::Int(v) => Some(*v),
            EVal::Float(v) => Some(v.trunc() as i64),
            EVal::Bool(b) => Some(*b as i64),
            _ => None,
        }
    }
    /// Python truthiness.
    pub fn truthy(&self) -> bool {
        match self {
            EVal::Int(v) => *v != 0,
            EVal::Float(v) => *v != 0.0,
            EVal::Bool(b) => *b,
            EVal::Str(s) | EVal::Name(s) | EVal::Tag(s) => !s.is_empty(),
            EVal::List(l) => !l.is_empty(),
            EVal::Dict(d) => !d.is_empty(),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Tok<'a> {
    ArrEnd,
    ArrStart,
    Bool(bool),
    DictEnd,
    DictStart,
    Noop,
    Int(i64),
    Float(f64),
    Prop(&'a [u8]),
    Str(String),
    Tag(&'a [u8]),
}

struct Tokens<'a> {
    d: &'a [u8],
    i: usize,
}

fn is_div(c: u8) -> bool {
    c == b' ' || c == b'\n' || c == b'\t'
}

fn classify(t: &[u8]) -> Result<Tok<'_>, String> {
    let all = |s: &[u8], f: fn(u8) -> bool| !s.is_empty() && s.iter().all(|&c| f(c));
    if t == b"]" {
        return Ok(Tok::ArrEnd);
    }
    if t == b"[" {
        return Ok(Tok::ArrStart);
    }
    if t == b"true" || t == b"false" {
        return Ok(Tok::Bool(t == b"true"));
    }
    if t.starts_with(b">>") && t[2..].iter().all(|&c| c == 0) {
        return Ok(Tok::DictEnd);
    }
    if t == b"<<" {
        return Ok(Tok::DictStart);
    }
    if t.is_empty() {
        return Ok(Tok::Noop);
    }
    let digits = t.strip_prefix(b"-").unwrap_or(t);
    if all(digits, |c| c.is_ascii_digit()) {
        let s = std::str::from_utf8(t).unwrap();
        return Ok(Tok::Int(s.parse::<i64>().unwrap_or(0)));
    }
    if let Some(dot) = digits.iter().position(|&c| c == b'.') {
        let (a, b) = (&digits[..dot], &digits[dot + 1..]);
        if a.iter().all(|c| c.is_ascii_digit()) && all(b, |c| c.is_ascii_digit()) {
            let s = std::str::from_utf8(t).unwrap();
            return Ok(Tok::Float(s.parse::<f64>().unwrap_or(0.0)));
        }
    }
    if t.len() > 1 && t[0] == b'/' && t[1..].iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_') {
        return Ok(Tok::Prop(&t[1..]));
    }
    if t.starts_with(b"(\xfe\xff") && t.ends_with(b")") {
        let mut v = t[1..t.len() - 1].to_vec();
        for c in [b'\\', b'(', b')'] {
            let mut out = Vec::with_capacity(v.len());
            let mut i = 0;
            while i < v.len() {
                if v[i] == b'\\' && i + 1 < v.len() && v[i + 1] == c {
                    out.push(c);
                    i += 2;
                } else {
                    out.push(v[i]);
                    i += 1;
                }
            }
            v = out;
        }
        // utf-16 with its BOM (big endian)
        let body = &v[2..];
        if body.len() % 2 != 0 {
            return Err("'utf-16' codec can't decode: truncated data".into());
        }
        let units: Vec<u16> = body.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return Ok(Tok::Str(String::from_utf16(&units).map_err(|e| e.to_string())?));
    }
    if t.len() >= 2 && t[0] == b'(' && t[t.len() - 1] == b')' && t[1..t.len() - 1].iter().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(Tok::Tag(t));
    }
    if t == b"--(.-0" {
        return Ok(Tok::Tag(t));
    }
    Err(format!("Unknown token: {}", String::from_utf8_lossy(t)))
}

impl<'a> Tokens<'a> {
    fn next(&mut self) -> Option<Result<Tok<'a>, String>> {
        loop {
            if self.i >= self.d.len() {
                return None;
            }
            let start = self.i;
            let tok: &'a [u8];
            if self.d[start..].starts_with(b"(\xfe\xff") {
                // up to the first ")" not after a backslash
                let mut j = start + 1;
                let mut end = None;
                while j + 1 < self.d.len() {
                    if self.d[j] != b'\\' && self.d[j + 1] == b')' {
                        end = Some(j + 2);
                        break;
                    }
                    j += 1;
                }
                let Some(e) = end else { return Some(Err("Invalid token".into())) };
                tok = &self.d[start..e];
                self.i = e;
            } else {
                match self.d[start..].iter().position(|&c| is_div(c)) {
                    None => {
                        tok = &self.d[start..];
                        self.i = self.d.len();
                    }
                    Some(p) => {
                        tok = &self.d[start..start + p];
                        let mut e = start + p;
                        while e < self.d.len() && is_div(self.d[e]) {
                            e += 1;
                        }
                        self.i = e;
                        if tok.is_empty() {
                            continue;
                        }
                    }
                }
            }
            return Some(classify(tok));
        }
    }
}

fn leaf(t: Tok) -> Result<EVal, String> {
    Ok(match t {
        Tok::Bool(b) => EVal::Bool(b),
        Tok::Int(v) => EVal::Int(v),
        Tok::Float(v) => EVal::Float(v),
        Tok::Prop(p) => EVal::Name(String::from_utf8_lossy(p).into_owned()),
        Tok::Str(s) => EVal::Str(s),
        Tok::Tag(t) => EVal::Tag(String::from_utf8_lossy(t).into_owned()),
        other => return Err(format!("Invalid token: {other:?}")),
    })
}

fn dict(t: &mut Tokens, depth: usize) -> Result<EVal, String> {
    if depth > 128 {
        return Err("engine data nested too deep".into());
    }
    let mut out: Vec<(String, EVal)> = Vec::new();
    while let Some(k) = t.next() {
        match k? {
            Tok::Prop(p) => {
                let key = String::from_utf8_lossy(p).into_owned();
                let v = match t.next() {
                    None => return Err(format!("Missing value for property {key:?}")),
                    Some(v) => v?,
                };
                let value = match v {
                    Tok::DictStart => dict(t, depth + 1)?,
                    Tok::ArrStart => list(t, depth + 1)?,
                    other => leaf(other)?,
                };
                if let Some(slot) = out.iter_mut().find(|(k, _)| *k == key) {
                    slot.1 = value;
                } else {
                    out.push((key, value));
                }
            }
            Tok::DictEnd => return Ok(EVal::Dict(out)),
            _ => {}
        }
    }
    Ok(EVal::Dict(out))
}

fn list(t: &mut Tokens, depth: usize) -> Result<EVal, String> {
    if depth > 128 {
        return Err("engine data nested too deep".into());
    }
    let mut out = Vec::new();
    while let Some(k) = t.next() {
        match k? {
            Tok::ArrEnd => return Ok(EVal::List(out)),
            Tok::DictStart => out.push(dict(t, depth + 1)?),
            Tok::ArrStart => out.push(list(t, depth + 1)?),
            Tok::Noop => return Err("Unknown type".into()),
            Tok::DictEnd => return Err("Unknown type".into()),
            other => out.push(leaf(other)?),
        }
    }
    Ok(EVal::List(out))
}

/// `engine_data.Dict.frombytes(data)`.
pub fn parse(data: &[u8]) -> Result<EVal, String> {
    let mut t = Tokens { d: data, i: 0 };
    dict(&mut t, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_data() {
        let d = b"\n\n<<\n\t/EngineDict\n\t<<\n\t\t/A 1\n\t\t/B -.5\n\t\t/C [ 1.0 2 ]\n\t\t/D (\xfe\xff\x00h\x00\\)) /E true\n\t>>\n>>\x00";
        let v = parse(d).unwrap();
        let e = v.get("EngineDict").unwrap();
        assert_eq!(e.get("A"), Some(&EVal::Int(1)));
        assert_eq!(e.get("B"), Some(&EVal::Float(-0.5)));
        assert_eq!(e.get("C").unwrap().len(), 2);
        assert_eq!(e.get("D"), Some(&EVal::Str("h)".into())));
        assert_eq!(e.get("E"), Some(&EVal::Bool(true)));
    }
}
