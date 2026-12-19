//! Port of apps/gfxengine/gfxengine/figkiwi.py (the same as
//! apps/hudbuilder/hudbuilder/kiwi.py): Figma's file format. A .fig is a zip
//! of canvas.fig (and images/), and canvas.fig is "fig-kiwi": a kiwi schema
//! and a message in that schema, each compressed (deflate, or zstandard in
//! newer files). [`read_fig`] gives the message as plain values.

use std::io::Read;

/// A decoded kiwi value (Python: dict, list, bytes, str, int, float, bool).
#[derive(Debug, Clone, PartialEq)]
pub enum KVal {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<KVal>),
    Map(Vec<(String, KVal)>),
}

pub static NONE_LIST: KVal = KVal::List(Vec::new());

impl KVal {
    /// `d.get(key)`.
    pub fn get(&self, key: &str) -> Option<&KVal> {
        match self {
            KVal::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    /// Python truthiness.
    pub fn truthy(&self) -> bool {
        match self {
            KVal::Bool(b) => *b,
            KVal::Int(v) => *v != 0,
            KVal::Float(v) => *v != 0.0,
            KVal::Str(s) => !s.is_empty(),
            KVal::Bytes(b) => !b.is_empty(),
            KVal::List(l) => !l.is_empty(),
            KVal::Map(m) => !m.is_empty(),
        }
    }
    /// As a number (Python int/float/bool).
    pub fn num(&self) -> Option<f64> {
        match self {
            KVal::Bool(b) => Some(*b as i64 as f64),
            KVal::Int(v) => Some(*v as f64),
            KVal::Float(v) => Some(*v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            KVal::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_list(&self) -> &[KVal] {
        match self {
            KVal::List(l) => l,
            _ => &[],
        }
    }
    pub fn is_map(&self) -> bool {
        matches!(self, KVal::Map(_))
    }
    /// A map's items (empty for anything else).
    pub fn items(&self) -> &[(String, KVal)] {
        match self {
            KVal::Map(m) => m,
            _ => &[],
        }
    }
    pub fn set(&mut self, key: &str, v: KVal) {
        if let KVal::Map(m) = self {
            if let Some(slot) = m.iter_mut().find(|(k, _)| k == key) {
                slot.1 = v;
            } else {
                m.push((key.to_string(), v));
            }
        }
    }
}

struct Reader<'a> {
    b: &'a [u8],
    o: usize,
}

type R<T> = Result<T, String>;

impl Reader<'_> {
    fn byte(&mut self) -> R<u8> {
        let v = *self.b.get(self.o).ok_or("index out of range")?;
        self.o += 1;
        Ok(v)
    }
    fn uint(&mut self) -> R<u64> {
        let (mut v, mut shift) = (0u64, 0u32);
        loop {
            let c = self.byte()? as u64;
            v |= (c & 127) << shift;
            shift += 7;
            if c & 128 == 0 || shift >= 35 {
                return Ok(v);
            }
        }
    }
    fn uint64(&mut self) -> R<u64> {
        let (mut v, mut shift) = (0u64, 0u32);
        loop {
            let c = self.byte()? as u64;
            if shift == 56 {
                return Ok(v | c << shift);
            }
            v |= (c & 127) << shift;
            shift += 7;
            if c & 128 == 0 {
                return Ok(v);
            }
        }
    }
    fn int(&mut self) -> R<i64> {
        let v = self.uint()? as i64;
        Ok(if v & 1 != 0 { !(v >> 1) } else { v >> 1 })
    }
    fn int64(&mut self) -> R<i64> {
        let v = self.uint64()?;
        Ok(if v & 1 != 0 { !((v >> 1) as i64) } else { (v >> 1) as i64 })
    }
    fn float(&mut self) -> R<f64> {
        let first = self.byte()? as u32;
        if first == 0 {
            return Ok(0.0);
        }
        let bits = first | (self.byte()? as u32) << 8 | (self.byte()? as u32) << 16 | (self.byte()? as u32) << 24;
        let bits = bits.rotate_left(23);
        Ok(f32::from_bits(bits) as f64)
    }
    fn string(&mut self) -> R<String> {
        let end = self.b[self.o..].iter().position(|&c| c == 0).ok_or("subsection not found")? + self.o;
        let s = String::from_utf8_lossy(&self.b[self.o..end]).into_owned();
        self.o = end + 1;
        Ok(s)
    }
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    pub ty: i64,
    pub array: bool,
    pub value: u64,
}

#[derive(Debug, Clone)]
pub struct Def {
    pub name: String,
    /// "enum", "struct" or "message"
    pub kind: &'static str,
    pub fields: Vec<Field>,
}

/// `schema(data)`.
pub fn schema(data: &[u8]) -> R<Vec<Def>> {
    let mut r = Reader { b: data, o: 0 };
    let n = r.uint()?;
    let mut defs = vec![];
    for _ in 0..n {
        let name = r.string()?;
        let kind = match r.byte()? {
            0 => "enum",
            1 => "struct",
            2 => "message",
            k => return Err(format!("{k}")),
        };
        let nf = r.uint()?;
        let mut fields = vec![];
        for _ in 0..nf {
            fields.push(Field { name: r.string()?, ty: r.int()?, array: r.byte()? != 0, value: r.uint()? });
        }
        defs.push(Def { name, kind, fields });
    }
    Ok(defs)
}

/// `decode(defs, data, root)`.
pub fn decode(defs: &[Def], data: &[u8], root: &str) -> R<KVal> {
    let mut r = Reader { b: data, o: 0 };
    let index: std::collections::HashMap<&str, usize> = defs.iter().enumerate().map(|(i, d)| (d.name.as_str(), i)).collect();
    let by_value: Vec<std::collections::HashMap<u64, usize>> = defs.iter().map(|d| d.fields.iter().enumerate().map(|(i, f)| (f.value, i)).collect()).collect();

    fn one(r: &mut Reader, defs: &[Def], by_value: &[std::collections::HashMap<u64, usize>], t: i64, depth: usize) -> R<KVal> {
        if depth > 256 {
            return Err("maximum recursion depth exceeded".into());
        }
        if t < 0 {
            return Ok(match t {
                -1 => KVal::Bool(r.byte()? != 0),
                -2 => KVal::Int(r.byte()? as i64),
                -3 => KVal::Int(r.int()?),
                -4 => KVal::Int(r.uint()? as i64),
                -5 => KVal::Float(r.float()?),
                -6 => KVal::Str(r.string()?),
                -7 => KVal::Int(r.int64()?),
                -8 => KVal::Int(r.uint64()? as i64),
                other => return Err(format!("{other}")),
            });
        }
        let d = defs.get(t as usize).ok_or("list index out of range")?;
        match d.kind {
            "enum" => {
                let v = r.uint()?;
                Ok(match by_value[t as usize].get(&v) {
                    Some(&i) => KVal::Str(d.fields[i].name.clone()),
                    None => KVal::Int(v as i64),
                })
            }
            "struct" => {
                let mut out = vec![];
                for f in &d.fields {
                    let v = value(r, defs, by_value, f, depth + 1)?;
                    out.push((f.name.clone(), v));
                }
                Ok(KVal::Map(out))
            }
            _ => {
                let mut out: Vec<(String, KVal)> = vec![];
                loop {
                    let v = r.uint()?;
                    if v == 0 {
                        return Ok(KVal::Map(out));
                    }
                    let fi = *by_value[t as usize].get(&v).ok_or_else(|| v.to_string())?;
                    let f = &d.fields[fi];
                    let val = value(r, defs, by_value, f, depth + 1)?;
                    if let Some(slot) = out.iter_mut().find(|(k, _)| *k == f.name) {
                        slot.1 = val;
                    } else {
                        out.push((f.name.clone(), val));
                    }
                }
            }
        }
    }

    fn value(r: &mut Reader, defs: &[Def], by_value: &[std::collections::HashMap<u64, usize>], f: &Field, depth: usize) -> R<KVal> {
        if !f.array {
            return one(r, defs, by_value, f.ty, depth);
        }
        let n = r.uint()? as usize;
        if f.ty == -2 {
            let end = (r.o + n).min(r.b.len());
            let d = r.b[r.o..end].to_vec();
            r.o += n;
            return Ok(KVal::Bytes(d));
        }
        let mut out = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            out.push(one(r, defs, by_value, f.ty, depth)?);
        }
        Ok(KVal::List(out))
    }

    let root_i = *index.get(root).ok_or_else(|| format!("'{root}'"))?;
    one(&mut r, defs, &by_value, root_i as i64, 0)
}

fn unpack(chunk: &[u8]) -> R<Vec<u8>> {
    if chunk.starts_with(b"\x28\xb5\x2f\xfd") {
        let mut out = vec![];
        let mut dec = ruzstd::decoding::StreamingDecoder::new(chunk).map_err(|e| e.to_string())?;
        (&mut dec).take(1 << 30).read_to_end(&mut out).map_err(|e| e.to_string())?;
        return Ok(out);
    }
    let mut out = vec![];
    if flate2::read::DeflateDecoder::new(chunk).read_to_end(&mut out).is_ok() {
        return Ok(out);
    }
    out.clear();
    flate2::read::ZlibDecoder::new(chunk).read_to_end(&mut out).map_err(|e| format!("Error -3 while decompressing data: {e}"))?;
    Ok(out)
}

/// The importers' ValueError texts.
#[derive(Debug, Clone, PartialEq)]
pub struct FigError(pub String);

/// `read_fig(canvas)`: canvas.fig's bytes as the decoded message
/// ({"nodeChanges": [...], "blobs": [...]}).
pub fn read_fig(canvas: &[u8]) -> Result<KVal, FigError> {
    if canvas.len() < 8 || (&canvas[..8] != b"fig-kiwi" && &canvas[..8] != b"fig-jam.") {
        return Err(FigError("That isn't a Figma file".into()));
    }
    let mut o = 12usize;
    let mut chunks: Vec<&[u8]> = vec![];
    while o + 4 <= canvas.len() {
        let n = u32::from_le_bytes([canvas[o], canvas[o + 1], canvas[o + 2], canvas[o + 3]]) as usize;
        let end = (o + 4 + n).min(canvas.len());
        chunks.push(&canvas[o + 4..end]);
        o = o.saturating_add(4 + n);
    }
    if chunks.len() < 2 {
        return Err(FigError("That Figma file is damaged".into()));
    }
    let go = || -> R<KVal> {
        let defs = schema(&unpack(chunks[0])?)?;
        decode(&defs, &unpack(chunks[1])?, "Message")
    };
    go().map_err(|e| FigError(format!("That Figma file can't be read ({e})")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_and_floats() {
        let mut r = Reader { b: &[0x96, 0x01], o: 0 };
        assert_eq!(r.uint().unwrap(), 150);
        let bits = 1.5f32.to_bits();
        let enc = bits.rotate_right(23).to_le_bytes();
        let mut r = Reader { b: &enc, o: 0 };
        assert_eq!(r.float().unwrap(), 1.5);
        let mut r = Reader { b: &[3], o: 0 };
        assert_eq!(r.int().unwrap(), -2);
        assert_eq!(read_fig(b"nope").unwrap_err().0, "That isn't a Figma file");
    }
}
