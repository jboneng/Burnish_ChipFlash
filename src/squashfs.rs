//! Reading a SquashFS file system (version 4, the one in use since 2009):
//! the list of files in it and the contents of each.
//!
//! The image is a superblock, the packed data of the files, and then the
//! tables that describe them: inodes, directories and the fragments that
//! hold the tails of small files. Tables are kept in "metadata blocks" of
//! up to 8 KB, each packed on its own.

use crate::archive::{Entry, EntryKind};
use crate::unpack;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The size of an unpacked metadata block.
const META: usize = 8192;
/// Guard against a damaged image claiming a huge number of files.
const MAX_ENTRIES: usize = 200_000;
/// Directories deeper than this are taken as a sign of damage.
const MAX_DEPTH: usize = 64;
const NO_FRAGMENT: u32 = 0xFFFF_FFFF;
const DAMAGED: &str = "the file system's tables are damaged";

fn le16(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(at..at + 2)?.try_into().ok()?))
}

fn le32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

fn le64(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(at..at + 8)?.try_into().ok()?))
}

/// True when `d` begins with the superblock of a version 4 file system.
pub fn identify(d: &[u8]) -> bool {
    d.len() >= 96 && d.starts_with(b"hsqs") && le16(d, 28) == Some(4) && le16(d, 22).is_some_and(|log| (12..=20).contains(&log)) && le32(d, 12) == le16(d, 22).map(|log| 1 << log)
}

/// What is needed to read files out of an image, kept between calls.
#[derive(Clone, Debug)]
pub struct Image {
    compressor: u16,
    block_size: usize,
    fragments: u32,
    inode_table: u64,
    dir_table: u64,
    fragment_table: u64,
    /// Unpacked metadata blocks by where they start, each with where the next one starts.
    meta: RefCell<HashMap<u64, Arc<(Vec<u8>, u64)>>>,
    /// The fragment block read last: small files that share one are usually read in a row.
    fragment: RefCell<Option<(u64, Arc<Vec<u8>>)>>,
}

/// One inode, as far as this reader needs it.
struct Inode {
    kind: u16,
    mode: u32,
    /// Directory: where its list of names is, and how long.
    dir_block: u32,
    dir_offset: u16,
    dir_size: u32,
    /// File: where its blocks begin, its size, its fragment and its block sizes.
    start: u64,
    size: u64,
    fragment: u32,
    fragment_offset: u32,
    blocks: Vec<u32>,
    /// Link: where it points.
    target: Vec<u8>,
}

/// Reads through consecutive metadata blocks as if they were one stream.
struct Cursor<'a> {
    image: &'a Image,
    d: &'a [u8],
    block: Arc<(Vec<u8>, u64)>,
    offset: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            if self.offset >= self.block.0.len() {
                self.block = self.image.meta_block(self.d, self.block.1)?;
                self.offset = 0;
                if self.block.0.is_empty() {
                    return Err(DAMAGED.into());
                }
            }
            let part = (n - out.len()).min(self.block.0.len() - self.offset);
            out.extend_from_slice(&self.block.0[self.offset..self.offset + part]);
            self.offset += part;
        }
        Ok(out)
    }

    fn u16(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from(self.u32()?) | u64::from(self.u32()?) << 32)
    }
}

impl Image {
    fn unpack(&self, data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
        match self.compressor {
            1 => unpack::unzlib(data, max_out).map(|u| u.data),
            2 => unpack::lzma_alone(data, max_out).map(|u| u.data),
            3 => unpack::lzo1x(data, max_out),
            4 => unpack::unxz(data, max_out).map(|u| u.data),
            5 => unpack::lz4_block(data, max_out),
            6 => Err("the file system is packed with Zstandard, which this program cannot unpack".into()),
            other => Err(format!("the file system is packed with an unknown method ({other})")),
        }
    }

