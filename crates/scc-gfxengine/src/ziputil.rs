//! Python `zipfile` the way the engine uses it: `z.write(path, arcname,
//! compress_type)` (the file's own time), `z.writestr(name, text)` (now),
//! and `extractall` with the names checked.

use std::io::{Read, Seek, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::CompressionMethod;

pub type Writer<W> = zip::ZipWriter<W>;

fn dt_of(t: std::time::SystemTime) -> zip::DateTime {
    let local: chrono::DateTime<chrono::Local> = t.into();
    use chrono::{Datelike, Timelike};
    zip::DateTime::from_date_and_time(
        local.year().clamp(1980, 2107) as u16,
        local.month() as u8,
        local.day() as u8,
        local.hour() as u8,
        local.minute() as u8,
        local.second() as u8,
    )
    .unwrap_or_default()
}

pub fn opts(method: CompressionMethod, t: std::time::SystemTime) -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(method).last_modified_time(dt_of(t)).large_file(false)
}

/// `z.write(path, arcname, compress_type)`.
pub fn write_file<W: Write + Seek>(z: &mut Writer<W>, path: &Path, arcname: &str, method: CompressionMethod) -> std::io::Result<()> {
    let meta = std::fs::metadata(path)?;
    let t = meta.modified().unwrap_or_else(|_| std::time::SystemTime::now());
    let o = opts(method, t).large_file(meta.len() >= 0xFFFF_FFFF);
    z.start_file(arcname, o).map_err(std::io::Error::other)?;
    let mut f = std::fs::File::open(path)?;
    std::io::copy(&mut f, z)?;
    Ok(())
}

/// `z.writestr(name, data)`.
pub fn write_str<W: Write + Seek>(z: &mut Writer<W>, name: &str, data: &[u8], method: CompressionMethod) -> std::io::Result<()> {
    z.start_file(name, opts(method, std::time::SystemTime::now())).map_err(std::io::Error::other)?;
    z.write_all(data)
}

/// The names in a zip (`z.namelist()`), in order.
pub fn names<R: Read + Seek>(z: &zip::ZipArchive<R>) -> Vec<String> {
    z.file_names_ordered().map(String::from).collect()
}

/// `z.read(name)`.
pub fn read<R: Read + Seek>(z: &mut zip::ZipArchive<R>, name: &str) -> zip::result::ZipResult<Vec<u8>> {
    let mut f = z.by_name(name)?;
    let mut out = Vec::with_capacity(f.size() as usize);
    f.read_to_end(&mut out)?;
    Ok(out)
}

/// The member's size (`z.getinfo(name).file_size`).
pub fn size<R: Read + Seek>(z: &mut zip::ZipArchive<R>, name: &str) -> Option<u64> {
    z.by_name(name).ok().map(|f| f.size())
}

/// Copies a member to a file.
pub fn extract_to<R: Read + Seek>(z: &mut zip::ZipArchive<R>, name: &str, dest: &Path) -> std::io::Result<()> {
    let mut f = z.by_name(name).map_err(std::io::Error::other)?;
    let mut out = std::fs::File::create(dest)?;
    std::io::copy(&mut f, &mut out)?;
    Ok(())
}

/// `extractall(dest)` (members' names already checked by the caller):
/// folders made, files written.
pub fn extract_all<R: Read + Seek>(z: &mut zip::ZipArchive<R>, dest: &Path) -> std::io::Result<()> {
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(std::io::Error::other)?;
        let name = f.name().to_string();
        let target = dest.join(name.trim_start_matches(['/', '\\']));
        if name.ends_with('/') {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut out = std::fs::File::create(&target)?;
        std::io::copy(&mut f, &mut out)?;
    }
    Ok(())
}
