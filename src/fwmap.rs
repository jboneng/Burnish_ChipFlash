//! Firmware map: looks through a memory dump for data in known formats
//! (boot images, file systems, compressed streams, keys...) and measures how
//! random each part of the dump is, so its layout can be seen at a glance.

use crate::codec::crc32;
use crate::unpack::Packing;

/// Something recognised inside the dump.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    pub offset: usize,
    /// Length in bytes when the format states it.
    pub len: Option<usize>,
    pub kind: &'static str,
    pub detail: String,
    /// Packed data this program can unpack: how it is packed and where it starts.
    pub unpack: Option<(Packing, usize)>,
    /// True for an item worked out from the shape of the data, not from a known format.
    pub guess: bool,
}

impl Region {
    /// The bytes worth saving for this region: its stated length, or, when
    /// the format does not state one, everything up to `next` (the start of
    /// the following region, or the end of the dump).
    pub fn extent(&self, next: usize) -> std::ops::Range<usize> {
        match self.len {
            Some(n) => self.offset..self.offset + n,
            None => self.offset..next.max(self.offset),
        }
    }

    /// A short file-name-safe word for the kind of region.
    pub fn slug(&self) -> String {
        let s: String = self.kind.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
        s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
    }
}

/// One slice of the dump on the entropy strip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Block {
    /// Shannon entropy in bits per byte, 0 (one repeated value) to 8 (random).
    pub entropy: f32,
    /// Every byte is FF, or every byte is 00.
    pub empty: bool,
}

/// What a block most likely holds, judged by its entropy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Empty,
    Repetitive,
    CodeOrData,
    Dense,
}

impl Class {
    pub const ALL: [Class; 4] = [Class::Empty, Class::Repetitive, Class::CodeOrData, Class::Dense];

    pub fn label(self) -> &'static str {
        match self {
            Class::Empty => "Empty",
            Class::Repetitive => "Repetitive or text",
            Class::CodeOrData => "Code or data",
            Class::Dense => "Compressed or encrypted",
        }
    }
}

pub struct Map {
    pub len: usize,
    pub block_size: usize,
    pub blocks: Vec<Block>,
    pub regions: Vec<Region>,
    /// The offset tables among the regions, with their rows read out.
    pub tables: Vec<crate::layout::TableView>,
    /// How the firmware says the chip is divided, the most telling list first.
    pub partitions: Vec<crate::partitions::Table>,
}

impl Map {
    /// The partition of the first list that `offset` lies in.
    pub fn partition_at(&self, offset: usize) -> Option<&crate::partitions::Partition> {
        let offset = offset as u64;
        self.partitions.first()?.parts.iter().find(|p| p.offset <= offset && p.len.is_none_or(|n| offset - p.offset < n))
    }

    pub fn class_of(&self, block: &Block) -> Class {
        // A short block cannot reach 8 bits per byte even when random, so the bar is lower.
        let dense = if self.block_size >= 2048 {
            7.5
        } else if self.block_size >= 512 {
            7.0
        } else {
            6.5
        };
        if block.empty {
            Class::Empty
        } else if block.entropy >= dense {
            Class::Dense
        } else if block.entropy < 3.5 {
            Class::Repetitive
        } else {
            Class::CodeOrData
        }
    }

    /// Share of the dump in each class, in the order of `Class::ALL`, as fractions of 1.
    pub fn shares(&self) -> [f32; 4] {
        let mut bytes = [0usize; 4];
        for (i, b) in self.blocks.iter().enumerate() {
            let size = self.block_size.min(self.len - i * self.block_size);
            let class = self.class_of(b);
            bytes[Class::ALL.iter().position(|c| *c == class).unwrap_or(0)] += size;
        }
        bytes.map(|n| if self.len == 0 { 0.0 } else { n as f32 / self.len as f32 })
    }
}

/// Number of slices the entropy strip aims for.
const TARGET_BLOCKS: usize = 1024;
/// Smallest slice that still gives a meaningful entropy figure.
const MIN_BLOCK: usize = 256;

/// How many packed items are unpacked to look for the chip's layout, and how large each may get.
const MAX_UNPACKED_FOR_LAYOUT: usize = 6;
const MAX_UNPACK_FOR_LAYOUT: usize = 64 << 20;

pub fn analyse(data: &[u8]) -> Map {
    let block_size = data.len().div_ceil(TARGET_BLOCKS).max(MIN_BLOCK);
    let blocks = data.chunks(block_size).map(measure).collect();
    let mut regions = scan(data);
    let (guessed, tables) = crate::layout::study(data, &regions);
    // a recognised item that a table lists by name gets that name
    for (table, row) in tables.iter().flat_map(|t| t.rows.iter().map(move |r| (t, r))) {
        if let (Some(name), Some(region)) = (&row.name, regions.iter_mut().find(|r| r.offset == row.target)) {
            let named = format!("named \"{name}\" in the table at {:06X}", table.offset);
            region.detail = if region.detail.is_empty() { named } else { format!("{}; {named}", region.detail) };
        }
    }
    // The firmware's own account of the chip's layout: in the buffer, and in
    // the first few packed items, since a kernel often carries its device tree
    // inside its packed image.
    let mut partitions = crate::partitions::find(data);
    let packed = regions.iter().filter(|r| matches!(r.kind, "U-Boot image" | "LZMA compressed data" | "gzip compressed data" | "XZ compressed data"));
    for (r, (packing, at)) in packed.filter_map(|r| r.unpack.map(|u| (r, u))).take(MAX_UNPACKED_FOR_LAYOUT) {
        if let Ok(out) = crate::unpack::unpack_limited(packing, &data[at.min(data.len())..], MAX_UNPACK_FOR_LAYOUT) {
            let digits = if data.len() > 1 << 24 { 8 } else { 6 };
            partitions.extend(crate::partitions::find_in_unpacked(&out.data, &format!("the {} at {:0digits$X}", r.kind, r.offset)));
        }
    }
    regions.extend(guessed);
    regions.sort_by_key(|r| r.offset);
    Map { len: data.len(), block_size, blocks, regions, tables, partitions: crate::partitions::arrange(partitions, data.len()) }
}

