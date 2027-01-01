//! Saved runs as one `.zip`. The pictures and videos are compressed already, so the files are
//! only put one after the other.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Names are UTF-8.
const FLAGS: u16 = 0x0800;
const VERSION: u16 = 20;

struct Entry {
    name: String,
    crc: u32,
    size: u32,
    at: u32,
    time: u16,
    date: u16,
}

/// Put these folders into one file; gives its size. A file already there is replaced only once
/// the new one is complete.
pub fn write(folders: &[PathBuf], to: &Path) -> Result<u64, String> {
    let done = new_beside(to).and_then(|(part, file)| {
        let done = fill(folders, file).and_then(|size| fs::rename(&part, to).map(|()| size));
        if done.is_err() {
            let _ = fs::remove_file(&part);
        }
        done
    });
    done.map_err(|e| format!("cannot export to {}: {e}; choose another folder or free some space", to.display()))
}

/// A new file next to `to`, whatever else is there.
fn new_beside(to: &Path) -> io::Result<(PathBuf, File)> {
    let mut n = 1;
    loop {
        let mut part = to.as_os_str().to_owned();
        part.push(if n == 1 { ".part".to_string() } else { format!(".part{n}") });
        match File::create_new(&part) {
            Ok(file) => return Ok((PathBuf::from(part), file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 1000 => n += 1,
            Err(e) => return Err(e),
        }
    }
}

fn fill(folders: &[PathBuf], to: File) -> io::Result<u64> {
    let mut files = Vec::new();
    for f in folders {
        let name = f.file_name().ok_or_else(|| io::Error::other("a run without a name"))?;
        collect(f, &name.to_string_lossy(), &mut files)?;
    }
    if files.len() >= usize::from(u16::MAX) {
        return Err(io::Error::other("more than 65,534 files; export fewer runs at once"));
    }
    let mut out = BufWriter::new(to);
    let mut at = 0u64;
    let mut entries = Vec::with_capacity(files.len());
    for (path, name) in files {
        // Read whole: the header before the bytes needs their checksum.
        let mut bytes = Vec::new();
        let mut file = File::open(&path)?;
        file.read_to_end(&mut bytes)?;
        let changed = file.metadata()?.modified().ok();
        let secs = changed.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        let (date, time) = dos(secs);
        let e = Entry { name, crc: crc(&bytes), size: small(bytes.len() as u64)?, at: small(at)?, time, date };
        let head = header(&e, false)?;
        out.write_all(&head)?;
        out.write_all(&bytes)?;
        at += (head.len() + bytes.len()) as u64;
        entries.push(e);
    }
    let start = at;
    for e in &entries {
        let head = header(e, true)?;
        out.write_all(&head)?;
        at += head.len() as u64;
    }
    let count = entries.len() as u16;
    let mut end = Vec::with_capacity(22);
    end.extend(0x0605_4b50u32.to_le_bytes());
    end.extend([0; 4]);
    end.extend(count.to_le_bytes());
    end.extend(count.to_le_bytes());
    end.extend(small(at - start)?.to_le_bytes());
    end.extend(small(start)?.to_le_bytes());
    end.extend([0; 2]);
    out.write_all(&end)?;
    out.into_inner().map_err(io::IntoInnerError::into_error)?.sync_all()?;
    Ok(at + end.len() as u64)
}

/// The runs of an export, put into the folder `runs`, where they stay until someone deletes them.
/// A run that is there already is left as it is. Gives where they are.
pub fn read(from: &Path, runs: &Path) -> Result<Vec<PathBuf>, String> {
    let done = unpack(from, runs);
    done.map_err(|e| format!("cannot open {}: {e}; choose a .zip that Orbit's Export made", from.display()))
}

fn unpack(from: &Path, runs: &Path) -> io::Result<Vec<PathBuf>> {
    let mut file = File::open(from)?;
    let entries = entries(&mut file)?;
    fs::create_dir_all(runs)?;
    let ignore = runs.join(".gitignore");
    if !ignore.exists() {
        fs::write(&ignore, "*\n")?;
    }
    // Shown only once it is whole.
    let part = runs.join(format!(".opening-{}", std::process::id()));
    let _ = fs::remove_dir_all(&part);
    let done = place(&mut file, &entries, &part, runs);
    let _ = fs::remove_dir_all(&part);
    done
}

fn place(file: &mut File, entries: &[Entry], part: &Path, runs: &Path) -> io::Result<Vec<PathBuf>> {
    let mut names: Vec<&str> = Vec::new();
    for e in entries {
        let parts = safe(&e.name).ok_or_else(|| io::Error::other(format!("\"{}\" is no file of a run", e.name)))?;
        if !names.contains(&parts[0]) {
            names.push(parts[0]);
        }
        let to = parts.iter().fold(part.to_path_buf(), |p, x| p.join(x));
        if let Some(folder) = to.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::write(to, bytes_of(file, e)?)?;
    }
    for name in &names {
        orbit_runlog::set_keep(&part.join(name), true).map_err(io::Error::other)?;
    }
    let mut out = Vec::new();
    for name in names {
        let to = runs.join(name);
        if !to.exists() {
            fs::rename(part.join(name), &to)?;
        }
        out.push(to);
    }
    Ok(out)
}

/// The parts of a name that stays inside its run: a folder, and something in it.
fn safe(name: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = name.split('/').collect();
    let fine = |p: &&str| !p.is_empty() && *p != "." && *p != ".." && !p.contains(['\\', ':', '\0']);
    (parts.len() > 1 && parts.iter().all(fine) && !parts[0].starts_with('.')).then_some(parts)
}

/// The list at the end of the file.
fn entries(file: &mut File) -> io::Result<Vec<Entry>> {
    let no_zip = || io::Error::other("it is no whole zip file");
    let len = file.seek(SeekFrom::End(0))?;
    // Orbit writes no comment after it.
    let mut end = [0; 22];
    file.seek(SeekFrom::Start(len.checked_sub(22).ok_or_else(no_zip)?))?;
    file.read_exact(&mut end)?;
    let (size, start) = (u32_at(&end, 12), u32_at(&end, 16));
    if u32_at(&end, 0) != 0x0605_4b50 || u64::from(start) + u64::from(size) + 22 != len {
        return Err(no_zip());
    }
    let mut list = vec![0; size as usize];
    file.seek(SeekFrom::Start(start.into()))?;
    file.read_exact(&mut list)?;
    let mut out = Vec::new();
    let mut total = 0;
    let mut rest = &list[..];
    while !rest.is_empty() {
        if rest.len() < 46 || u32_at(rest, 0) != 0x0201_4b50 {
            return Err(no_zip());
        }
        let size = u32_at(rest, 20);
        if u16_at(rest, 10) != 0 || u32_at(rest, 24) != size {
            return Err(io::Error::other("its files are compressed"));
        }
        let [name, extra, note] = [28, 30, 32].map(|at| usize::from(u16_at(rest, at)));
        let name_bytes = rest.get(46..46 + name).ok_or_else(no_zip)?;
        out.push(Entry {
            name: String::from_utf8(name_bytes.to_vec()).map_err(|_| no_zip())?,
            crc: u32_at(rest, 16),
            size,
            at: u32_at(rest, 42),
            time: 0,
            date: 0,
        });
        total += u64::from(size);
        rest = rest.get(46 + name + extra + note..).ok_or_else(no_zip)?;
    }
    // Two names for the same bytes could fill the disk.
    if out.is_empty() || total > len { Err(no_zip()) } else { Ok(out) }
}

fn bytes_of(file: &mut File, e: &Entry) -> io::Result<Vec<u8>> {
    let mut head = [0; 30];
    file.seek(SeekFrom::Start(e.at.into()))?;
    file.read_exact(&mut head)?;
    let skip = i64::from(u16_at(&head, 26)) + i64::from(u16_at(&head, 28));
    file.seek(SeekFrom::Current(skip))?;
    let mut bytes = Vec::new();
    file.take(e.size.into()).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != u64::from(e.size) || crc(&bytes) != e.crc {
        return Err(io::Error::other(format!("\"{}\" is damaged", e.name)));
    }
    Ok(bytes)
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from(u16_at(b, at)) | u32::from(u16_at(b, at + 2)) << 16
}

/// The files of a folder with their names in the zip, sorted. Links are left out.
fn collect(dir: &Path, name: &str, files: &mut Vec<(PathBuf, String)>) -> io::Result<()> {
    let mut inside: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    inside.sort_by_key(fs::DirEntry::file_name);
    for f in inside {
        let kind = f.file_type()?;
        let own = f.file_name();
        let full = format!("{name}/{}", own.to_string_lossy());
        if kind.is_dir() {
            collect(&f.path(), &full, files)?;
        } else if kind.is_file() && own != orbit_runlog::LOCK {
            files.push((f.path(), full));
        }
    }
    Ok(())
}

/// The header before a file, or its line in the list at the end.
fn header(e: &Entry, list: bool) -> io::Result<Vec<u8>> {
    let name = u16::try_from(e.name.len()).map_err(|_| io::Error::other("a file name is too long"))?;
    let mut h = Vec::with_capacity(46 + e.name.len());
    h.extend(if list { 0x0201_4b50u32 } else { 0x0403_4b50 }.to_le_bytes());
    if list {
        h.extend(VERSION.to_le_bytes());
    }
    // Needed version, flags, "stored", time, date.
    for v in [VERSION, FLAGS, 0, e.time, e.date] {
        h.extend(v.to_le_bytes());
    }
    for v in [e.crc, e.size, e.size] {
        h.extend(v.to_le_bytes());
    }
    h.extend(name.to_le_bytes());
    h.extend([0; 2]);
    if list {
        // No comment, first disk, no attributes.
        h.extend([0; 10]);
        h.extend(e.at.to_le_bytes());
    }
    h.extend(e.name.as_bytes());
    Ok(h)
}

fn small(n: u64) -> io::Result<u32> {
    u32::try_from(n)
        .ok()
        .filter(|n| *n < u32::MAX)
        .ok_or_else(|| io::Error::other("more than 4 GB; export fewer runs at once"))
}

fn crc(bytes: &[u8]) -> u32 {
    crc32fast::hash(bytes)
}

/// Seconds since 1970 as the date and time of a zip, in UTC.
fn dos(secs: u64) -> (u16, u16) {
    // 1980-01-01 is the first day a zip knows.
    let secs = secs.max(315_532_800);
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Civil date from days, by Howard Hinnant's method.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let date = ((year - 1980).min(127) << 9) | (month << 5) | day;
    let time = ((rest / 3600) << 11) | ((rest / 60 % 60) << 5) | (rest % 60 / 2);
    (date as u16, time as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_of_a_zip() {
        // 2026-12-31 06:40:12 UTC.
        assert_eq!(dos(1_798_699_212), ((46 << 9) | (12 << 5) | 31, (6 << 11) | (40 << 5) | 6));
        assert_eq!(dos(0), ((1 << 5) | 1, 0));
    }
}
