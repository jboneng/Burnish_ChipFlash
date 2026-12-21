//! Guesses about the parts of a dump that no known format explains: where
//! each unexplained section starts and ends and what it looks like, and
//! tables of offsets, which is how most archives list the files they hold.

use crate::fwmap::Region;
use std::ops::Range;

pub const UNIDENTIFIED: &str = "Unidentified data";
pub const TABLE: &str = "Offset table";
pub const ENTRY: &str = "Table entry";

/// Most entries of one table that are listed one by one.
const MAX_ENTRIES: usize = 1024;

/// Round address a section is expected to start on, and the padding expected before it.
const ALIGNED: usize = 0x1000;
const PADDING: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fill {
    Empty,
    Dense,
    Plain,
}

fn entropy(chunk: &[u8]) -> f32 {
    let mut counts = [0u32; 256];
    for &b in chunk {
        counts[b as usize] += 1;
    }
    let n = chunk.len() as f32;
    counts.iter().filter(|&&c| c > 0).map(|&c| c as f32 / n).map(|p| -p * p.log2()).sum()
}

fn uniform(chunk: &[u8]) -> bool {
    chunk.first().is_some_and(|&f| (f == 0 || f == 0xFF) && chunk.iter().all(|&b| b == f))
}

fn le32(d: &[u8], at: usize) -> Option<usize> {
    d.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

/// Split the dump into stretches of empty, dense and other data.
fn runs(d: &[u8]) -> Vec<(Range<usize>, Fill)> {
    let (block, dense) = if d.len() >= 1 << 20 { (1024, 7.0) } else { (256, 6.5) };
    let mut out: Vec<(Range<usize>, Fill)> = Vec::new();
    for (i, chunk) in d.chunks(block).enumerate() {
        let fill = if uniform(chunk) {
            Fill::Empty
        } else if entropy(chunk) >= dense {
            Fill::Dense
        } else {
            Fill::Plain
        };
        match out.last_mut() {
            Some((range, last)) if *last == fill => range.end += chunk.len(),
            _ => out.push((i * block..i * block + chunk.len(), fill)),
        }
    }
    // Short stretches are noise: a little padding inside code, or a small
    // table inside packed data. They join a neighbour, but data never
    // becomes part of an empty stretch.
    let fills: Vec<Fill> = out.iter().map(|r| r.1).collect();
    for i in 0..out.len() {
        let blocks = out[i].0.len().div_ceil(block);
        let before = (i > 0).then(|| out[i - 1].1);
        let after = fills.get(i + 1).copied();
        let data = |f: &Fill| *f != Fill::Empty;
        out[i].1 = match out[i].1 {
            Fill::Empty if blocks < 4 => before.filter(data).or(after.filter(data)).unwrap_or(Fill::Empty),
            Fill::Dense | Fill::Plain if blocks < 8 => before.filter(data).or(after.filter(data)).unwrap_or(out[i].1),
            fill => fill,
        };
    }
    let mut joined: Vec<(Range<usize>, Fill)> = Vec::new();
    for (range, fill) in out {
        match joined.last_mut() {
            Some((last, f)) if *f == fill => last.end = range.end,
            _ => joined.push((range, fill)),
        }
    }
    // Sections are usually placed on a round address with padding in front.
    // Such a start splits a stretch even when the padding is short.
    let mut split: Vec<(Range<usize>, Fill)> = Vec::new();
    for (range, fill) in joined {
        let mut start = range.start;
        if fill != Fill::Empty {
            for at in (range.start.next_multiple_of(ALIGNED)..range.end).step_by(ALIGNED).filter(|&at| at >= range.start + PADDING) {
                let pad = &d[at - PADDING..at];
                if uniform(pad) && d[at] != pad[0] {
                    split.push((start..at, fill));
                    start = at;
                }
            }
        }
        split.push((start..range.end, fill));
    }
    let mut joined = split;
    // Move the edges of empty stretches to the exact byte.
    for i in 1..joined.len() {
        let mut edge = joined[i].0.start;
        if joined[i].1 == Fill::Empty {
            while edge > joined[i - 1].0.start + 1 && d[edge - 1] == d[joined[i].0.start] {
                edge -= 1;
            }
        } else if joined[i - 1].1 == Fill::Empty {
            let fill = d[edge - 1];
            while edge + 1 < joined[i].0.end && d[edge] == fill {
                edge += 1;
            }
        }
        joined[i - 1].0.end = edge;
        joined[i].0.start = edge;
    }
    joined
}

/// The parts of the dump that recognised items account for, in order and
/// without overlaps. An item that does not state its size is taken to run
/// to the end of the stretch of data it sits in.
fn covered(regions: &[Region], runs: &[(Range<usize>, Fill)]) -> Vec<Range<usize>> {
    let mut spans: Vec<Range<usize>> = regions
        .iter()
        .map(|r| {
            let end = match r.len {
                Some(n) => r.offset + n,
                None => runs.iter().find(|(range, _)| range.contains(&r.offset)).map_or(r.offset, |(range, _)| range.end),
            };
            r.offset..end
        })
        .collect();
    spans.sort_by_key(|s| s.start);
    let mut out: Vec<Range<usize>> = Vec::new();
    for s in spans {
        match out.last_mut() {
            Some(last) if s.start <= last.end => last.end = last.end.max(s.end),
            _ => out.push(s),
        }
    }
    out
}

/// A few letters or digits at the very start that look like a format's signature.
fn signature(d: &[u8]) -> Option<String> {
    let n = d.iter().take(8).take_while(|b| b.is_ascii_alphanumeric()).count();
    let padded = (2..4).contains(&n) && d.get(n..4).is_some_and(|rest| rest.iter().all(|&b| b == 0));
    let varied = d[..n].iter().any(|&b| b != d[0]);
    (varied && (n >= 4 || padded)).then(|| String::from_utf8_lossy(&d[..n]).into_owned())
}

/// How many times `pattern` occurs at positions that are a multiple of
/// `step`, counted from the start of the dump (`at` is where `d` begins).
fn count(d: &[u8], at: usize, step: usize, pattern: &[u8]) -> usize {
    let first = (step - at % step) % step;
    (first..d.len().saturating_sub(pattern.len() - 1)).step_by(step).filter(|&i| d[i..].starts_with(pattern)).count()
}

/// Like `count`, for patterns where `None` stands for any byte.
fn count_loose(d: &[u8], pattern: &[Option<u8>]) -> usize {
    d.windows(pattern.len()).filter(|w| w.iter().zip(pattern).all(|(b, p)| p.is_none_or(|p| p == *b))).count()
}

/// The processor a section of program code is most likely written for.
/// Each processor has a few instructions that end or start nearly every
/// routine; the one whose marks are densest wins, if dense enough to rule
/// out chance.
pub fn processor(d: &[u8], at: usize) -> Option<&'static str> {
    let d = &d[..d.len().min(1 << 20)];
    if d.len() < 2048 {
        return None;
    }
    let kb = d.len() as f32 / 1024.0;
    let any = None;
    // (name, marks found, marks per KB that real code reaches)
    let arm_words = {
        let first = (4 - at % 4) % 4;
        let words = (d.len() - first) / 4;
        let always = (0..words).filter(|w| d[first + w * 4 + 3] >> 4 == 0xE).count();
        // in ARM code nearly every instruction carries the "always" condition
        if words > 0 && always * 2 >= words { always } else { 0 }
    };
    let candidates: [(&'static str, usize, f32); 12] = [
        ("ARM", arm_words, 128.0),
        ("ARM Thumb", count(d, at, 2, &[0x70, 0x47]) + count(d, at, 2, &[0x2D, 0xE9]) / 2, 0.5),
        ("RISC-V", count(d, at, 2, &[0x82, 0x80]) + count(d, at, 2, &[0x67, 0x80, 0x00, 0x00]), 0.5),
        ("MIPS, big-endian", count(d, at, 4, &[0x03, 0xE0, 0x00, 0x08]), 0.3),
        ("MIPS, little-endian", count(d, at, 4, &[0x08, 0x00, 0xE0, 0x03]), 0.3),
        ("PowerPC", count(d, at, 4, &[0x4E, 0x80, 0x00, 0x20]), 0.3),
        ("x86, 64-bit", count(d, at, 1, &[0x48, 0x89, 0xE5]) + count(d, at, 1, &[0x48, 0x83, 0xEC]), 0.5),
        ("x86, 32-bit", count(d, at, 1, &[0x55, 0x8B, 0xEC]) + count(d, at, 1, &[0x55, 0x89, 0xE5]), 0.5),
        ("68000", count(d, at, 2, &[0x4E, 0x75]), 0.5),
        ("AVR", count(d, at, 2, &[0x08, 0x95]), 0.5),
        ("8051", count_loose(d, &[Some(0x90), any, any, Some(0xE0)]) + count_loose(d, &[Some(0x90), any, any, Some(0xF0)]), 1.5),
        ("6502", count_loose(d, &[Some(0xA9), any, Some(0x8D)]) + count_loose(d, &[Some(0xA9), any, Some(0x85)]), 2.0),
    ];
    candidates.iter().map(|&(name, marks, bar)| (name, marks as f32 / kb / bar)).filter(|c| c.1 >= 1.0).max_by(|a, b| a.1.total_cmp(&b.1)).map(|c| c.0)
}

/// The record length of a table: the step at which bytes most often repeat.
pub fn record_size(d: &[u8]) -> Option<usize> {
    let d = &d[..d.len().min(1 << 16)];
    if d.len() < 512 {
        return None;
    }
    let rate = |lag: usize| d[lag..].iter().zip(d).filter(|(a, b)| a == b).count() as f32 / (d.len() - lag) as f32;
    let rates: Vec<f32> = (0..=256).map(|lag| if lag < 2 { 0.0 } else { rate(lag) }).collect();
    let best = rates.iter().copied().fold(0.0, f32::max);
    let mut sorted = rates[2..].to_vec();
    sorted.sort_by(f32::total_cmp);
    let usual = sorted[sorted.len() / 2];
    // the repeat must stand well clear of what any other step gives
    if best < 0.3 || best < usual * 1.5 + 0.1 {
        return None;
    }
    let size = rates.iter().position(|&r| r >= best * 0.95)?;
    (size >= 8 && d.len() >= size * 8).then_some(size)
}

/// For data that looks random: whether byte values are spread as evenly as
/// encryption makes them. Compression usually leaves them a little uneven.
/// `None` when there is too little data to tell.
pub fn evenly_spread(d: &[u8]) -> Option<bool> {
    if d.len() < 64 * 1024 {
        return None;
    }
    let mut counts = [0u64; 256];
    d.iter().for_each(|&b| counts[b as usize] += 1);
    let expected = d.len() as f64 / 256.0;
    let unevenness: f64 = counts.iter().map(|&c| (c as f64 - expected).powi(2) / expected).sum();
    // truly random bytes give about 255 here, and almost never more than 400
    Some(unevenness < 400.0)
}

fn describe(piece: &[u8], at: usize) -> String {
    let text = piece.iter().filter(|&&b| (0x20..0x7F).contains(&b) || matches!(b, b'\n' | b'\r' | b'\t')).count();
    let bits = entropy(piece);
    if text * 10 >= piece.len() * 9 {
        return "looks like text".into();
    }
    let mut what = if bits >= 7.2 {
        match evenly_spread(piece) {
            Some(true) => "looks encrypted or strongly compressed: byte values are spread evenly".to_string(),
            Some(false) => "looks compressed, not encrypted: byte values are spread unevenly".to_string(),
            None => "looks compressed or encrypted".to_string(),
        }
    } else if let Some(cpu) = processor(piece, at) {
        format!("looks like program code for {cpu}")
    } else {
        let base = if bits < 3.0 { "repetitive, such as a table or a simple picture" } else { "looks like program code or data" };
        match record_size(piece) {
            Some(n) => format!("{base}; repeats every {n} bytes, as a table of records would"),
            None => base.to_string(),
        }
    };
    if let Some(s) = signature(piece) {
        what += &format!("; starts with \"{s}\"");
    }
    what
}

fn guess(offset: usize, len: Option<usize>, kind: &'static str, detail: String) -> Region {
    Region { offset, len, kind, detail, unpack: None, guess: true }
}

/// A column of rising numbers found at regular steps: one field of a table.
struct Column {
    first: usize,
    values: Vec<usize>,
}

/// One or more columns of the same rows.
struct Table {
    start: usize,
    last: usize,
    stride: usize,
    count: usize,
    big_endian: bool,
    /// The offset each row holds, as stored, taken from the first column.
    rows: Vec<usize>,
    /// Every offset in the table, rising, without repeats.
    offsets: Vec<usize>,
}

/// One row of an offset table, read out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Where the row's offset is stored.
    pub at: usize,
    /// The place in the dump the row points to.
    pub target: usize,
    pub size: Option<usize>,
    pub name: Option<String>,
}