    /// The unpacked metadata block that starts at `at`.
    fn meta_block(&self, d: &[u8], at: u64) -> Result<Arc<(Vec<u8>, u64)>, String> {
        if let Some(hit) = self.meta.borrow().get(&at) {
            return Ok(hit.clone());
        }
        let start = usize::try_from(at).map_err(|_| DAMAGED)?;
        let header = le16(d, start).ok_or("a table of the file system lies past the end of the data")?;
        let size = usize::from(header & 0x7FFF);
        let body = d.get(start + 2..start + 2 + size).ok_or("a table of the file system lies past the end of the data")?;
        let data = if header & 0x8000 != 0 { body.to_vec() } else { self.unpack(body, META)? };
        let block = Arc::new((data, at + 2 + size as u64));
        self.meta.borrow_mut().insert(at, block.clone());
        Ok(block)
    }

    fn cursor<'a>(&'a self, d: &'a [u8], block: u64, offset: usize) -> Result<Cursor<'a>, String> {
        let first = self.meta_block(d, block)?;
        if offset > first.0.len() {
            return Err(DAMAGED.into());
        }
        Ok(Cursor { image: self, d, block: first, offset })
    }

    /// Read the inode a reference points to. The list of block sizes is only
    /// read when `with_blocks` is set: listing a directory does not need it.
    fn inode(&self, d: &[u8], reference: u64, with_blocks: bool) -> Result<Inode, String> {
        let mut c = self.cursor(d, self.inode_table + (reference >> 16), (reference & 0xFFFF) as usize)?;
        let kind = c.u16()?;
        let mode = u32::from(c.u16()?);
        c.take(12)?; // owner, group, time, number
        let mut inode = Inode { kind, mode, dir_block: 0, dir_offset: 0, dir_size: 0, start: 0, size: 0, fragment: NO_FRAGMENT, fragment_offset: 0, blocks: Vec::new(), target: Vec::new() };
        match kind {
            1 => {
                inode.dir_block = c.u32()?;
                c.u32()?;
                inode.dir_size = u32::from(c.u16()?);
                inode.dir_offset = c.u16()?;
            }
            8 => {
                c.u32()?;
                inode.dir_size = c.u32()?;
                inode.dir_block = c.u32()?;
                c.u32()?;
                c.u16()?;
                inode.dir_offset = c.u16()?;
            }
            2 | 9 => {
                if kind == 2 {
                    inode.start = u64::from(c.u32()?);
                    inode.fragment = c.u32()?;
                    inode.fragment_offset = c.u32()?;
                    inode.size = u64::from(c.u32()?);
                } else {
                    inode.start = c.u64()?;
                    inode.size = c.u64()?;
                    c.take(12)?; // sparse bytes, link count
                    inode.fragment = c.u32()?;
                    inode.fragment_offset = c.u32()?;
                    c.u32()?;
                }
                if with_blocks {
                    if inode.size > unpack::MAX_OUTPUT as u64 {
                        return Err("the file is larger than this program unpacks".into());
                    }
                    let whole = inode.size / self.block_size as u64;
                    let count = if inode.fragment == NO_FRAGMENT { inode.size.div_ceil(self.block_size as u64) } else { whole };
                    for _ in 0..count {
                        inode.blocks.push(c.u32()?);
                    }
                }
            }
            3 | 10 => {
                c.u32()?;
                let len = c.u32()? as usize;
                if len > 65535 {
                    return Err(DAMAGED.into());
                }
                inode.size = len as u64;
                inode.target = c.take(len)?;
            }
            4..=7 | 11..=14 => {}
            _ => return Err(DAMAGED.into()),
        }
        Ok(inode)
    }

