//! Big-endian reading over a byte slice (what psd-tools' bin_utils does).

use std::fmt;

#[derive(Debug, Clone)]
pub struct Eof;

impl fmt::Display for Eof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unexpected end of data")
    }
}

pub type R<T> = std::result::Result<T, String>;

/// A cursor over bytes.
#[derive(Clone)]
pub struct Cur<'a> {
    pub b: &'a [u8],
    pub o: usize,
}

impl<'a> Cur<'a> {
    pub fn new(b: &'a [u8]) -> Cur<'a> {
        Cur { b, o: 0 }
    }
    pub fn left(&self) -> usize {
        self.b.len().saturating_sub(self.o)
    }
    pub fn take(&mut self, n: usize) -> R<&'a [u8]> {
        if n > self.left() {
            return Err(format!("unexpected end of data (wanted {n} bytes at {}, {} left)", self.o, self.left()));
        }
        let s = &self.b[self.o..self.o + n];
        self.o += n;
        Ok(s)
    }
    pub fn skip(&mut self, n: usize) -> R<()> {
        self.take(n).map(|_| ())
    }
    pub fn u8(&mut self) -> R<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> R<u16> {
        let s = self.take(2)?;
        Ok(u16::from_be_bytes([s[0], s[1]]))
    }
    pub fn i16(&mut self) -> R<i16> {
        Ok(self.u16()? as i16)
    }
    pub fn u32(&mut self) -> R<u32> {
        let s = self.take(4)?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }
    pub fn i32(&mut self) -> R<i32> {
        Ok(self.u32()? as i32)
    }
    pub fn u64(&mut self) -> R<u64> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_be_bytes(a))
    }
    pub fn i64(&mut self) -> R<i64> {
        Ok(self.u64()? as i64)
    }
    pub fn f64(&mut self) -> R<f64> {
        Ok(f64::from_bits(self.u64()?))
    }
    pub fn key4(&mut self) -> R<[u8; 4]> {
        let s = self.take(4)?;
        Ok([s[0], s[1], s[2], s[3]])
    }
    /// A length (u32, or u64 when `big`).
    pub fn len(&mut self, big: bool) -> R<usize> {
        Ok(if big { self.u64()? as usize } else { self.u32()? as usize })
    }
    /// Photoshop's unicode string: u32 count of UTF-16BE units.
    pub fn unicode(&mut self) -> R<String> {
        let n = self.u32()? as usize;
        let s = self.take(n.checked_mul(2).ok_or("bad string length")?)?;
        let units: Vec<u16> = s.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        Ok(String::from_utf16_lossy(&units))
    }
    /// A pascal string padded to `pad` (the length byte included).
    pub fn pascal(&mut self, pad: usize) -> R<Vec<u8>> {
        let n = self.u8()? as usize;
        let s = self.take(n)?.to_vec();
        let total = n + 1;
        let rem = total % pad;
        if rem != 0 {
            self.skip((pad - rem).min(self.left()))?;
        }
        Ok(s)
    }
}

/// MacRoman to text (layer names without a `luni` block).
pub fn macroman(b: &[u8]) -> String {
    const HI: [char; 128] = [
        'Ä', 'Å', 'Ç', 'É', 'Ñ', 'Ö', 'Ü', 'á', 'à', 'â', 'ä', 'ã', 'å', 'ç', 'é', 'è', 'ê', 'ë', 'í', 'ì', 'î', 'ï', 'ñ', 'ó', 'ò', 'ô',
        'ö', 'õ', 'ú', 'ù', 'û', 'ü', '†', '°', '¢', '£', '§', '•', '¶', 'ß', '®', '©', '™', '´', '¨', '≠', 'Æ', 'Ø', '∞', '±', '≤', '≥',
        '¥', 'µ', '∂', '∑', '∏', 'π', '∫', 'ª', 'º', 'Ω', 'æ', 'ø', '¿', '¡', '¬', '√', 'ƒ', '≈', '∆', '«', '»', '…', '\u{a0}', 'À', 'Ã',
        'Õ', 'Œ', 'œ', '–', '—', '“', '”', '‘', '’', '÷', '◊', 'ÿ', 'Ÿ', '⁄', '€', '‹', '›', 'ﬁ', 'ﬂ', '‡', '·', '‚', '„', '‰', 'Â', 'Ê',
        'Á', 'Ë', 'È', 'Í', 'Î', 'Ï', 'Ì', 'Ó', 'Ô', '\u{f8ff}', 'Ò', 'Ú', 'Û', 'Ù', 'ı', 'ˆ', '˜', '¯', '˘', '˙', '˚', '¸', '˝', '˛', 'ˇ',
    ];
    b.iter().map(|&c| if c < 128 { c as char } else { HI[(c - 128) as usize] }).collect()
}