/// An offset table with its rows read out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableView {
    pub offset: usize,
    pub stride: usize,
    /// What the stored offsets count from.
    pub base: usize,
    pub rows: Vec<Row>,
    /// Where the names of the rows were found, in words, when they have names.
    pub names: Option<&'static str>,
    pub sizes: bool,
}

/// The text at `at`, when it could be a name: it starts like one, is mostly
/// letters and digits, and ends as stored text does, which chance bytes
/// rarely do: with a zero byte, or for a field of `max` bytes inside a row
/// (`fixed`), with padding or by filling the field.
fn name_at(d: &[u8], at: usize, max: usize, fixed: bool) -> Option<String> {
    let bytes = d.get(at..)?;
    let first = *bytes.first()?;
    let n = bytes.iter().take(max).take_while(|&&b| (0x20..0x7F).contains(&b)).count();
    if n < 2 || !(first.is_ascii_alphanumeric() || matches!(first, b'_' | b'.' | b'/')) {
        return None;
    }
    let closed = if fixed { n == max || matches!(bytes.get(n), Some(0 | 0xFF)) } else { n < max && bytes.get(n) == Some(&0) };
    if !closed {
        return None;
    }
    let name = String::from_utf8_lossy(&bytes[..n]).trim_end().to_string();
    let plain = name.bytes().filter(u8::is_ascii_alphanumeric).count();
    (plain * 2 >= name.len()).then_some(name)
}