fn measure(chunk: &[u8]) -> Block {
    let mut counts = [0u32; 256];
    for &b in chunk {
        counts[b as usize] += 1;
    }
    let n = chunk.len() as f32;
    let entropy: f32 = counts.iter().filter(|&&c| c > 0).map(|&c| c as f32 / n).map(|p| -p * p.log2()).sum();
    let empty = counts[0xFF] as usize == chunk.len() || counts[0x00] as usize == chunk.len();
    Block { entropy: entropy.max(0.0), empty }
}

// ---------------------------------------------------------------- byte helpers

fn le16(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(d.get(at..at + 2)?.try_into().ok()?)))
}
/// The details shown for an archive: how many files, and whether it ends early.
fn archive_detail(count: usize, damaged: bool) -> String {
    if damaged {
        format!("{count} files readable; cut off or damaged after that")
    } else {
        format!("{count} files")
    }
}

fn le32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?))
}
fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}
fn le64(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(at..at + 8)?.try_into().ok()?))
}

fn printable(b: u8) -> bool {
    (0x20..0x7F).contains(&b)
}

/// Printable text starting at `at`, at most `max` characters.
fn text_at(d: &[u8], at: usize, max: usize) -> String {
    d[at.min(d.len())..].iter().take(max).take_while(|&&b| printable(b)).map(|&b| b as char).collect()
}

fn size_text(n: u64) -> String {
    if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / (1u64 << 20) as f64)
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} bytes")
    }
}

// ---------------------------------------------------------------- scanner

/// A file system made of many small pieces, reported once per run of pieces.
struct Run {
    start: usize,
    last: usize,
    count: usize,
    note: &'static str,
}

struct Scanner<'a> {
    d: &'a [u8],
    out: Vec<Region>,
}

impl Scanner<'_> {
    /// Record a region. A length that runs past the end of the dump is kept but flagged.
    fn add(&mut self, offset: usize, len: Option<u64>, kind: &'static str, mut detail: String) {
        let left = (self.d.len() - offset) as u64;
        let len = match len {
            Some(n) if n > left => {
                detail = if detail.is_empty() { "runs past the end of the dump".into() } else { format!("{detail}; runs past the end of the dump") };
                Some(left as usize)
            }
            Some(n) => Some(n as usize),
            None => None,
        };
        self.out.push(Region { offset, len, kind, detail, unpack: None, guess: false });
    }

    /// Note that the region just added holds packed data starting at `at`.
    fn packed(&mut self, packing: Packing, at: usize) {
        if let Some(last) = self.out.last_mut() {
            last.unpack = Some((packing, at));
        }
    }

    /// Record a text banner, once however often the same text appears.
    fn add_banner(&mut self, offset: usize, kind: &'static str, detail: String) {
        if !self.out.iter().any(|r| r.kind == kind && r.detail == detail) {
            self.add(offset, None, kind, detail);
        }
    }

    fn flush(&mut self, run: &mut Option<Run>, kind: &'static str, unit: &str, min_count: usize, tail: usize) {
        if let Some(r) = run.take() {
            if r.count >= min_count {
                let len = (r.last - r.start + tail).min(self.d.len() - r.start) as u64;
                let note = if r.note.is_empty() { String::new() } else { format!(", {}", r.note) };
                self.add(r.start, Some(len), kind, format!("{} {unit}{note}", r.count));
            }
        }
    }
}

/// Extend `run` with a piece found at `at`, starting a new run when the gap is too large.
fn extend(sc: &mut Scanner, run: &mut Option<Run>, at: usize, gap: usize, note: &'static str, kind: &'static str, unit: &str, min_count: usize, tail: usize) {
    match run {
        Some(r) if at - r.last <= gap && r.note == note => {
            r.last = at;
            r.count += 1;
        }
        _ => {
            sc.flush(run, kind, unit, min_count, tail);
            *run = Some(Run { start: at, last: at, count: 1, note });
        }
    }
}

const JFFS2: &str = "JFFS2 file system";
const UBI: &str = "UBI volume area";