    /// The names in a directory, each with the reference of its inode.
    fn names(&self, d: &[u8], dir: &Inode) -> Result<Vec<(String, u64)>, String> {
        let mut out = Vec::new();
        if dir.dir_size <= 3 {
            return Ok(out);
        }
        let mut left = dir.dir_size as usize - 3;
        let mut c = self.cursor(d, self.dir_table + u64::from(dir.dir_block), usize::from(dir.dir_offset))?;
        while left >= 12 {
            let count = c.u32()? as usize + 1;
            let start = u64::from(c.u32()?);
            c.u32()?;
            left -= 12;
            if count > 256 {
                return Err(DAMAGED.into());
            }
            for _ in 0..count {
                let offset = u64::from(c.u16()?);
                c.take(4)?; // inode number difference, type
                let len = usize::from(c.u16()?) + 1;
                let name = String::from_utf8_lossy(&c.take(len)?).to_string();
                left = left.checked_sub(8 + len).ok_or(DAMAGED)?;
                out.push((name, start << 16 | offset));
            }
        }
        Ok(out)
    }

    /// The unpacked fragment block with this number.
    fn fragment_block(&self, d: &[u8], index: u32) -> Result<Arc<Vec<u8>>, String> {
        if index >= self.fragments {
            return Err(DAMAGED.into());
        }
        let pointer_at = usize::try_from(self.fragment_table).map_err(|_| DAMAGED)? + (index as usize / 512) * 8;
        let pointer = le64(d, pointer_at).ok_or("the fragment table lies past the end of the data")?;
        let mut c = self.cursor(d, pointer, (index as usize % 512) * 16)?;
        let start = c.u64()?;
        let size = c.u32()?;
        if let Some((at, block)) = &*self.fragment.borrow() {
            if *at == start {
                return Ok(block.clone());
            }
        }
        let stored = (size & 0x00FF_FFFF) as usize;
        let at = usize::try_from(start).map_err(|_| DAMAGED)?;
        let raw = d.get(at..at + stored).ok_or("part of the file lies past the end of the data")?;
        let block = Arc::new(if size & 0x0100_0000 != 0 { raw.to_vec() } else { self.unpack(raw, self.block_size)? });
        *self.fragment.borrow_mut() = Some((start, block.clone()));
        Ok(block)
    }

    /// The contents of the file (or the target of the link) behind `entry`.
    pub fn read(&self, d: &[u8], entry: &Entry) -> Result<Vec<u8>, String> {
        let inode = self.inode(d, entry.key, true)?;
        match inode.kind {
            3 | 10 => return Ok(inode.target),
            2 | 9 => {}
            _ => return Err("that entry is not a file".into()),
        }
        let size = inode.size as usize;
        let mut out = Vec::with_capacity(size.min(1 << 26));
        let mut pos = usize::try_from(inode.start).map_err(|_| DAMAGED)?;
        for &block in &inode.blocks {
            let want = self.block_size.min(size - out.len());
            let stored = (block & 0x00FF_FFFF) as usize;
            if stored == 0 {
                // a hole: a block of zeros that takes no room
                out.resize(out.len() + want, 0);
                continue;
            }
            let raw = d.get(pos..pos + stored).ok_or("part of the file lies past the end of the data")?;
            pos += stored;
            if block & 0x0100_0000 != 0 {
                out.extend_from_slice(raw.get(..want).ok_or(DAMAGED)?);
            } else {
                let data = self.unpack(raw, self.block_size)?;
                out.extend_from_slice(data.get(..want).ok_or(DAMAGED)?);
            }
        }
        if out.len() < size {
            if inode.fragment == NO_FRAGMENT {
                return Err(DAMAGED.into());
            }
            let block = self.fragment_block(d, inode.fragment)?;
            let from = inode.fragment_offset as usize;
            out.extend_from_slice(block.get(from..from + (size - out.len())).ok_or(DAMAGED)?);
        }
        Ok(out)
    }
}

/// What listing an image gave: the entries, what is needed to read them,
/// how many bytes the image spans, and what went wrong on the way, if anything.
pub type Listed = (Vec<Entry>, Image, usize, Option<String>);