type Names = Vec<Option<String>>;

/// Keep `names` when at least nine rows in ten have one, they are not the
/// same in every row, and no better set was found before.
fn offer(best: &mut Option<((usize, usize), Names, &'static str)>, names: Names, how: &'static str) {
    let have = names.iter().flatten().count();
    let mut distinct: Vec<&String> = names.iter().flatten().collect();
    distinct.sort_unstable();
    distinct.dedup();
    if have * 10 < names.len() * 9 || distinct.len() * 2 < names.len() {
        return;
    }
    let score = (have, names.iter().flatten().map(String::len).sum());
    if best.as_ref().is_none_or(|b| score > b.0) {
        *best = Some((score, names, how));
    }
}

/// Read the rows of a table: where each points, and the size and name it
/// carries when the rows have such fields.
fn interpret(d: &[u8], t: &Table, base: usize) -> TableView {
    let read = |at: usize| {
        let b = d.get(at..at + 4)?;
        Some(if t.big_endian { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } as usize)
    };
    let n = t.rows.len();
    // a field of the same row lies less than one row away from its offset, on either side
    let place = |i: usize, delta: isize| (t.start + i * t.stride).checked_add_signed(delta);
    // When the number of rows is stored right in front of them, where each
    // row starts is known; otherwise a field may lie up to one row away on
    // either side of the offset.
    let lead = t.start.checked_sub(base + 4).filter(|&p| p < t.stride && le32(d, base) == Some(n));
    let (low, high) = match lead {
        Some(p) => (-(p as isize), (t.stride - p) as isize),
        None => (4 - t.stride as isize, t.stride as isize),
    };

    // A size: a number that takes the entry up to, or nearly up to, the next one.
    let mut sizes: Option<(usize, isize, Vec<Option<usize>>)> = None;
    for delta in (low..=high - 4).step_by(4).filter(|&x| x != 0) {
        let values: Vec<Option<usize>> = (0..n).map(|i| place(i, delta).and_then(read)).collect();
        let fits = |i: usize| {
            values[i].is_some_and(|v| match t.rows.get(i + 1) {
                Some(next) => v > 0 && v <= next - t.rows[i] && next - t.rows[i] - v < 64,
                None => v > 0 && base + t.rows[i] + v <= d.len(),
            })
        };
        let good = (0..n).filter(|&i| fits(i)).count();
        if good * 10 >= n * 9 && sizes.as_ref().is_none_or(|s| good > s.0) {
            sizes = Some((good, delta, (0..n).map(|i| values[i].filter(|_| fits(i))).collect()));
        }
    }
    let size_at = sizes.as_ref().map(|s| s.1);

    // A name: text in the row itself, text a field of the row points to, or text the entry starts with.
    let mut best = None;
    for delta in (low..high).filter(|x| !(0..4).contains(x) && !size_at.is_some_and(|s| (s..s + 4).contains(x))) {
        let room = if delta < 0 { delta.unsigned_abs() } else { (high - delta) as usize };
        offer(&mut best, (0..n).map(|i| place(i, delta).and_then(|at| name_at(d, at, room, true))).collect(), "stored in the row");
    }
    if best.is_none() {
        for delta in (low..=high - 4).step_by(4).filter(|&x| x != 0 && Some(x) != size_at) {
            for origin in if base == 0 { vec![0] } else { vec![0, base] } {
                offer(&mut best, (0..n).map(|i| place(i, delta).and_then(read).and_then(|v| name_at(d, origin + v, 128, false))).collect(), "found through a pointer in the row");
            }
        }
    }
    if best.is_none() {
        offer(&mut best, t.rows.iter().map(|v| name_at(d, base + v, 128, false)).collect(), "taken from the start of the entry");
    }
    let (names, how) = match best {
        Some((_, names, how)) => (names, Some(how)),
        None => (vec![None; n], None),
    };
    let rows = (0..n).map(|i| Row { at: t.start + i * t.stride, target: base + t.rows[i], size: sizes.as_ref().and_then(|s| s.2[i]), name: names[i].clone() }).collect();
    TableView { offset: t.start, stride: t.stride, base, rows, names: how, sizes: sizes.is_some() }
}

const STRIDES: [usize; 11] = [4, 8, 12, 16, 20, 24, 28, 32, 40, 48, 64];
const MIN_ROWS: usize = 8;

/// Find columns of offsets: a number at the same place in each row of a
/// table, rising from row to row.
fn tables(d: &[u8], skip: &[Range<usize>]) -> Vec<Table> {
    let mut used = vec![false; d.len() / 4 + 1];
    for s in skip {
        let end = (s.end / 4).min(used.len());
        used[(s.start / 4).min(end)..end].fill(true);
    }
    let mut found: Vec<Table> = Vec::new();
    for stride in STRIDES {
        for big_endian in [false, true] {
            let read = |at: usize| {
                let b = d.get(at..at + 4)?;
                let v = if big_endian { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) };
                Some(v as usize).filter(|&v| v < d.len())
            };
            let mut columns: Vec<Column> = Vec::new();
            for at in (0..d.len().saturating_sub(4)).step_by(4) {
                if used[at / 4] {
                    continue;
                }
                let (Some(a), Some(b)) = (read(at), read(at + stride)) else { continue };
                if b <= a {
                    continue;
                }
                let mut values = vec![a, b];
                while let Some(v) = read(at + values.len() * stride).filter(|&v| v > values[values.len() - 1] && !used[(at + values.len() * stride) / 4]) {
                    values.push(v);
                }
                // A plain count (1, 2, 3...) or other even steps is a ramp, not a list of files.
                let even = values.windows(2).all(|w| w[1] - w[0] == values[1] - values[0]);
                if values.len() < MIN_ROWS || even || values[values.len() - 1] - values[0] < 16 * values.len() {
                    continue;
                }
                for k in 0..values.len() {
                    used[(at + k * stride) / 4] = true;
                }
                columns.push(Column { first: at, values });
            }
            found.extend(columns.into_iter().map(|c| Table { start: c.first, last: c.first + (c.values.len() - 1) * stride, stride, count: c.values.len(), big_endian, rows: c.values.clone(), offsets: c.values }));
        }
    }
    found
}