/// Find data in known formats. Results are sorted by offset.
pub fn scan(d: &[u8]) -> Vec<Region> {
    let mut sc = Scanner { d, out: Vec::new() };
    let mut jffs2: Option<Run> = None;
    let mut ubi: Option<Run> = None;
    let mut env_end = 0usize;
    let mut packed_end = 0usize;
    // An archive holds many headers of its own; once one is found, the scan
    // skips its contents so each member is not reported as a separate archive.
    let mut archive_end = 0usize;

    for i in 0..d.len() {
        // Nothing inside a checked compressed stream is a format of its own.
        if i < packed_end {
            continue;
        }
        if i < archive_end {
            continue;
        }
        let rest = &d[i..];
        if d.get(i + 1).is_some_and(|&b| crate::unpack::zlib_header(d[i], b)) {
            if let Some(end) = zlib(&mut sc, i) {
                packed_end = end;
                continue;
            }
        }
        match d[i] {
            0x27 if rest.starts_with(&[0x27, 0x05, 0x19, 0x56]) => uimage(&mut sc, i),
            b'h' if rest.starts_with(b"hsqs") => squashfs(&mut sc, i),
            b's' if rest.starts_with(b"sqsh") && be32(d, i + 28).is_some_and(|v| (v >> 16) <= 4 && (v >> 16) >= 1) => {
                sc.add(i, None, "SquashFS file system", "big-endian".into())
            }
            0x85 | 0x19 if i % 4 == 0 => {
                if let Some(note) = jffs2_node(d, i) {
                    extend(&mut sc, &mut jffs2, i, 256 * 1024, note, JFFS2, "nodes", 2, 12);
                }
            }
            b'U' if rest.starts_with(b"UBI#") && d.get(i + 4) == Some(&1) && d.get(i + 5..i + 8) == Some(&[0, 0, 0]) => {
                extend(&mut sc, &mut ubi, i, 1 << 20, "", UBI, "erase blocks", 1, 64);
            }
            b'U' if rest.starts_with(b"U-Boot ") && d.get(i + 7).is_some_and(u8::is_ascii_digit) => sc.add_banner(i, "U-Boot boot loader", text_at(d, i, 60)),
            b'L' if rest.starts_with(b"Linux version ") && d.get(i + 14).is_some_and(u8::is_ascii_digit) => sc.add_banner(i, "Linux kernel", text_at(d, i, 60)),
            0x1F if rest.starts_with(&[0x1F, 0x8B, 0x08]) => gzip(&mut sc, i),
            // the two property bytes in common use: the default, and the one OpenWrt builds its kernels with
            0x5D | 0x6D if rest[1..].starts_with(&[0x00, 0x00]) => lzma(&mut sc, i),
            0xFD if rest.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]) => {
                sc.add(i, None, "XZ compressed data", String::new());
                sc.packed(Packing::Xz, i);
            }
            b'B' if rest.starts_with(b"BZh") && d.get(i + 3).is_some_and(|b| (b'1'..=b'9').contains(b)) && d.get(i + 4..i + 10) == Some(&[0x31, 0x41, 0x59, 0x26, 0x53, 0x59]) => {
                sc.add(i, None, "bzip2 compressed data", String::new())
            }
            0x28 if rest.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) && d.get(i + 4).is_some_and(|b| b & 0x08 == 0) => sc.add(i, None, "Zstandard compressed data", String::new()),
            0x04 if rest.starts_with(&[0x04, 0x22, 0x4D, 0x18]) && d.get(i + 4).is_some_and(|b| b >> 6 == 1) => sc.add(i, None, "LZ4 compressed data", String::new()),
            0xD0 if rest.starts_with(&[0xD0, 0x0D, 0xFE, 0xED]) => device_tree(&mut sc, i),
            b'_' if rest.starts_with(b"_FVH") && i >= 40 => uefi_volume(&mut sc, i - 40),
            0x5A if rest.starts_with(&[0x5A, 0xA5, 0xF0, 0x0F]) && (i == 0x10 || i == 0) => sc.add(0, None, "Intel flash descriptor", "start of a PC firmware image".into()),
            0x7F if rest.starts_with(b"\x7FELF") => elf(&mut sc, i),
            b'M' if rest.starts_with(b"MZ") => pe(&mut sc, i),
            b'H' if rest.starts_with(b"HDR0") => {
                if let Some(len) = le32(d, i + 4).filter(|&n| n > 28 && n as usize <= d.len() - i) {
                    sc.add(i, Some(u64::from(len)), "TRX firmware image", String::new());
                }
            }
            0x45 if rest.starts_with(&[0x45, 0x3D, 0xCD, 0x28]) && d.get(i + 16..i + 32) == Some(b"Compressed ROMFS") => {
                sc.add(i, le32(d, i + 4).map(u64::from), "CramFS file system", String::new())
            }
            b'-' if rest.starts_with(b"-rom1fs-") => sc.add(i, be32(d, i + 8).map(u64::from), "ROMFS file system", text_at(d, i + 16, 32)),
            b'-' if rest.starts_with(b"-----BEGIN ") => {
                let label = text_at(d, i + 11, 48);
                if let Some(end) = label.find("-----") {
                    sc.add(i, None, "PEM text block", label[..end].to_string());
                }
            }
            b'N' if rest.starts_with(b"NES\x1A") => {
                if let Some((len, detail)) = nes_game(rest) {
                    sc.add(i, Some(len), NES_GAME, detail);
                }
            }
            b'A' if rest.starts_with(b"ANDROID!") => sc.add(i, None, "Android boot image", String::new()),
            0x30 if rest.starts_with(b"070701") || rest.starts_with(b"070702") => {
                if let Some((_, count, len, damaged)) = crate::archive::measure(rest) {
                    sc.add(i, Some(len as u64), "cpio archive", archive_detail(count, damaged));
                    archive_end = i + len;
                }
            }
            b'u' if i >= 257 && rest.starts_with(b"ustar") => {
                let start = i - 257;
                if start >= archive_end {
                    if let Some((_, count, len, damaged)) = crate::archive::measure(&d[start..]) {
                        sc.add(start, Some(len as u64), "tar archive", archive_detail(count, damaged));
                        archive_end = start + len;
                    }
                }
            }
            b'E' if rest.starts_with(b"EFI PART") && le32(d, i + 8) == Some(0x0001_0000) => sc.add(i, None, "GPT partition table", String::new()),
            b'S' if rest.starts_with(b"SQLite format 3\0") => sc.add(i, None, "SQLite database", String::new()),
            b'P' if rest.starts_with(b"PK\x03\x04") && le16(d, i + 4).is_some_and(|v| v <= 63) => sc.add(i, None, "ZIP archive", String::new()),
            0x89 if rest.starts_with(b"\x89PNG\r\n\x1A\n") => sc.add(i, None, "PNG image", String::new()),
            0xFF if rest.starts_with(&[0xFF, 0xD8, 0xFF]) && (d.get(i + 6..i + 10) == Some(b"JFIF") || d.get(i + 6..i + 10) == Some(b"Exif")) => sc.add(i, None, "JPEG image", String::new()),
            b'G' if rest.starts_with(b"GIF89a") || rest.starts_with(b"GIF87a") => sc.add(i, None, "GIF image", String::new()),
            b'b' if i >= env_end && (rest.starts_with(b"bootcmd=") || rest.starts_with(b"bootargs=") || rest.starts_with(b"baudrate=")) => {
                env_end = uboot_env(&mut sc, i);
            }
            _ => {}
        }
    }
    sc.flush(&mut jffs2, JFFS2, "nodes", 2, 12);
    sc.flush(&mut ubi, UBI, "erase blocks", 1, 64);
    sc.out.sort_by_key(|r| r.offset);
    // A compressed file system is made of many small streams; listing each would bury it.
    let systems: Vec<std::ops::Range<usize>> = sc
        .out
        .iter()
        .filter(|r| matches!(r.kind, "SquashFS file system" | "CramFS file system" | JFFS2 | UBI))
        .filter_map(|r| r.len.map(|len| r.offset..r.offset + len))
        .collect();
    sc.out.retain(|r| !matches!(r.kind, ZLIB | "XZ compressed data" | "LZMA compressed data") || !systems.iter().any(|s| s.start < r.offset && r.offset < s.end));
    sc.out
}

