//! Reading a JFFS2 file system: the list of files in it and the contents of
//! each.
//!
//! JFFS2 is a log. The flash holds a long run of small records ("nodes"),
//! each either a name in a directory or a piece of a file, and each with a
//! version number. Nothing is changed in place: a newer node replaces an
//! older one. Reading a file means gathering its nodes and applying them
//! oldest first.

use crate::archive::{Entry, EntryKind};
use crate::codec::crc32_update;
use crate::unpack;
use std::collections::{HashMap, HashSet};

const DIRENT: u16 = 0xE001;
const INODE: u16 = 0xE002;
/// Bytes of a directory-entry node before the name.
const DIRENT_HEAD: usize = 40;
/// Bytes of a file node before its data.
const INODE_HEAD: usize = 68;
/// The root directory's number.
const ROOT: u32 = 1;
/// This much data that is neither a node nor erased flash ends the file system.
const MAX_JUNK: usize = 64 * 1024;
const MAX_ENTRIES: usize = 200_000;
const MAX_DEPTH: usize = 64;

/// The byte order of the file system, told from its first node.
fn byte_order(d: &[u8]) -> Option<bool> {
    match d.get(..2)? {
        [0x85, 0x19] => Some(false),
        [0x19, 0x85] => Some(true),
        _ => None,
    }
}

struct Fields<'a> {
    d: &'a [u8],
    big_endian: bool,
}

impl Fields<'_> {
    fn u16(&self, at: usize) -> u16 {
        let b = [self.d[at], self.d[at + 1]];
        if self.big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        }
    }

    fn u32(&self, at: usize) -> u32 {
        let b = [self.d[at], self.d[at + 1], self.d[at + 2], self.d[at + 3]];
        if self.big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        }
    }

    /// The type and whole length of the node at `at`, when its header is sound.
    fn node(&self, at: usize) -> Option<(u16, usize)> {
        let head = self.d.get(at..at + 12)?;
        if byte_order(head) != Some(self.big_endian) || crc32_update(0, &head[..8]) != self.u32(at + 8) {
            return None;
        }
        let len = self.u32(at + 4) as usize;
        (len >= 12 && len <= self.d.len() - at).then_some((self.u16(at + 2), len))
    }
}

/// True when `d` begins with a sound JFFS2 node.
pub fn identify(d: &[u8]) -> bool {
    byte_order(d).is_some_and(|big_endian| Fields { d, big_endian }.node(0).is_some())
}

/// What is needed to read files out of an image, kept between calls.
#[derive(Clone, Debug)]
pub struct Image {
    big_endian: bool,
    /// For each file number, where its nodes are, oldest version first.
    nodes: HashMap<u32, Vec<usize>>,
}

/// Undo JFFS2's own simple packing, which codes each byte with how many of
/// the bytes that followed its last appearance repeat here.
fn rtime(data: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let mut last = [0usize; 256];
    let mut out: Vec<u8> = Vec::with_capacity(size);
    let mut pos = 0;
    while out.len() < size {
        let (Some(&value), Some(&repeat)) = (data.get(pos), data.get(pos + 1)) else { return Err("the packed data of the file is cut short".into()) };
        pos += 2;
        out.push(value);
        let mut from = last[usize::from(value)];
        last[usize::from(value)] = out.len();
        for _ in 0..repeat {
            if out.len() >= size {
                break;
            }
            let byte = out[from];
            out.push(byte);
            from += 1;
        }
    }
    Ok(out)
}

fn unpack_data(method: u8, data: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let out = match method {
        0 => data.to_vec(),
        1 => vec![0; size],
        2 => rtime(data, size)?,
        6 => {
            // usually a zlib stream; some writers leave the two header bytes off
            let body = if data.len() >= 2 && unpack::zlib_header(data[0], data[1]) { &data[2..] } else { data };
            crate::codec::inflate_limited(body, size)?.0
        }
        7 => unpack::lzo1x(data, size)?,
        8 => unpack::lzma_raw(data, 0, size)?,
        3 | 5 => return Err("the file is packed with JFFS2's \"rubin\" method, which this program cannot unpack".into()),
        other => return Err(format!("the file is packed with an unknown method ({other})")),
    };
    if out.len() != size {
        return Err("a piece of the file did not unpack to the size it should have".into());
    }
    Ok(out)
}

impl Image {
    /// The contents of the file (or the target of the link) behind `entry`.
    pub fn read(&self, d: &[u8], entry: &Entry) -> Result<Vec<u8>, String> {
        let f = Fields { d, big_endian: self.big_endian };
        let nodes = self.nodes.get(&(entry.key as u32)).ok_or("the file has no data in this file system")?;
        let mut out: Vec<u8> = Vec::new();
        for &at in nodes {
            // each node says how long the file was when it was written
            let file_size = f.u32(at + 28) as usize;
            if file_size > unpack::MAX_OUTPUT {
                return Err("the file is larger than this program unpacks".into());
            }
            let (offset, stored, size) = (f.u32(at + 44) as usize, f.u32(at + 48) as usize, f.u32(at + 52) as usize);
            out.resize(file_size, 0);
            if size == 0 {
                continue;
            }
            let packed = d.get(at + INODE_HEAD..at + INODE_HEAD + stored).ok_or("part of the file lies past the end of the data")?;
            let piece = unpack_data(d[at + 56], packed, size)?;
            let end = offset.checked_add(size).filter(|&e| e <= unpack::MAX_OUTPUT).ok_or("the file is larger than this program unpacks")?;
            if end > out.len() {
                out.resize(end, 0);
            }
            out[offset..end].copy_from_slice(&piece);
        }
        Ok(out)
    }
}