/// Work out what the offsets of a table count from. Each sign that a
/// candidate is right adds to its score; a table is only reported when
/// the signs agree, as rising numbers alone are common in any firmware.
fn base_of(d: &[u8], t: &Table, known: &[usize]) -> Option<(usize, usize)> {
    let (low, high) = (t.offsets[0], t.offsets[t.offsets.len() - 1]);
    let behind = t.last + 4..=t.last + 4 + t.stride;
    let before = (0..=t.stride + 8).step_by(4).filter_map(|i| t.start.checked_sub(i));
    let after = (0..=t.stride).step_by(4).map(|j| t.last + 4 + j);
    let mut best: Option<(usize, usize)> = None;
    for base in before.chain(after).chain([0]) {
        if base + high >= d.len() {
            continue;
        }
        let mut score = 0;
        // the data starts right behind the table
        if behind.contains(&(base + low)) {
            score += 2;
        }
        // the number of rows is stored where the offsets count from
        if base < t.start && le32(d, base) == Some(t.count) {
            score += 2;
        }
        // nearly every entry starts with the same two bytes
        let heads: Vec<&[u8]> = t.offsets.iter().filter_map(|v| d.get(base + v..base + v + 2)).collect();
        let same = heads.iter().filter(|h| **h == heads[0]).count();
        if heads[0] != [0, 0] && heads[0] != [0xFF, 0xFF] && same * 10 >= t.offsets.len() * 9 {
            score += 3;
        }
        // the entries are items the scan recognised
        let hits = t.offsets.iter().filter(|v| known.binary_search(&(base + **v)).is_ok()).count();
        if hits * 2 >= t.offsets.len() {
            score += 3;
        }
        if score >= 4 && best.is_none_or(|(s, _)| score > s) {
            best = Some((score, base));
        }
    }
    best
}