/// File name ending that suits data with these contents.
pub fn extension_for(data: &[u8]) -> &'static str {
    match contents(data) {
        Some((_, ext)) => ext,
        None => "bin",
    }
}

/// What a piece of unpacked data holds, judged by how it starts, with a file name ending.
fn contents(d: &[u8]) -> Option<(String, &'static str)> {
    let known: [(&[u8], &str, &'static str); 9] = [
        (b"\x7FELF", "an ELF program", "elf"),
        (b"\x89PNG\r\n\x1A\n", "a PNG image", "png"),
        (b"\xFF\xD8\xFF", "a JPEG image", "jpg"),
        (b"GIF8", "a GIF image", "gif"),
        (b"PK\x03\x04", "a ZIP archive", "zip"),
        (b"hsqs", "a SquashFS file system", "squashfs"),
        (b"\x1F\x8B\x08", "gzip compressed data", "gz"),
        (b"\xD0\x0D\xFE\xED", "a device tree", "dtb"),
        (b"070701", "a cpio archive", "cpio"),
    ];
    if d.starts_with(b"NES\x1A") {
        return nes_game(d).map(|(_, detail)| (format!("a NES game, {detail}"), "nes"));
    }
    if let Some((_, what, ext)) = known.iter().find(|(magic, _, _)| d.starts_with(magic)) {
        return Some((what.to_string(), ext));
    }
    let head = &d[..d.len().min(512)];
    if head.len() >= 16 && head.iter().all(|&b| printable(b) || matches!(b, b'\n' | b'\r' | b'\t')) {
        return Some(("text".into(), "txt"));
    }
    None
}

// ---------------------------------------------------------------- formats

fn uimage(sc: &mut Scanner, i: usize) {
    let d = sc.d;
    let Some(head) = d.get(i..i + 64) else { return };
    let mut copy = head.to_vec();
    copy[4..8].fill(0);
    if be32(head, 4) != Some(crc32(&copy)) {
        return;
    }
    let size = be32(head, 12).unwrap_or(0);
    let arch = match head[29] {
        2 => "ARM".to_string(),
        5 => "MIPS".to_string(),
        7 => "PowerPC".to_string(),
        22 => "ARM64".to_string(),
        n => format!("architecture {n}"),
    };
    let kind = match head[30] {
        2 => "kernel",
        3 => "ramdisk",
        4 => "multi-file",
        5 => "firmware",
        6 => "script",
        7 => "file system",
        8 => "device tree",
        _ => "image",
    };
    let comp = match head[31] {
        0 => "not compressed",
        1 => "gzip",
        2 => "bzip2",
        3 => "LZMA",
        4 => "LZO",
        5 => "LZ4",
        6 => "Zstandard",
        _ => "unknown compression",
    };
    let name = text_at(head, 32, 32);
    let name = if name.is_empty() { String::new() } else { format!("\"{name}\", ") };
    sc.add(i, Some(64 + u64::from(size)), "U-Boot image", format!("{name}{arch} {kind}, {comp}"));
    match head[31] {
        1 => sc.packed(Packing::Gzip, i + 64),
        3 => sc.packed(Packing::Lzma, i + 64),
        _ => {}
    }
}

fn squashfs(sc: &mut Scanner, i: usize) {
    let d = sc.d;
    let (Some(block_size), Some(comp), Some(block_log), Some(major), Some(used)) = (le32(d, i + 12), le16(d, i + 20), le16(d, i + 22), le16(d, i + 28), le64(d, i + 40)) else { return };
    if major != 4 || !(12..=20).contains(&block_log) || block_size != 1 << block_log {
        return;
    }
    let comp = match comp {
        1 => "gzip",
        2 => "LZMA",
        3 => "LZO",
        4 => "XZ",
        5 => "LZ4",
        6 => "Zstandard",
        _ => "unknown compression",
    };
    sc.add(i, Some(used), "SquashFS file system", format!("version 4, {comp}, {} blocks", size_text(u64::from(block_size))));
}

/// A JFFS2 node header at `at`: returns its byte order when it looks valid.
fn jffs2_node(d: &[u8], at: usize) -> Option<&'static str> {
    let h = d.get(at..at + 8)?;
    let (kind, len, note) = match (h[0], h[1]) {
        (0x85, 0x19) => (u16::from_le_bytes([h[2], h[3]]), u32::from_le_bytes([h[4], h[5], h[6], h[7]]), "little-endian"),
        (0x19, 0x85) => (u16::from_be_bytes([h[2], h[3]]), u32::from_be_bytes([h[4], h[5], h[6], h[7]]), "big-endian"),
        _ => return None,
    };
    let known = matches!(kind, 0xE001 | 0xE002 | 0x2003 | 0x2004 | 0x2006 | 0xE008 | 0xE009);
    (known && (12..=0x10_0000).contains(&len)).then_some(note)
}