/// What listing an image gave: the entries, what is needed to read them,
/// how many bytes the image spans, and what went wrong on the way, if anything.
pub type Listed = (Vec<Entry>, Image, usize, Option<String>);

/// List every file and directory in the file system that starts at the beginning of `d`.
pub fn list(d: &[u8]) -> Result<Listed, String> {
    let big_endian = byte_order(d).ok_or("this is not a JFFS2 file system")?;
    let f = Fields { d, big_endian };
    // (directory, name) -> (version, file number, type); the newest version of a name wins
    let mut names: HashMap<(u32, Vec<u8>), (u32, u32, u8)> = HashMap::new();
    // file number -> (version, where) of each of its nodes
    let mut pieces: HashMap<u32, Vec<(u32, usize)>> = HashMap::new();
    let (mut pos, mut end, mut junk, mut bad) = (0usize, 0usize, 0usize, 0usize);
    while pos + 12 <= d.len() && junk <= MAX_JUNK {
        let Some((kind, len)) = f.node(pos) else {
            if d[pos..pos + 4] != [0xFF; 4] {
                junk += 4;
            }
            pos += 4;
            continue;
        };
        junk = 0;
        match kind {
            DIRENT if len >= DIRENT_HEAD => {
                let name_len = usize::from(d[pos + 28]);
                let name = d.get(pos + DIRENT_HEAD..pos + DIRENT_HEAD + name_len).filter(|_| DIRENT_HEAD + name_len <= len);
                match name {
                    Some(name) if crc32_update(0, &d[pos..pos + 32]) == f.u32(pos + 32) && crc32_update(0, name) == f.u32(pos + 36) => {
                        let (parent, version, number) = (f.u32(pos + 12), f.u32(pos + 16), f.u32(pos + 20));
                        let slot = names.entry((parent, name.to_vec())).or_insert((0, 0, 0));
                        if version >= slot.0 {
                            *slot = (version, number, d[pos + 29]);
                        }
                    }
                    _ => bad += 1,
                }
            }
            INODE if len >= INODE_HEAD => {
                let stored = f.u32(pos + 48) as usize;
                let sound = INODE_HEAD + stored <= len && crc32_update(0, &d[pos..pos + 60]) == f.u32(pos + 64) && crc32_update(0, &d[pos + INODE_HEAD..pos + INODE_HEAD + stored]) == f.u32(pos + 60);
                if sound {
                    pieces.entry(f.u32(pos + 12)).or_default().push((f.u32(pos + 16), pos));
                } else {
                    bad += 1;
                }
            }
            _ => {}
        }
        pos += len.div_ceil(4) * 4;
        end = pos.min(d.len());
    }
    let mut nodes: HashMap<u32, Vec<usize>> = HashMap::new();
    for (number, mut list) in pieces {
        list.sort();
        nodes.insert(number, list.into_iter().map(|(_, at)| at).collect());
    }
    // a name whose newest version points at file number 0 has been deleted
    let mut children: HashMap<u32, Vec<(String, u32, u8)>> = HashMap::new();
    for ((parent, name), (_, number, kind)) in names {
        if number != 0 {
            children.entry(parent).or_default().push((String::from_utf8_lossy(&name).to_string(), number, kind));
        }
    }
    let mut problem = (bad > 0).then(|| format!("{bad} damaged or half-written records were left out"));
    let mut entries: Vec<Entry> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut pending: Vec<(String, u32, usize)> = vec![(String::new(), ROOT, 0)];
    while let Some((path, number, depth)) = pending.pop() {
        if !seen.insert(number) || depth > MAX_DEPTH {
            continue;
        }
        for (name, child, dirent_kind) in children.remove(&number).unwrap_or_default() {
            let full = if path.is_empty() { name } else { format!("{path}/{name}") };
            let list = nodes.get(&child);
            let newest = list.and_then(|l| l.last().copied());
            let mode = newest.map(|at| f.u32(at + 20)).unwrap_or(0);
            let kind = match (mode & 0o170000, dirent_kind) {
                (0o040000, _) | (0, 4) => EntryKind::Dir,
                (0o100000, _) | (0, 8) => EntryKind::File,
                (0o120000, _) | (0, 10) => EntryKind::Link,
                _ => EntryKind::Other,
            };
            let size = match (kind, newest) {
                (EntryKind::Link, Some(at)) => f.u32(at + 52) as usize,
                (EntryKind::File, Some(at)) => f.u32(at + 28) as usize,
                _ => 0,
            };
            let data = list.and_then(|l| l.first().copied()).map(|at| at + INODE_HEAD).unwrap_or(0);
            if kind == EntryKind::Dir {
                pending.push((full.clone(), child, depth + 1));
            }
            entries.push(Entry { name: full, data, size, kind, mode: mode & 0o7777, key: u64::from(child) });
            if entries.len() > MAX_ENTRIES {
                problem.get_or_insert("the file system lists more files than can be held".into());
                pending.clear();
                break;
            }
        }
    }
    if entries.is_empty() {
        return Err(match problem {
            Some(p) => format!("no files could be read ({p})"),
            None => "it holds no files".into(),
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((entries, Image { big_endian, nodes }, end, problem))
}