/// Settle the rows and base of each column, then join the columns that
/// belong to the same table. Numbers next to a table can happen to continue
/// its rise, so a column may have picked up a row or two that are not part
/// of it; each trimmed version is tried as well.
fn resolved(d: &[u8], columns: Vec<Table>, known: &[usize]) -> Vec<(Table, usize)> {
    let mut out: Vec<(Table, usize)> = Vec::new();
    for c in columns {
        let mut best: Option<(usize, Table, usize)> = None;
        for (lead, tail) in [(0, 0), (1, 0), (0, 1), (1, 1), (2, 0), (0, 2), (2, 1), (1, 2), (2, 2)] {
            if c.count < MIN_ROWS + lead + tail {
                continue;
            }
            let kept = c.offsets[lead..c.count - tail].to_vec();
            let t = Table { start: c.start + lead * c.stride, last: c.last - tail * c.stride, stride: c.stride, count: c.count - lead - tail, big_endian: c.big_endian, rows: kept.clone(), offsets: kept };
            if let Some((score, base)) = base_of(d, &t, known) {
                if best.as_ref().is_none_or(|b| score > b.0) {
                    best = Some((score, t, base));
                }
            }
        }
        let Some((_, t, base)) = best else { continue };
        match out.iter_mut().find(|(o, b)| *b == base && o.stride == t.stride && o.count == t.count && o.start.abs_diff(t.start) < t.stride) {
            Some((o, _)) => {
                if t.start < o.start {
                    o.rows = t.rows.clone();
                }
                o.start = o.start.min(t.start);
                o.last = o.last.max(t.last);
                o.offsets.extend(t.offsets);
                o.offsets.sort_unstable();
                o.offsets.dedup();
            }
            None => out.push((t, base)),
        }
    }
    out
}