fn gzip(sc: &mut Scanner, i: usize) {
    let d = sc.d;
    let Some(h) = d.get(i..i + 10) else { return };
    let flags = h[3];
    if flags & 0xE0 != 0 || !matches!(h[8], 0 | 2 | 4) || !(h[9] <= 13 || h[9] == 255) {
        return;
    }
    // FNAME without FEXTRA: the original file name follows the header.
    let name = if flags & 0x0C == 0x08 { text_at(d, i + 10, 48) } else { String::new() };
    sc.add(i, None, "gzip compressed data", if name.is_empty() { String::new() } else { format!("original name \"{name}\"") });
    sc.packed(Packing::Gzip, i);
}

const ZLIB: &str = "zlib compressed data";
const NES_GAME: &str = "NES game";

/// A zlib stream is accepted only when it unpacks completely and its
/// checksum matches, as its two-byte start is far too common on its own.
/// Returns the offset just past the stream.
fn zlib(sc: &mut Scanner, i: usize) -> Option<usize> {
    let d = sc.d;
    if i >= 4 && &d[i - 4..i] == b"IDAT" {
        return None;
    }
    let got = crate::unpack::unzlib(&d[i..], 64 << 20).ok()?;
    if got.data.len() < 16 {
        return None;
    }
    let len = got.consumed?;
    let mut detail = format!("unpacks to {}", size_text(got.data.len() as u64));
    if let Some((what, _)) = contents(&got.data) {
        detail = format!("{detail}; holds {what}");
    }
    sc.add(i, Some(len as u64), ZLIB, detail);
    sc.packed(Packing::Zlib, i);
    Some(i + len)
}

/// Size and description of a NES game image, from its 16-byte header.
fn nes_game(d: &[u8]) -> Option<(u64, String)> {
    let h = d.get(..16)?;
    let (program, graphics) = (u64::from(h[4]), u64::from(h[5]));
    let newer = h[7] & 0x0C == 0x08;
    if &h[..4] != b"NES\x1A" || program == 0 || (!newer && h[12..16] != [0; 4]) {
        return None;
    }
    let trainer = if h[6] & 0x04 != 0 { 512 } else { 0 };
    let mapper = u32::from(h[6] >> 4) | u32::from(h[7] & 0xF0);
    let len = 16 + trainer + program * 16384 + graphics * 8192;
    Some((len, format!("{} KB program, {} KB graphics, mapper {mapper}", program * 16, graphics * 8)))
}

fn lzma(sc: &mut Scanner, i: usize) {
    let d = sc.d;
    let (Some(dict), Some(size)) = (le32(d, i + 1), le64(d, i + 5)) else { return };
    let dict_ok = dict.is_power_of_two() && (1 << 16..=1 << 27).contains(&dict);
    let size_ok = size == u64::MAX || (size > 0 && size < 1 << 30);
    if dict_ok && size_ok {
        let detail = if size == u64::MAX { String::new() } else { format!("unpacks to {}", size_text(size)) };
        sc.add(i, None, "LZMA compressed data", detail);
        sc.packed(Packing::Lzma, i);
    }
}

fn device_tree(sc: &mut Scanner, i: usize) {
    let d = sc.d;
    let (Some(total), Some(structs), Some(strings), Some(version), Some(compat)) = (be32(d, i + 4), be32(d, i + 8), be32(d, i + 12), be32(d, i + 20), be32(d, i + 24)) else { return };
    if (16..=17).contains(&version) && compat == 16 && total >= 40 && structs < total && strings < total {
        sc.add(i, Some(u64::from(total)), "Device tree", format!("version {version}"));
    }
}

