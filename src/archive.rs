//! Reading what holds a device's files: the cpio and tar archives (cpio in
//! the `newc` format Linux uses for its initramfs), and the SquashFS and
//! JFFS2 file systems. This module lists the files and hands out their
//! contents; the two file systems have a module each for their own layout.
//!
//! An archive keeps its files one after another with a header in front of
//! each, so a file's contents are a plain range of the buffer. A file system
//! packs them, so they are unpacked when asked for.
//!
//! This reads the buffer only. Where an archive is itself compressed, unpack
//! it first (the firmware map marks what it can unpack) and read the result.

/// One file (or directory) inside an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// Where the file's data begins, counted from the start of the archive.
    pub data: usize,
    pub size: usize,
    /// A directory, device node or link rather than a plain file.
    pub kind: EntryKind,
    /// Unix permission bits, when the format records them.
    pub mode: u32,
    /// How a file system finds this entry again; archives do not use it.
    pub key: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Link,
    Other,
}

impl EntryKind {
    fn from_mode(mode: u32) -> EntryKind {
        match mode & 0o170000 {
            0o040000 => EntryKind::Dir,
            0o120000 => EntryKind::Link,
            0o100000 => EntryKind::File,
            0 => EntryKind::File,
            _ => EntryKind::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            EntryKind::File => "file",
            EntryKind::Dir => "directory",
            EntryKind::Link => "link",
            EntryKind::Other => "special",
        }
    }
}

/// What kind of archive some data is, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// cpio, the `newc`/`crc` format: "070701" or "070702".
    CpioNewc,
    /// tar, the POSIX `ustar` format.
    Tar,
    SquashFs,
    Jffs2,
}

impl Format {
    /// "archive" or "file system", for messages.
    pub fn noun(self) -> &'static str {
        match self {
            Format::CpioNewc | Format::Tar => "archive",
            Format::SquashFs | Format::Jffs2 => "file system",
        }
    }
}

/// Guard against a damaged header claiming a huge file count.
const MAX_ENTRIES: usize = 200_000;

/// Recognise an archive by how it starts.
pub fn identify(d: &[u8]) -> Option<Format> {
    if d.starts_with(b"070701") || d.starts_with(b"070702") {
        Some(Format::CpioNewc)
    } else if d.len() >= 512 && (&d[257..262] == b"ustar") {
        Some(Format::Tar)
    } else if crate::squashfs::identify(d) {
        Some(Format::SquashFs)
    } else if crate::jffs2::identify(d) {
        Some(Format::Jffs2)
    } else {
        None
    }
}

/// How the contents of a listed file are found again.
#[derive(Clone, Debug)]
enum Reader {
    /// The contents are a range of the buffer.
    Plain,
    SquashFs(crate::squashfs::Image),
    Jffs2(crate::jffs2::Image),
}

/// What reading an archive or file system gave.
#[derive(Clone, Debug)]
pub struct Listing {
    pub format: Format,
    reader: Reader,
    pub entries: Vec<Entry>,
    /// How many bytes the archive spans, as far as it could be read.
    pub end: usize,
    /// Set when the archive is cut off or damaged part-way: the entries are
    /// the ones read before that point, and this says what went wrong.
    pub problem: Option<String>,
}

/// List the files in an archive that starts at the beginning of `d`. A cut-off
/// or damaged archive still gives the files before the damage, with the
/// trouble noted; it is an error only when not one file could be read.
pub fn list(d: &[u8]) -> Result<Listing, String> {
    let listing = match identify(d) {
        Some(Format::CpioNewc) => cpio(d),
        Some(Format::Tar) => tar(d),
        Some(Format::SquashFs) => {
            let (entries, image, end, problem) = crate::squashfs::list(d)?;
            return Ok(Listing { format: Format::SquashFs, reader: Reader::SquashFs(image), entries, end, problem });
        }
        Some(Format::Jffs2) => {
            let (entries, image, end, problem) = crate::jffs2::list(d)?;
            return Ok(Listing { format: Format::Jffs2, reader: Reader::Jffs2(image), entries, end, problem });
        }
        // a SquashFS image in a layout this program does not read still deserves its own message
        None if d.starts_with(b"hsqs") || d.starts_with(b"sqsh") => return Err(crate::squashfs::list(d).err().unwrap_or_else(|| "this file system could not be read".into())),
        None => return Err("this is not a cpio or tar archive, nor a SquashFS or JFFS2 file system".into()),
    };
    match (&listing.problem, listing.entries.is_empty()) {
        (Some(problem), true) => Err(problem.clone()),
        _ => Ok(listing),
    }
}

