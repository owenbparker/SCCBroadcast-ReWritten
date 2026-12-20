//! Photoshop action descriptors (psd-tools' psd/descriptor.py): what the
//! effects, fills, strokes and type layers are written in.

use super::bin::{Cur, R};

/// One descriptor value.
#[derive(Debug, Clone)]
pub enum DVal {
    Desc(Desc),
    List(Vec<DVal>),
    Double(f64),
    /// (unit, value)
    Unit(String, f64),
    Text(String),
    /// (type, value)
    Enum(String, String),
    Long(i32),
    Comp(i64),
    Bool(bool),
    Class(String),
    Raw(Vec<u8>),
    UnitFloats(String, Vec<f64>),
    Ref(Vec<DVal>),
    Other,
}

/// A descriptor: its class and its items, in file order.
#[derive(Debug, Clone, Default)]
pub struct Desc {
    pub name: String,
    pub class_id: String,
    pub items: Vec<(String, DVal)>,
}

impl Desc {
    pub fn get(&self, key: &str) -> Option<&DVal> {
        self.items.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
    /// A number (Double, Unit, Long, Comp), as psd-tools' `float(value)`.
    pub fn num(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(DVal::num)
    }
    pub fn num_or(&self, key: &str, default: f64) -> f64 {
        self.num(key).unwrap_or(default)
    }
    pub fn boolean(&self, key: &str) -> Option<bool> {
        match self.get(key)? {
            DVal::Bool(b) => Some(*b),
            DVal::Long(v) => Some(*v != 0),
            _ => None,
        }
    }
    pub fn desc(&self, key: &str) -> Option<&Desc> {
        match self.get(key)? {
            DVal::Desc(d) => Some(d),
            _ => None,
        }
    }
    pub fn list(&self, key: &str) -> Option<&[DVal]> {
        match self.get(key)? {
            DVal::List(l) => Some(l),
            _ => None,
        }
    }
    /// The value of an enum item.
    pub fn enum_val(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            DVal::Enum(_, v) => Some(v),
            _ => None,
        }
    }
    pub fn text(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            DVal::Text(s) => Some(s),
            _ => None,
        }
    }
}

impl DVal {
    pub fn num(&self) -> Option<f64> {
        match self {
            DVal::Double(v) | DVal::Unit(_, v) => Some(*v),
            DVal::Long(v) => Some(*v as f64),
            DVal::Comp(v) => Some(*v as f64),
            DVal::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            _ => None,
        }
    }
    pub fn as_desc(&self) -> Option<&Desc> {
        match self {
            DVal::Desc(d) => Some(d),
            _ => None,
        }
    }
}

fn key_text(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

/// `read_length_and_key`: a u32 length (0 = a four-byte key) and the key.
fn length_key(c: &mut Cur) -> R<String> {
    let n = c.u32()? as usize;
    let k = c.take(if n == 0 { 4 } else { n })?;
    Ok(key_text(k))
}

fn body(c: &mut Cur, depth: usize) -> R<Desc> {
    if depth > 64 {
        return Err("descriptor nested too deep".into());
    }
    let name = c.unicode()?;
    let class_id = length_key(c)?;
    let count = c.u32()? as usize;
    let mut items = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let key = length_key(c)?;
        let os = c.key4()?;
        let v = value(c, &os, depth + 1)?;
        items.push((key, v));
    }
    Ok(Desc { name, class_id, items })
}

fn value(c: &mut Cur, os: &[u8; 4], depth: usize) -> R<DVal> {
    Ok(match os {
        b"Objc" | b"GlbO" => DVal::Desc(body(c, depth)?),
        b"ObAr" => {
            let _count = c.u32()?;
            DVal::Desc(body(c, depth)?)
        }
        b"VlLs" => {
            let n = c.u32()? as usize;
            let mut out = Vec::with_capacity(n.min(4096));
            for _ in 0..n {
                let k = c.key4()?;
                out.push(value(c, &k, depth + 1)?);
            }
            DVal::List(out)
        }
        b"obj " => {
            let n = c.u32()? as usize;
            let mut out = Vec::with_capacity(n.min(64));
            for _ in 0..n {
                let k = c.key4()?;
                out.push(value(c, &k, depth + 1)?);
            }
            DVal::Ref(out)
        }
        b"doub" => DVal::Double(c.f64()?),
        b"UntF" => {
            let u = key_text(&c.key4()?);
            DVal::Unit(u, c.f64()?)
        }
        b"UnFl" => {
            let u = key_text(&c.key4()?);
            let n = c.u32()? as usize;
            let mut v = Vec::with_capacity(n.min(4096));
            for _ in 0..n {
                v.push(c.f64()?);
            }
            DVal::UnitFloats(u, v)
        }
        b"TEXT" => DVal::Text(c.unicode()?),
        b"enum" => {
            let t = length_key(c)?;
            DVal::Enum(t, length_key(c)?)
        }
        b"long" => DVal::Long(c.i32()?),
        b"comp" => DVal::Comp(c.i64()?),
        b"bool" => DVal::Bool(c.u8()? != 0),
        b"type" | b"GlbC" | b"Clss" => {
            let _name = c.unicode()?;
            DVal::Class(length_key(c)?)
        }
        b"alis" | b"tdta" | b"Pth " => {
            let n = c.u32()? as usize;
            DVal::Raw(c.take(n)?.to_vec())
        }
        b"prop" => {
            let _ = c.unicode()?;
            let _ = length_key(c)?;
            let _ = length_key(c)?;
            DVal::Other
        }
        b"Enmr" => {
            let _ = c.unicode()?;
            let _ = length_key(c)?;
            let t = length_key(c)?;
            DVal::Enum(t, length_key(c)?)
        }
        b"rele" => {
            let _ = c.unicode()?;
            let _ = length_key(c)?;
            DVal::Long(c.u32()? as i32)
        }
        b"Idnt" | b"indx" => DVal::Long(c.i32()?),
        b"name" => {
            let _ = c.unicode()?;
            let _ = length_key(c)?;
            DVal::Text(c.unicode()?)
        }
        other => return Err(format!("unknown descriptor type {:?}", key_text(other))),
    })
}

/// A bare descriptor.
pub fn read(c: &mut Cur) -> R<Desc> {
    body(c, 0)
}

/// `DescriptorBlock`: a u32 version, then a descriptor (SoCo, GdFl, vstk ...).
pub fn read_block(data: &[u8]) -> R<Desc> {
    let mut c = Cur::new(data);
    let _version = c.u32()?;
    read(&mut c)
}

/// `DescriptorBlock2`: two u32 versions, then a descriptor (lfx2).
pub fn read_block2(data: &[u8]) -> R<Desc> {
    let mut c = Cur::new(data);
    let _version = c.u32()?;
    let _data_version = c.u32()?;
    read(&mut c)
}