fn uefi_volume(sc: &mut Scanner, start: usize) {
    let d = sc.d;
    let (Some(len), Some(header_len)) = (le64(d, start + 32), le16(d, start + 48)) else { return };
    let header_len = header_len as usize;
    if header_len < 56 || header_len % 2 != 0 || len < header_len as u64 {
        return;
    }
    let Some(header) = d.get(start..start + header_len) else { return };
    let sum = header.chunks_exact(2).fold(0u16, |s, w| s.wrapping_add(u16::from_le_bytes([w[0], w[1]])));
    if sum == 0 {
        sc.add(start, Some(len), "UEFI firmware volume", String::new());
    }
}

fn elf(sc: &mut Scanner, i: usize) {
    let d = sc.d;
    let Some(h) = d.get(i..i + 20) else { return };
    if !matches!(h[4], 1 | 2) || !matches!(h[5], 1 | 2) || h[6] != 1 {
        return;
    }
    let machine = if h[5] == 1 { u16::from_le_bytes([h[18], h[19]]) } else { u16::from_be_bytes([h[18], h[19]]) };
    let arch = match machine {
        3 => "x86".to_string(),
        8 => "MIPS".to_string(),
        20 => "PowerPC".to_string(),
        40 => "ARM".to_string(),
        62 => "x86-64".to_string(),
        183 => "ARM64".to_string(),
        243 => "RISC-V".to_string(),
        n => format!("machine {n}"),
    };
    sc.add(i, None, "ELF program", format!("{}-bit {}, {arch}", if h[4] == 1 { 32 } else { 64 }, if h[5] == 1 { "little-endian" } else { "big-endian" }));
}

fn pe(sc: &mut Scanner, i: usize) {
    let d = sc.d;
    let Some(next) = le32(d, i + 0x3C).filter(|&n| (0x40..0x1000).contains(&n)) else { return };
    if d.get(i + next as usize..i + next as usize + 4) == Some(b"PE\0\0") {
        sc.add(i, None, "PE program", "Windows or UEFI executable".into());
    }
}

/// Sizes a U-Boot environment area commonly has.
const ENV_SIZES: [usize; 7] = [0x1000, 0x2000, 0x4000, 0x8000, 0x1_0000, 0x2_0000, 0x4_0000];