/// The format, number of files, how many bytes the archive spans and whether
/// it is cut off or damaged, for data that begins with an archive. `None`
/// when it is not one or no file in it can be read.
pub fn measure(d: &[u8]) -> Option<(Format, usize, usize, bool)> {
    let format = identify(d)?;
    let listing = list(d).ok()?;
    // an archive worth reporting holds at least one named file
    (!listing.entries.is_empty()).then_some((format, listing.entries.len(), listing.end, listing.problem.is_some()))
}

/// The bytes of one entry's file data, for an archive listed by `list`.
pub fn file_bytes<'a>(d: &'a [u8], entry: &Entry) -> Option<&'a [u8]> {
    d.get(entry.data..entry.data.checked_add(entry.size)?)
}

impl Listing {
    /// The contents of one listed file. `d` must be the data the list was
    /// made from. An archive hands out a range of it; a file system unpacks.
    pub fn read<'a>(&self, d: &'a [u8], entry: &Entry) -> Result<std::borrow::Cow<'a, [u8]>, String> {
        use std::borrow::Cow;
        match &self.reader {
            Reader::Plain => file_bytes(d, entry).map(Cow::Borrowed).ok_or_else(|| "that file's data is no longer inside the buffer".to_string()),
            Reader::SquashFs(image) => image.read(d, entry).map(Cow::Owned),
            Reader::Jffs2(image) => image.read(d, entry).map(Cow::Owned),
        }
    }

    /// True when a file's contents are a plain range of the data, so that
    /// `Entry::data` says where they are.
    pub fn plain(&self) -> bool {
        matches!(self.reader, Reader::Plain)
    }
}

fn round_up(n: usize, to: usize) -> usize {
    n.div_ceil(to) * to
}

/// What one header gave: an entry (or none, for a header that only carries
/// information for the next one) and where the next header is; `None` at the
/// archive's closing mark. An error carries where the readable part ends.
type Step = Result<Option<(Option<Entry>, usize)>, (String, usize)>;

/// Read headers one after another until the closing mark, the end of the
/// data or the first one that cannot be read.
fn walk(d: &[u8], header: usize, closing: usize, mut step: impl FnMut(usize) -> Step, needs_closing: bool) -> Listing {
    let mut entries = Vec::new();
    let mut pos = 0;
    let mut problem = None;
    let mut closed = false;
    while pos + header <= d.len() {
        match step(pos) {
            Ok(None) => {
                pos = (pos + closing).min(d.len());
                closed = true;
                break;
            }
            Ok(Some((entry, next))) => {
                entries.extend(entry);
                pos = next;
            }
            Err((why, end)) => {
                problem = Some(why);
                pos = end;
                break;
            }
        }
        if entries.len() > MAX_ENTRIES {
            problem = Some("the archive lists more files than can be held".into());
            break;
        }
    }
    if needs_closing && !closed && problem.is_none() {
        problem = Some("the archive ends without its closing entry".into());
    }
    let format = if header == 512 { Format::Tar } else { Format::CpioNewc };
    Listing { format, reader: Reader::Plain, entries, end: pos.min(d.len()), problem }
}

// ----------------------------------------------------------------- cpio

/// Parse a cpio `newc` archive. Each header is 110 bytes of ASCII, with the
/// name and the data each padded to a multiple of four bytes.
fn cpio(d: &[u8]) -> Listing {
    let field = |at: usize| -> Option<u32> {
        let s = d.get(at..at + 8)?;
        u32::from_str_radix(std::str::from_utf8(s).ok()?, 16).ok()
    };
    let mut closing = 0;
    let step = |pos: usize| -> Step {
        if &d[pos..pos + 6] != b"070701" && &d[pos..pos + 6] != b"070702" {
            return Err((format!("the entry at {pos:X} does not begin with a cpio header"), pos));
        }
        let bad_field = || ("a cpio header field is not a hex number".to_string(), pos);
        let mode = field(pos + 14).ok_or_else(bad_field)?;
        let size = field(pos + 54).ok_or_else(bad_field)? as usize;
        let name_len = field(pos + 94).ok_or_else(bad_field)? as usize;
        let name_at = pos + 110;
        let name_bytes = d.get(name_at..name_at + name_len).ok_or_else(|| ("a cpio name runs past the end of the data".to_string(), d.len()))?;
        let name = String::from_utf8_lossy(name_bytes.strip_suffix(&[0]).unwrap_or(name_bytes)).to_string();
        let data_at = round_up(name_at + name_len, 4);
        // the list ends with an entry named TRAILER!!!
        if name == "TRAILER!!!" {
            closing = data_at - pos;
            return Ok(None);
        }
        if data_at + size > d.len() {
            return Err((format!("the file \"{name}\" runs past the end of the data"), d.len()));
        }
        let entry = Entry { name, data: data_at, size, kind: EntryKind::from_mode(mode), mode: mode & 0o7777, key: 0 };
        Ok(Some((Some(entry), round_up(data_at + size, 4))))
    };
    let mut listing = walk(d, 110, 0, step, true);
    // the closing entry is part of the archive
    if listing.problem.is_none() {
        listing.end = (listing.end + closing).min(d.len());
    }
    listing
}