/// List every file and directory in the image that starts at the beginning of `d`.
pub fn list(d: &[u8]) -> Result<Listed, String> {
    if !d.starts_with(b"hsqs") && !d.starts_with(b"sqsh") {
        return Err("this is not a SquashFS file system".into());
    }
    if d.starts_with(b"sqsh") {
        return Err("this SquashFS file system is in the old big-endian layout, which is not supported".into());
    }
    let field = |v: Option<u64>| v.ok_or("the SquashFS header is cut short");
    let major = field(le16(d, 28).map(u64::from))?;
    if major != 4 {
        return Err(format!("this is SquashFS version {major}; only version 4 is supported"));
    }
    let block_size = field(le32(d, 12).map(u64::from))? as usize;
    if !(4096..=1 << 20).contains(&block_size) {
        return Err("the SquashFS header is damaged".into());
    }
    let image = Image {
        compressor: field(le16(d, 20).map(u64::from))? as u16,
        block_size,
        fragments: field(le32(d, 16).map(u64::from))? as u32,
        inode_table: field(le64(d, 64))?,
        dir_table: field(le64(d, 72))?,
        fragment_table: field(le64(d, 80))?,
        meta: RefCell::new(HashMap::new()),
        fragment: RefCell::new(None),
    };
    let root = field(le64(d, 32))?;
    let used = field(le64(d, 40))?;
    let mut problem = (used > d.len() as u64).then(|| format!("the file system is cut off: it says it is {used} bytes long, but only {} are here", d.len()));

    let mut entries: Vec<Entry> = Vec::new();
    let mut seen: HashSet<u64> = HashSet::new();
    // (path of the directory, its inode reference, depth)
    let mut pending: Vec<(String, u64, usize)> = vec![(String::new(), root, 0)];
    let root_inode = image.inode(d, root, false).map_err(|e| if used > d.len() as u64 { format!("the file system is cut off before its tables ({e})") } else { e })?;
    if !matches!(root_inode.kind, 1 | 8) {
        return Err(DAMAGED.into());
    }
    while let Some((path, reference, depth)) = pending.pop() {
        if !seen.insert(reference) || depth > MAX_DEPTH {
            continue;
        }
        let names = match image.inode(d, reference, false).and_then(|dir| image.names(d, &dir)) {
            Ok(names) => names,
            Err(e) => {
                problem.get_or_insert(format!("the directory \"{path}\" could not be read: {e}"));
                continue;
            }
        };
        // subdirectories are listed right after their parent's own entries
        let mut below = Vec::new();
        for (name, child) in names {
            let full = if path.is_empty() { name } else { format!("{path}/{name}") };
            let inode = match image.inode(d, child, false) {
                Ok(inode) => inode,
                Err(e) => {
                    problem.get_or_insert(format!("\"{full}\" could not be read: {e}"));
                    continue;
                }
            };
            let kind = match inode.kind {
                1 | 8 => EntryKind::Dir,
                2 | 9 => EntryKind::File,
                3 | 10 => EntryKind::Link,
                _ => EntryKind::Other,
            };
            if kind == EntryKind::Dir {
                below.push((full.clone(), child, depth + 1));
            }
            // a small file lives wholly in a fragment it shares with others: it has no place of its own
            let own_blocks = inode.fragment == NO_FRAGMENT || inode.size >= image.block_size as u64;
            let data = if kind == EntryKind::File && own_blocks { usize::try_from(inode.start).unwrap_or(0) } else { 0 };
            entries.push(Entry { name: full, data, size: inode.size as usize, kind, mode: inode.mode & 0o7777, key: child });
            if entries.len() > MAX_ENTRIES {
                problem.get_or_insert("the file system lists more files than can be held".into());
                pending.clear();
                below.clear();
                break;
            }
        }
        pending.extend(below.into_iter().rev());
    }
    if let (true, Some(problem)) = (entries.is_empty(), &problem) {
        return Err(problem.clone());
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((entries, image, (used as usize).min(d.len()), problem))
}