/// A U-Boot environment found through one of its variables at `hit`.
/// Returns the offset where the environment ends.
fn uboot_env(sc: &mut Scanner, hit: usize) -> usize {
    let d = sc.d;
    let entry_ok = |from: usize, to: usize| to > from && d[from..to].iter().all(|&b| printable(b)) && d[from..to].contains(&b'=');
    // Walk back over earlier `name=value` entries, each ended by a zero byte.
    let mut start = hit;
    while start >= 2 && d[start - 1] == 0 {
        let end = start - 1;
        let mut from = end;
        while from > 0 && printable(d[from - 1]) {
            from -= 1;
        }
        if !entry_ok(from, end) {
            break;
        }
        start = from;
    }
    // Walk forward to the double zero that ends the list.
    let mut end = hit;
    let mut count = 0;
    loop {
        let Some(len) = d[end..].iter().position(|&b| b == 0) else { break };
        if !entry_ok(end, end + len) {
            break;
        }
        count += 1;
        end += len + 1;
        if d.get(end) == Some(&0) {
            break;
        }
    }
    if count < 2 {
        return hit + 1;
    }
    // The checksum sits just before the first entry; its bytes may look like
    // text, so a few later starting points are tried as well.
    for first in start..=(start + 5).min(hit) {
        for header in [4usize, 5] {
            let Some(base) = first.checked_sub(header) else { continue };
            for size in ENV_SIZES {
                let Some(body) = d.get(first..base + size) else { continue };
                if body.len() < end - first {
                    continue;
                }
                let sum = crc32(body);
                if le32(d, base) == Some(sum) || be32(d, base) == Some(sum) {
                    sc.add(base, Some(size as u64), "U-Boot environment", format!("{count} or more variables, checksum valid"));
                    return base + size;
                }
            }
        }
    }
    sc.add(start, Some((end - start) as u64), "U-Boot environment", format!("about {count} variables, checksum not confirmed"));
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(d: &mut [u8], at: usize, bytes: &[u8]) {
        d[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn kinds(d: &[u8]) -> Vec<(usize, &'static str)> {
        scan(d).into_iter().map(|r| (r.offset, r.kind)).collect()
    }

    /// Bytes that look random, from a fixed seed.
    fn noise(n: usize) -> Vec<u8> {
        let mut x = 0x2545_F491u32;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn entropy_separates_empty_text_and_random() {
        let mut d = vec![0xFFu8; 4096];
        d.extend(b"the quick brown fox ".iter().cycle().take(4096));
        d.extend(noise(4096));
        d.extend(vec![0u8; 4096]);
        let map = analyse(&d);
        assert_eq!(map.block_size, 256);
        let class = |i: usize| map.class_of(&map.blocks[i * 16]);
        assert_eq!([class(0), class(1), class(2), class(3)], [Class::Empty, Class::CodeOrData, Class::Dense, Class::Empty]);
        assert_eq!(map.blocks[0].entropy, 0.0);
        let shares = map.shares();
        assert!((shares[0] - 0.5).abs() < 0.01 && (shares[3] - 0.25).abs() < 0.01, "{shares:?}");
        assert!((shares.iter().sum::<f32>() - 1.0).abs() < 0.001);
    }

    #[test]
    fn large_dumps_use_about_a_thousand_blocks() {
        let map = analyse(&vec![0xFFu8; (8 << 20) + 5]);
        assert_eq!(map.block_size, 8193);
        assert_eq!(map.blocks.len(), 1024);
        assert_eq!(map.shares()[0], 1.0);
        assert!(analyse(&[]).blocks.is_empty());
    }

    #[test]
    fn uimage_needs_a_valid_header_checksum() {
        let mut head = [0u8; 64];
        place(&mut head, 0, &[0x27, 0x05, 0x19, 0x56]);
        place(&mut head, 12, &0x1000u32.to_be_bytes());
        place(&mut head, 28, &[5, 5, 2, 3]); // Linux, MIPS, kernel, LZMA
        place(&mut head, 32, b"OpenWrt kernel");
        let sum = crc32(&head);
        place(&mut head, 4, &sum.to_be_bytes());
        let mut d = vec![0xFFu8; 0x3000];
        place(&mut d, 0x100, &head);
        let found = scan(&d);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].offset, found[0].len, found[0].kind), (0x100, Some(0x1040), "U-Boot image"));
        assert_eq!(found[0].detail, "\"OpenWrt kernel\", MIPS kernel, LZMA");
        assert_eq!(found[0].unpack, Some((Packing::Lzma, 0x140)));
        // a damaged header is not reported
        d[0x100 + 20] ^= 1;
        assert!(scan(&d).is_empty());
    }

    #[test]
    fn packed_data_found_by_the_scan_can_be_unpacked() {
        use crate::unpack::{samples, unpack};
        let gz = samples::hex(samples::GZIP_HELLO);
        let lz = samples::hex(samples::LZMA_HELLO_MARKER);
        // a boot image whose payload is LZMA, and a loose gzip stream further on
        let mut head = [0u8; 64];
        place(&mut head, 0, &[0x27, 0x05, 0x19, 0x56]);
        place(&mut head, 12, &(lz.len() as u32).to_be_bytes());
        place(&mut head, 28, &[5, 2, 2, 3]);
        let sum = crc32(&head);
        place(&mut head, 4, &sum.to_be_bytes());
        let mut d = vec![0xFFu8; 0x1000];
        place(&mut d, 0x200, &head);
        place(&mut d, 0x240, &lz);
        place(&mut d, 0x800, &gz);
        let found = scan(&d);
        let unpacked: Vec<Vec<u8>> = found.iter().filter_map(|r| r.unpack).map(|(packing, at)| unpack(packing, &d[at..]).unwrap().data).collect();
        // the boot image and the LZMA stream inside it both lead to the same payload
        assert_eq!(found.iter().map(|r| (r.offset, r.kind)).collect::<Vec<_>>(), [(0x200, "U-Boot image"), (0x240, "LZMA compressed data"), (0x800, "gzip compressed data")]);
        assert_eq!(unpacked, vec![samples::TEXT.to_vec(); 3]);
        assert_eq!(found[0].extent(found[1].offset), 0x200..0x240 + lz.len());
    }

    #[test]
    fn squashfs_reports_size_and_flags_truncation() {
        let mut d = vec![0xFFu8; 0x2000];
        place(&mut d, 0x400, b"hsqs");
        place(&mut d, 0x400 + 12, &0x2_0000u32.to_le_bytes());
        place(&mut d, 0x400 + 20, &4u16.to_le_bytes()); // XZ
        place(&mut d, 0x400 + 22, &17u16.to_le_bytes());
        place(&mut d, 0x400 + 28, &4u16.to_le_bytes());
        place(&mut d, 0x400 + 40, &0x800u64.to_le_bytes());
        let found = scan(&d);
        assert_eq!((found[0].offset, found[0].len, found[0].kind), (0x400, Some(0x800), "SquashFS file system"));
        assert_eq!(found[0].detail, "version 4, XZ, 128.0 KB blocks");
        place(&mut d, 0x400 + 40, &0x10_0000u64.to_le_bytes());
        let found = scan(&d);
        assert_eq!(found[0].len, Some(0x2000 - 0x400));
        assert!(found[0].detail.ends_with("runs past the end of the dump"));
    }

    #[test]
    fn piecewise_file_systems_are_reported_as_one_run() {
        let mut d = vec![0xFFu8; 0x4_0000];
        for n in 0..10 {
            place(&mut d, 0x1_0000 + n * 0x100, &[0x85, 0x19, 0x02, 0xE0, 0x44, 0, 0, 0]);
        }
        place(&mut d, 0x3_0001, &[0x85, 0x19, 0x02, 0xE0, 0x44, 0, 0, 0]); // not aligned: ignored
        for n in 0..3 {
            place(&mut d, 0x2_0000 + n * 0x1000, b"UBI#\x01\0\0\0");
        }
        let found = scan(&d);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!((found[0].offset, found[0].kind, found[0].detail.as_str()), (0x1_0000, JFFS2, "10 nodes, little-endian"));
        assert_eq!((found[1].offset, found[1].kind, found[1].detail.as_str()), (0x2_0000, UBI, "3 erase blocks"));
    }

    #[test]
    fn uboot_environment_with_valid_checksum_is_located() {
        let vars = b"baudrate=115200\0bootcmd=bootm 0x9f020000\0bootargs=console=ttyS0,115200\0\0";
        let mut env = vec![0u8; 0x1000];
        place(&mut env, 4, vars);
        let sum = crc32(&env[4..]);
        place(&mut env, 0, &sum.to_le_bytes());
        let mut d = vec![0xFFu8; 0x8000];
        place(&mut d, 0x2000, &env);
        let found = scan(&d);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].offset, found[0].len, found[0].kind), (0x2000, Some(0x1000), "U-Boot environment"));
        assert!(found[0].detail.ends_with("checksum valid"));
        // with a wrong checksum it is still listed, but says so
        d[0x2000] ^= 0xFF;
        let found = scan(&d);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].detail.ends_with("checksum not confirmed"));
    }

    #[test]
    fn assorted_formats_are_found_at_their_offsets() {
        let mut d = vec![0u8; 0x1000];
        place(&mut d, 0x010, &[0x1F, 0x8B, 0x08, 0x08, 0, 0, 0, 0, 0x02, 0x03]);
        place(&mut d, 0x01A, b"rootfs.cpio\0");
        place(&mut d, 0x100, &[0x5D, 0x00, 0x00, 0x80, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        place(&mut d, 0x200, &[0xFD, b'7', b'z', b'X', b'Z', 0x00]);
        place(&mut d, 0x300, &[0xD0, 0x0D, 0xFE, 0xED]);
        place(&mut d, 0x304, &0x200u32.to_be_bytes());
        place(&mut d, 0x308, &0x38u32.to_be_bytes());
        place(&mut d, 0x30C, &0x180u32.to_be_bytes());
        place(&mut d, 0x314, &17u32.to_be_bytes());
        place(&mut d, 0x318, &16u32.to_be_bytes());
        place(&mut d, 0x600, b"-----BEGIN RSA PRIVATE KEY-----\n");
        place(&mut d, 0x700, b"U-Boot 2018.03 (Jan 01 2020)\0");
        place(&mut d, 0x800, b"\x7FELF\x01\x01\x01");
        place(&mut d, 0x812, &40u16.to_le_bytes());
        assert_eq!(
            kinds(&d),
            [
                (0x010, "gzip compressed data"),
                (0x100, "LZMA compressed data"),
                (0x200, "XZ compressed data"),
                (0x300, "Device tree"),
                (0x600, "PEM text block"),
                (0x700, "U-Boot boot loader"),
                (0x800, "ELF program"),
            ]
        );
        let found = scan(&d);
        assert_eq!(found[0].detail, "original name \"rootfs.cpio\"");
        assert_eq!(found[3].len, Some(0x200));
        assert_eq!(found[0].unpack, Some((Packing::Gzip, 0x010)));
        assert_eq!(found[1].unpack, Some((Packing::Lzma, 0x100)));
        assert_eq!(found[2].unpack, Some((Packing::Xz, 0x200)));
        // a region without a stated length is saved up to the next one
        assert_eq!(found[0].extent(found[1].offset), 0x010..0x100);
        assert_eq!(found[3].extent(found[4].offset), 0x300..0x500);
        assert_eq!((found[0].slug(), found[5].slug()), ("gzip-compressed-data".to_string(), "u-boot-boot-loader".to_string()));
        assert_eq!(found[4].detail, "RSA PRIVATE KEY");
        assert_eq!(found[6].detail, "32-bit little-endian, ARM");
    }

    #[test]
    fn zlib_streams_are_found_checked_and_described() {
        use crate::unpack::{samples, unpack};
        let stream = samples::hex(samples::ZLIB_HELLO);
        // a stored-block stream holding a small game image: 16-byte header, 16 KB program, 8 KB graphics
        let mut game = b"NES\x1A\x01\x01\x10\x00".to_vec();
        game.resize(16, 0);
        game.resize(16 + 16384 + 8192, 0x5A);
        let mut packed = vec![0x78, 0x01, 0x01];
        packed.extend((game.len() as u16).to_le_bytes());
        packed.extend((!(game.len() as u16)).to_le_bytes());
        packed.extend(&game);
        packed.extend(crate::codec::adler32(&game).to_be_bytes());

        let mut d = noise(0x10000);
        place(&mut d, 0x100, &stream);
        place(&mut d, 0x200, &stream[..stream.len() - 1]); // damaged: last checksum byte differs
        d[0x200 + stream.len() - 1] = !stream[stream.len() - 1];
        place(&mut d, 0x1000, &packed);
        let found = scan(&d);
        assert_eq!(kinds(&d), vec![(0x100, ZLIB), (0x1000, ZLIB)], "{found:?}");
        assert_eq!((found[0].len, found[0].unpack), (Some(stream.len()), Some((Packing::Zlib, 0x100))));
        assert_eq!(found[0].detail, "unpacks to 24 bytes; holds text");
        assert_eq!(found[1].len, Some(packed.len()));
        assert_eq!(found[1].detail, "unpacks to 24.0 KB; holds a NES game, 16 KB program, 8 KB graphics, mapper 1");
        let out = unpack(Packing::Zlib, &d[0x1000..]).unwrap().data;
        assert_eq!((out == game, extension_for(&out)), (true, "nes"));
        // the same game stored unpacked is found by its header
        let mut raw = vec![0xFFu8; 0x8000];
        raw.extend(&game);
        assert_eq!(kinds(&raw), vec![(0x8000, NES_GAME)]);
        assert_eq!(scan(&raw)[0].len, Some(game.len()));
    }

    #[test]
    fn empty_and_random_dumps_give_no_false_matches() {
        assert!(scan(&vec![0xFFu8; 1 << 16]).is_empty());
        assert!(scan(&vec![0u8; 1 << 16]).is_empty());
        let found = scan(&noise(4 << 20));
        assert!(found.is_empty(), "{found:?}");
    }
}