// ----------------------------------------------------------------- tar

/// Parse a tar archive. Each header is 512 bytes; the file data follows,
/// padded to the next 512-byte boundary.
fn tar(d: &[u8]) -> Listing {
    let octal = |at: usize, len: usize| -> Option<usize> {
        let s = d.get(at..at + len)?;
        let text = std::str::from_utf8(s).ok()?.trim_matches(|c: char| c == '\0' || c == ' ');
        if text.is_empty() {
            return Some(0);
        }
        usize::from_str_radix(text, 8).ok()
    };
    let mut long_name = String::new();
    let step = |pos: usize| -> Step {
        // two all-zero blocks mark the end
        if d[pos..pos + 512].iter().all(|&b| b == 0) {
            return Ok(None);
        }
        if &d[pos + 257..pos + 262] != b"ustar" {
            return Err((format!("the entry at {pos:X} is not a tar header"), pos));
        }
        let name_end = d[pos..pos + 100].iter().position(|&b| b == 0).unwrap_or(100);
        let mut name = String::from_utf8_lossy(&d[pos..pos + name_end]).to_string();
        // the ustar prefix field holds a long name's leading path
        let pre_end = d[pos + 345..pos + 500].iter().position(|&b| b == 0).unwrap_or(155);
        let prefix = String::from_utf8_lossy(&d[pos + 345..pos + 345 + pre_end]).to_string();
        if !prefix.is_empty() {
            name = format!("{prefix}/{name}");
        }
        let size = octal(pos + 124, 12).ok_or_else(|| ("a tar size field is not an octal number".to_string(), pos))?;
        let type_flag = d[pos + 156];
        let data_at = pos + 512;
        if size > d.len() - data_at {
            return Err((format!("the file \"{name}\" runs past the end of the data"), d.len()));
        }
        let next = data_at + round_up(size, 512);
        // GNU long name: this entry's data holds the real name of the next
        if type_flag == b'L' {
            let bytes = &d[data_at..data_at + size];
            long_name = String::from_utf8_lossy(bytes.strip_suffix(&[0]).unwrap_or(bytes)).to_string();
            return Ok(Some((None, next)));
        }
        if !long_name.is_empty() {
            name = std::mem::take(&mut long_name);
        }
        let kind = match type_flag {
            b'5' => EntryKind::Dir,
            b'1' | b'2' => EntryKind::Link,
            b'0' | 0 => EntryKind::File,
            _ => EntryKind::Other,
        };
        let mode = octal(pos + 100, 8).unwrap_or(0) as u32;
        Ok(Some((Some(Entry { name: name.trim_end_matches('/').to_string(), data: data_at, size, kind, mode, key: 0 }), next)))
    };
    walk(d, 512, 1024, step, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpio_newc(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut d = Vec::new();
        let field = |d: &mut Vec<u8>, v: u32| d.extend(format!("{v:08X}").bytes());
        let pad = |d: &mut Vec<u8>| while d.len() % 4 != 0 { d.push(0) };
        let write = |d: &mut Vec<u8>, name: &str, data: &[u8], mode: u32| {
            d.extend(b"070701");
            for v in [0u32, mode, 0, 0, 1, 0, data.len() as u32, 0, 0, 0, 0, name.len() as u32 + 1, 0] {
                field(d, v);
            }
            d.extend(name.bytes());
            d.push(0);
            pad(d);
            d.extend(data);
            pad(d);
        };
        for (name, data, mode) in files {
            write(&mut d, name, data, *mode);
        }
        write(&mut d, "TRAILER!!!", &[], 0);
        d
    }

    fn tar_ustar(files: &[(&str, &[u8], u8)]) -> Vec<u8> {
        let mut d = Vec::new();
        for (name, data, type_flag) in files {
            let mut h = [0u8; 512];
            h[..name.len()].copy_from_slice(name.as_bytes());
            let size = format!("{:011o}\0", data.len());
            h[124..124 + size.len()].copy_from_slice(size.as_bytes());
            let mode = b"0000644\0";
            h[100..108].copy_from_slice(mode);
            h[156] = *type_flag;
            h[257..262].copy_from_slice(b"ustar");
            h[263..265].copy_from_slice(b"00");
            // checksum: sum of bytes with the checksum field read as spaces
            h[148..156].copy_from_slice(b"        ");
            let sum: u32 = h.iter().map(|&b| b as u32).sum();
            let cks = format!("{sum:06o}\0 ");
            h[148..148 + cks.len()].copy_from_slice(cks.as_bytes());
            d.extend(h);
            d.extend(*data);
            while d.len() % 512 != 0 {
                d.push(0);
            }
        }
        d.extend([0u8; 1024]);
        d
    }

    #[test]
    fn cpio_files_are_listed_and_read() {
        let a = cpio_newc(&[("bin/sh", b"ELF....binary", 0o100755), ("etc", b"", 0o040755), ("etc/passwd", b"root:x:0:0:root:/root:/bin/sh\n", 0o100644)]);
        assert_eq!(identify(&a), Some(Format::CpioNewc));
        let list = list(&a).unwrap().entries;
        assert_eq!(list.len(), 3);
        assert_eq!((list[0].name.as_str(), list[0].size, list[0].kind), ("bin/sh", 13, EntryKind::File));
        assert_eq!(list[1].kind, EntryKind::Dir);
        assert_eq!(file_bytes(&a, &list[0]), Some(&b"ELF....binary"[..]));
        assert_eq!(file_bytes(&a, &list[2]), Some(&b"root:x:0:0:root:/root:/bin/sh\n"[..]));
        assert_eq!(list[0].mode, 0o755);
        let (fmt, n, end, damaged) = measure(&a).unwrap();
        assert_eq!((fmt, n, end, damaged), (Format::CpioNewc, 3, a.len(), false));
    }

    #[test]
    fn tar_files_are_listed_and_read() {
        let a = tar_ustar(&[("usr/bin/busybox", b"#!/bin/busybox stub", b'0'), ("var/", b"", b'5'), ("hello.txt", b"hello world", b'0')]);
        assert_eq!(identify(&a), Some(Format::Tar));
        let list = list(&a).unwrap().entries;
        assert_eq!(list.len(), 3);
        assert_eq!((list[0].name.as_str(), list[0].size), ("usr/bin/busybox", 19));
        assert_eq!(measure(&a), Some((Format::Tar, 3, a.len(), false)));
        assert_eq!(list[1].kind, EntryKind::Dir);
        assert_eq!(file_bytes(&a, &list[2]), Some(&b"hello world"[..]));
    }

    #[test]
    fn damaged_or_foreign_data_is_refused_not_crashed() {
        assert_eq!(identify(b"not an archive at all, really"), None);
        // a header with a field that is not a hex number
        let mut bad = vec![0u8; 200];
        bad[..6].copy_from_slice(b"070701");
        bad[14..22].copy_from_slice(b"ZZZZZZZZ");
        assert!(list(&bad).is_err());
        // a cpio header that claims a file larger than the data
        let mut a = cpio_newc(&[("f", b"x", 0o100644)]);
        a[54..62].copy_from_slice(b"7FFFFFFF");
        assert!(list(&a).is_err());
        assert!(list(&[]).is_err());
    }

    #[test]
    fn a_cut_off_archive_gives_the_files_before_the_cut() {
        let whole = cpio_newc(&[("a", b"first file", 0o100644), ("b", b"second file, longer", 0o100644), ("c", b"third", 0o100644)]);
        let second = list(&whole).unwrap().entries[1].clone();
        let cut = &whole[..second.data + 4];
        let got = list(cut).unwrap();
        assert_eq!(got.entries.len(), 1);
        assert_eq!(got.end, cut.len());
        assert!(got.problem.unwrap().contains("runs past the end"));
        assert_eq!(measure(cut), Some((Format::CpioNewc, 1, cut.len(), true)));
        // a tar whose last file is cut short
        let whole = tar_ustar(&[("one", b"1111", b'0'), ("two", &[7u8; 2000], b'0')]);
        let cut = &whole[..512 + 512 + 512 + 100];
        let got = list(cut).unwrap();
        assert_eq!((got.entries.len(), got.end), (1, cut.len()));
        assert!(got.problem.is_some());
        // other data straight after the last file ends the list there
        let mut joined = tar_ustar(&[("one", b"1111", b'0')]);
        joined.truncate(1024);
        joined.extend([0x55u8; 2048]);
        let got = list(&joined).unwrap();
        assert_eq!((got.entries.len(), got.end), (1, 1024));
    }
}