/// Rows to add to the list of recognised items: unidentified sections,
/// offset tables and the entries those tables point to.
#[cfg(test)]
pub fn guesses(d: &[u8], regions: &[Region]) -> Vec<Region> {
    study(d, regions).0
}

/// The same rows as `guesses`, and each offset table with its rows read out.
pub fn study(d: &[u8], regions: &[Region]) -> (Vec<Region>, Vec<TableView>) {
    let runs = runs(d);
    let mut views = Vec::new();
    let covered = covered(regions, &runs);
    let mut out = Vec::new();

    for (run, fill) in &runs {
        if *fill == Fill::Empty {
            continue;
        }
        // what is left of this stretch once the recognised items are taken out
        let mut at = run.start;
        let inside = covered.iter().filter(|c| c.end > run.start && c.start < run.end);
        for (taken_start, taken_end) in inside.map(|c| (c.start, c.end)).chain([(run.end, run.end)]) {
            if taken_start >= at + 64 && !uniform(&d[at..taken_start]) {
                out.push(guess(at, Some(taken_start - at), UNIDENTIFIED, describe(&d[at..taken_start], at)));
            }
            at = at.max(taken_end);
        }
    }

    let known: Vec<usize> = regions.iter().map(|r| r.offset).collect();
    for (t, base) in resolved(d, tables(d, &covered), &known) {
        let starts: Vec<usize> = t.offsets.iter().map(|v| base + v).collect();
        let fresh: Vec<usize> = starts.iter().copied().filter(|s| !covered.iter().any(|c| c.contains(s))).collect();
        let fresh_count = fresh.len();
        let note = if fresh.is_empty() {
            format!("its entries are the items listed from {:06X}", starts[0])
        } else if fresh.len() > MAX_ENTRIES {
            format!("too many entries to list; the first is at {:06X}", starts[0])
        } else {
            "its entries are listed below".to_string()
        };
        let view = interpret(d, &t, base);
        let fields = match (view.names, view.sizes) {
            (Some(how), true) => format!("; each row has a name ({how}) and a size"),
            (Some(how), false) => format!("; each row has a name ({how})"),
            (None, true) => "; each row also gives a size".to_string(),
            (None, false) => String::new(),
        };
        out.push(guess(t.start, Some(t.last + 4 - t.start), TABLE, format!("{} rows of {} bytes, offsets counted from {base:06X}{fields}; {note}", t.count, t.stride)));
        for start in fresh.into_iter().take(if fresh_count > MAX_ENTRIES { 0 } else { usize::MAX }) {
            // an entry ends where the next begins, or where its size says; the last one ends with the data around it
            let next = starts.iter().copied().find(|&s| s > start);
            let end = next.unwrap_or_else(|| runs.iter().find(|(r, f)| *f == Fill::Empty && r.start > start).map_or(d.len(), |(r, _)| r.start));
            let number = starts.iter().position(|&s| s == start).unwrap_or(0) + 1;
            let row = view.rows.iter().find(|r| r.target == start);
            let len = row.and_then(|r| r.size).filter(|&s| s <= end - start).unwrap_or(end - start);
            let named = row.and_then(|r| r.name.as_ref()).map(|n| format!(", named \"{n}\"")).unwrap_or_default();
            out.push(guess(start, Some(len), ENTRY, format!("entry {number} of the table at {:06X}{named}", t.start)));
        }
        views.push(view);
    }
    (out, views)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, mut seed: u32) -> Vec<u8> {
        (0..n)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed >> 8) as u8
            })
            .collect()
    }

    /// A made-up archive: signature, number of files, a row of (offset, size)
    /// per file with offsets counted from the number, then the files.
    fn archive(files: &[Vec<u8>]) -> Vec<u8> {
        let mut d = b"ARC1".to_vec();
        d.extend((files.len() as u32).to_le_bytes());
        let mut at = 4 + files.len() * 8;
        for f in files {
            d.extend((at as u32).to_le_bytes());
            d.extend((f.len() as u32).to_le_bytes());
            at += f.len();
        }
        files.iter().for_each(|f| d.extend(f));
        d
    }

    fn rows(found: &[Region], kind: &str) -> Vec<(usize, Option<usize>)> {
        found.iter().filter(|r| r.kind == kind).map(|r| (r.offset, r.len)).collect()
    }

    #[test]
    fn unexplained_sections_are_listed_with_exact_edges() {
        let mut d = vec![0xFFu8; 0x10000];
        d[..0x1000].copy_from_slice(&noise(0x1000, 7));
        let text = b"The quick brown fox jumps over the lazy dog. ".repeat(100);
        d[0x4003..0x4003 + text.len()].copy_from_slice(&text);
        let found = guesses(&d, &[]);
        assert_eq!(rows(&found, UNIDENTIFIED), vec![(0, Some(0x1000)), (0x4003, Some(text.len()))], "{found:?}");
        assert_eq!((found[0].detail.as_str(), found[1].detail.as_str()), ("looks compressed or encrypted", "looks like text"));
        // a recognised item takes its part out of the section
        let known = Region { offset: 0x400, len: Some(0x800), kind: "known", detail: String::new(), unpack: None, guess: false };
        let found = guesses(&d, &[known]);
        assert_eq!(rows(&found, UNIDENTIFIED)[..2], [(0, Some(0x400)), (0xC00, Some(0x400))]);
        assert!(guesses(&vec![0xFFu8; 0x8000], &[]).is_empty());
        assert!(guesses(&[], &[]).is_empty());
    }

    #[test]
    fn an_archive_is_found_by_its_table_of_offsets() {
        let files: Vec<Vec<u8>> = (0..12).map(|i| noise(200 + i * 37, i as u32 + 1).iter().map(|b| b & 0x3F).collect()).collect();
        let packed = archive(&files);
        let mut d = vec![0u8; 0x8000];
        d[0x2000..0x2000 + packed.len()].copy_from_slice(&packed);
        let found = guesses(&d, &[]);
        assert_eq!(rows(&found, UNIDENTIFIED), vec![(0x2000, Some(packed.len()))], "{found:?}");
        assert!(found[0].detail.ends_with("starts with \"ARC1\""), "{}", found[0].detail);
        assert_eq!(rows(&found, TABLE), vec![(0x2008, Some(11 * 8 + 4))]);
        let table = found.iter().find(|r| r.kind == TABLE).unwrap();
        assert_eq!(table.detail, "12 rows of 8 bytes, offsets counted from 002004; each row also gives a size; its entries are listed below");
        let mut at = 0x2004 + 4 + 12 * 8;
        let want: Vec<(usize, Option<usize>)> = files
            .iter()
            .map(|f| {
                at += f.len();
                (at - f.len(), Some(f.len()))
            })
            .collect();
        assert_eq!(rows(&found, ENTRY), want);
        // numbers in front of the table that happen to continue its rise do not hide it
        d[0x2000..0x2004].copy_from_slice(&1u32.to_le_bytes());
        d[0x1FF8..0x1FFC].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(rows(&guesses(&d, &[]), ENTRY), want);
    }

    #[test]
    fn the_rows_of_a_table_are_read_out_with_names_and_sizes() {
        let files: Vec<Vec<u8>> = (0..10).map(|i| noise(300 + i * 41, i as u32 + 3).iter().map(|b| b & 0x3F).collect()).collect();
        let names = ["boot.bin", "logo.raw", "font8", "menu.dat", "title.raw", "sound1", "sound2", "level01", "level02", "credits"];
        // rows of a 12-character name, an offset and a size, behind the number of rows
        let build = |name_first: bool| {
            let mut d = vec![0u8; 0x1000];
            d.extend((files.len() as u32).to_le_bytes());
            let mut at = 4 + files.len() * 20;
            for (f, name) in files.iter().zip(names) {
                let mut field = name.as_bytes().to_vec();
                field.resize(12, 0);
                let numbers = [(at as u32).to_le_bytes(), (f.len() as u32).to_le_bytes()].concat();
                d.extend(if name_first { [field, numbers].concat() } else { [numbers, field].concat() });
                at += f.len();
            }
            files.iter().for_each(|f| d.extend(f));
            d.resize(0x4000, 0);
            d
        };
        for name_first in [true, false] {
            let d = build(name_first);
            let (found, tables) = study(&d, &[]);
            assert_eq!(tables.len(), 1, "{found:?}");
            let t = &tables[0];
            assert_eq!((t.base, t.stride, t.rows.len(), t.names, t.sizes), (0x1000, 20, 10, Some("stored in the row"), true));
            assert_eq!(t.rows.iter().map(|r| r.name.as_deref().unwrap()).collect::<Vec<_>>(), names, "name first: {name_first}");
            assert_eq!(t.rows.iter().map(|r| r.size.unwrap()).collect::<Vec<_>>(), files.iter().map(Vec::len).collect::<Vec<_>>());
            assert_eq!(t.rows[0].target, 0x1004 + 200);
            let entry = found.iter().find(|r| r.kind == ENTRY && r.offset == t.rows[2].target).unwrap();
            assert_eq!((entry.len, entry.detail.ends_with("named \"font8\"")), (Some(files[2].len()), true), "{}", entry.detail);
            assert!(found.iter().find(|r| r.kind == TABLE).unwrap().detail.contains("each row has a name (stored in the row) and a size"));
        }
        // a table of offsets to pieces of text shows the text
        let words = ["Start a new game", "Options and settings", "Load a saved game", "Save this game now", "Turn the sound on", "Turn the sound off", "Choose a language", "Show the credits", "Quit to menu", "Do you really want to quit?"];
        let mut d = vec![0u8; 0x800];
        d.extend((words.len() as u32).to_le_bytes());
        let mut at = 4 + words.len() * 4;
        for w in words {
            d.extend((at as u32).to_le_bytes());
            at += w.len() + 1;
        }
        words.iter().for_each(|w| d.extend([w.as_bytes(), &[0]].concat()));
        d.resize(0x2000, 0);
        let (_, tables) = study(&d, &[]);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].names, Some("taken from the start of the entry"));
        assert_eq!(tables[0].rows[8].name.as_deref(), Some("Quit to menu"));
    }

    #[test]
    fn padding_before_a_round_address_starts_a_new_section() {
        let mut d = noise(0x6000, 3).iter().map(|b| b & 0x7F).collect::<Vec<u8>>();
        d[0x2FE0..0x3000].fill(0xFF);
        d[0x3000..0x3004].copy_from_slice(b"AB\0\0");
        let found = guesses(&d, &[]);
        assert_eq!(rows(&found, UNIDENTIFIED), vec![(0, Some(0x3000)), (0x3000, Some(0x3000))], "{found:?}");
        assert!(found[1].detail.ends_with("starts with \"AB\""));
    }

    #[test]
    fn code_tables_and_random_data_are_told_apart() {
        // made-up routines: filler, then the instruction each processor ends a routine with
        let routines = |ending: &[u8], filler: u8| -> Vec<u8> { (0..400).flat_map(|i| [vec![filler ^ (i as u8 & 3); 60], ending.to_vec()].concat()).collect() };
        assert_eq!(processor(&routines(&[0x67, 0x80, 0x00, 0x00], 0x13), 0), Some("RISC-V"));
        assert_eq!(processor(&routines(&[0x70, 0x47, 0x00, 0xBF], 0x21), 0), Some("ARM Thumb"));
        assert_eq!(processor(&routines(&[0x03, 0xE0, 0x00, 0x08], 0x24), 0), Some("MIPS, big-endian"));
        assert_eq!(processor(&routines(&[0x1E, 0xFF, 0x2F, 0xE1], 0xE5), 0), Some("ARM"));
        // the same code placed off its alignment is not recognised as that processor
        assert_eq!(processor(&routines(&[0x67, 0x80, 0x00, 0x00], 0x13), 1), None);
        assert_eq!(processor(&noise(1 << 18, 5), 0), None);
        assert_eq!(processor(&vec![0u8; 1 << 16], 0), None);

        let table: Vec<u8> = (0..200u32).flat_map(|i| [b"name".to_vec(), vec![0; 8], (i * 7919).to_le_bytes().to_vec(), noise(8, i + 1)].concat()).collect();
        assert_eq!(record_size(&table), Some(24));
        assert_eq!(record_size(&noise(1 << 16, 9)), None);
        assert_eq!(record_size(b"The quick brown fox jumps over the lazy dog. ".repeat(40).as_slice()).is_some(), true);

        assert_eq!(evenly_spread(&noise(1 << 18, 11)), Some(true));
        let uneven: Vec<u8> = noise(1 << 18, 12).iter().enumerate().map(|(i, b)| if i % 16 == 0 { b & 0x7F } else { *b }).collect();
        assert_eq!(evenly_spread(&uneven), Some(false));
        assert_eq!(evenly_spread(&noise(1000, 1)), None);
    }

    #[test]
    fn rising_numbers_alone_are_not_a_table() {
        // a ramp, a table of squares, and random data
        let mut d = vec![0u8; 0x4000];
        for i in 0..64usize {
            d[0x100 + i * 4..0x104 + i * 4].copy_from_slice(&(i as u32 * 12).to_le_bytes());
            d[0x800 + i * 4..0x804 + i * 4].copy_from_slice(&((i * i) as u32).to_le_bytes());
        }
        assert!(rows(&guesses(&d, &[]), TABLE).is_empty());
        let found = guesses(&noise(2 << 20, 99), &[]);
        assert_eq!(rows(&found, UNIDENTIFIED), vec![(0, Some(2 << 20))]);
        assert_eq!(found.len(), 1, "{found:?}");
    }
}
