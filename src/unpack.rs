//! Unpacking of compressed data found in a dump: gzip, zlib, LZMA and XZ
//! streams, and the LZO and LZ4 blocks that file systems are packed with.
//! The stream may be followed by unrelated data, as it is inside a dump.

use crate::codec::{adler32, crc32, inflate_limited};

/// Largest output accepted, so a damaged or hostile stream cannot exhaust memory.
pub const MAX_OUTPUT: usize = 256 << 20;

/// How a piece of data is packed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Packing {
    Gzip,
    Zlib,
    Lzma,
    Xz,
}

impl Packing {
    pub fn label(self) -> &'static str {
        match self {
            Packing::Gzip => "gzip",
            Packing::Zlib => "zlib",
            Packing::Lzma => "LZMA",
            Packing::Xz => "XZ",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Unpacked {
    pub data: Vec<u8>,
    /// Bytes of input the packed stream occupied, when the format tells.
    pub consumed: Option<usize>,
    /// True when a checksum stored with the data was checked and matched.
    pub verified: bool,
}

pub fn unpack(packing: Packing, data: &[u8]) -> Result<Unpacked, String> {
    unpack_limited(packing, data, MAX_OUTPUT)
}

/// As `unpack`, giving up when the result would be larger than `max_out` bytes.
pub fn unpack_limited(packing: Packing, data: &[u8], max_out: usize) -> Result<Unpacked, String> {
    match packing {
        Packing::Gzip => gunzip(data, max_out),
        Packing::Zlib => unzlib(data, max_out),
        Packing::Lzma => lzma_alone(data, max_out),
        Packing::Xz => unxz(data, max_out),
    }
}

/// Unpack a gzip member and check its CRC-32 and length.
pub fn gunzip(data: &[u8], max_out: usize) -> Result<Unpacked, String> {
    const SHORT: &str = "the gzip header is cut short";
    if data.len() < 10 || data[..3] != [0x1F, 0x8B, 0x08] {
        return Err("not gzip data".into());
    }
    let flags = data[3];
    let mut pos = 10;
    if flags & 0x04 != 0 {
        let len = u16::from_le_bytes([*data.get(pos).ok_or(SHORT)?, *data.get(pos + 1).ok_or(SHORT)?]) as usize;
        pos += 2 + len;
    }
    for flag in [0x08, 0x10] {
        if flags & flag != 0 {
            let end = data.get(pos..).ok_or(SHORT)?.iter().position(|&b| b == 0).ok_or(SHORT)?;
            pos += end + 1;
        }
    }
    if flags & 0x02 != 0 {
        pos += 2;
    }
    let body = data.get(pos..).ok_or(SHORT)?;
    let (out, used) = inflate_limited(body, max_out)?;
    let trailer = body.get(used..used + 8).ok_or("the gzip data ends before its checksum")?;
    let want_crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    let want_len = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
    if want_crc != crc32(&out) || want_len != out.len() as u32 {
        return Err("the unpacked data does not match its checksum; the stream is damaged or cut short".into());
    }
    Ok(Unpacked { data: out, consumed: Some(pos + used + 8), verified: true })
}

/// True when two bytes can be the start of a zlib stream.
pub fn zlib_header(first: u8, second: u8) -> bool {
    first & 0x0F == 8 && first >> 4 <= 7 && second & 0x20 == 0 && (u32::from(first) << 8 | u32::from(second)) % 31 == 0
}

/// Unpack a zlib stream and check its Adler-32 checksum.
pub fn unzlib(data: &[u8], max_out: usize) -> Result<Unpacked, String> {
    if data.len() < 2 || !zlib_header(data[0], data[1]) {
        return Err("not zlib data".into());
    }
    let (out, used) = inflate_limited(&data[2..], max_out)?;
    let trailer = data.get(2 + used..2 + used + 4).ok_or("the zlib data ends before its checksum")?;
    if u32::from_be_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]) != adler32(&out) {
        return Err("the unpacked data does not match its checksum; the stream is damaged or cut short".into());
    }
    Ok(Unpacked { data: out, consumed: Some(used + 6), verified: true })
}

// ---------------------------------------------------------------- LZMA

const TRUNCATED: &str = "the LZMA data is cut short";
const CORRUPT: &str = "the LZMA data is damaged";
const HALF: u16 = 1024;

struct RangeDecoder<'a> {
    data: &'a [u8],
    pos: usize,
    range: u32,
    code: u32,
}

impl<'a> RangeDecoder<'a> {
    fn new(data: &'a [u8]) -> Result<Self, String> {
        if data.len() < 5 {
            return Err(TRUNCATED.into());
        }
        if data[0] != 0 {
            return Err(CORRUPT.into());
        }
        Ok(RangeDecoder { data, pos: 5, range: 0xFFFF_FFFF, code: u32::from_be_bytes([data[1], data[2], data[3], data[4]]) })
    }

    fn normalize(&mut self) -> Result<(), String> {
        if self.range < 1 << 24 {
            let byte = *self.data.get(self.pos).ok_or(TRUNCATED)?;
            self.pos += 1;
            self.range <<= 8;
            self.code = (self.code << 8) | u32::from(byte);
        }
        Ok(())
    }

    fn bit(&mut self, prob: &mut u16) -> Result<u32, String> {
        let bound = (self.range >> 11) * u32::from(*prob);
        let bit = if self.code < bound {
            self.range = bound;
            *prob += (2048 - *prob) >> 5;
            0
        } else {
            self.code -= bound;
            self.range -= bound;
            *prob -= *prob >> 5;
            1
        };
        self.normalize()?;
        Ok(bit)
    }

    fn direct(&mut self, count: u32) -> Result<u32, String> {
        let mut value = 0u32;
        for _ in 0..count {
            self.range >>= 1;
            self.code = self.code.wrapping_sub(self.range);
            let mask = 0u32.wrapping_sub(self.code >> 31);
            self.code = self.code.wrapping_add(self.range & mask);
            if self.code == self.range {
                return Err(CORRUPT.into());
            }
            self.normalize()?;
            value = (value << 1).wrapping_add(mask.wrapping_add(1));
        }
        Ok(value)
    }

    /// Decode `bits` bits, most significant first, through a tree of probabilities.
    fn tree(&mut self, probs: &mut [u16], bits: u32) -> Result<u32, String> {
        let mut m = 1usize;
        for _ in 0..bits {
            m = (m << 1) | self.bit(&mut probs[m])? as usize;
        }
        Ok(m as u32 - (1 << bits))
    }

    /// As `tree`, but least significant bit first.
    fn reverse_tree(&mut self, probs: &mut [u16], bits: u32) -> Result<u32, String> {
        let mut m = 1usize;
        let mut value = 0u32;
        for i in 0..bits {
            let bit = self.bit(&mut probs[m])?;
            m = (m << 1) | bit as usize;
            value |= bit << i;
        }
        Ok(value)
    }
}

struct LengthDecoder {
    choice: u16,
    choice2: u16,
    low: [[u16; 8]; 16],
    mid: [[u16; 8]; 16],
    high: [u16; 256],
}

impl LengthDecoder {
    fn new() -> Self {
        LengthDecoder { choice: HALF, choice2: HALF, low: [[HALF; 8]; 16], mid: [[HALF; 8]; 16], high: [HALF; 256] }
    }

    fn decode(&mut self, rc: &mut RangeDecoder, pos_state: usize) -> Result<u32, String> {
        if rc.bit(&mut self.choice)? == 0 {
            rc.tree(&mut self.low[pos_state], 3)
        } else if rc.bit(&mut self.choice2)? == 0 {
            Ok(8 + rc.tree(&mut self.mid[pos_state], 3)?)
        } else {
            Ok(16 + rc.tree(&mut self.high, 8)?)
        }
    }
}

const TOO_LARGE: &str = "the unpacked data is larger than the limit";

/// The adaptive state of an LZMA decoder: its probabilities, the last four
/// match distances and where it is in the state machine. It outlives one
/// range-coded chunk, because LZMA2 carries it from chunk to chunk.
struct Lzma {
    lc: u32,
    pos_mask: usize,
    lp_mask: usize,
    literal: Vec<u16>,
    is_match: [[u16; 16]; 12],
    is_rep: [u16; 12],
    is_rep_g0: [u16; 12],
    is_rep_g1: [u16; 12],
    is_rep_g2: [u16; 12],
    is_rep0_long: [[u16; 16]; 12],
    pos_slot: [[u16; 64]; 4],
    pos_special: [u16; 115],
    align: [u16; 16],
    match_len: LengthDecoder,
    rep_len: LengthDecoder,
    reps: [usize; 4],
    state: usize,
}

impl Lzma {
    /// `props` is the properties byte: (pb * 5 + lp) * 9 + lc.
    fn new(props: u8) -> Result<Lzma, String> {
        let props = u32::from(props);
        if props >= 9 * 5 * 5 {
            return Err("not LZMA data".into());
        }
        let (lc, lp, pb) = (props % 9, props / 9 % 5, props / 45);
        Ok(Lzma {
            lc,
            pos_mask: (1usize << pb) - 1,
            lp_mask: (1usize << lp) - 1,
            literal: vec![HALF; 0x300usize << (lc + lp)],
            is_match: [[HALF; 16]; 12],
            is_rep: [HALF; 12],
            is_rep_g0: [HALF; 12],
            is_rep_g1: [HALF; 12],
            is_rep_g2: [HALF; 12],
            is_rep0_long: [[HALF; 16]; 12],
            pos_slot: [[HALF; 64]; 4],
            pos_special: [HALF; 115],
            align: [HALF; 16],
            match_len: LengthDecoder::new(),
            rep_len: LengthDecoder::new(),
            reps: [0; 4],
            state: 0,
        })
    }

    /// Decode into `out` until it is `target` bytes long, or, with no target,
    /// until the end marker. `base` is where in `out` the dictionary begins:
    /// positions are counted from there and no match reaches before it.
    /// Returns true when the end marker was met.
    fn run(&mut self, rc: &mut RangeDecoder, out: &mut Vec<u8>, base: usize, target: Option<usize>, max_out: usize) -> Result<bool, String> {
        let [mut rep0, mut rep1, mut rep2, mut rep3] = self.reps;
        let mut state = self.state;
        let lc = self.lc;
        let ended = loop {
            if target == Some(out.len()) {
                break false;
            }
            let at = out.len() - base;
            let pos_state = at & self.pos_mask;
            if rc.bit(&mut self.is_match[state][pos_state])? == 0 {
                // a literal byte
                let prev = if at == 0 { 0 } else { out[out.len() - 1] as usize };
                let start = 0x300 * (((at & self.lp_mask) << lc) + (prev >> (8 - lc)));
                let probs = &mut self.literal[start..start + 0x300];
                let mut symbol = 1usize;
                if state >= 7 {
                    if rep0 >= at {
                        return Err(CORRUPT.into());
                    }
                    let mut match_byte = out[out.len() - rep0 - 1] as usize;
                    while symbol < 0x100 {
                        let match_bit = (match_byte >> 7) & 1;
                        match_byte <<= 1;
                        let bit = rc.bit(&mut probs[((1 + match_bit) << 8) + symbol])? as usize;
                        symbol = (symbol << 1) | bit;
                        if match_bit != bit {
                            break;
                        }
                    }
                }
                while symbol < 0x100 {
                    symbol = (symbol << 1) | rc.bit(&mut probs[symbol])? as usize;
                }
                if out.len() >= max_out {
                    return Err(TOO_LARGE.into());
                }
                out.push(symbol as u8);
                state = match state {
                    0..=3 => 0,
                    4..=9 => state - 3,
                    _ => state - 6,
                };
                continue;
            }
            let len;
            if rc.bit(&mut self.is_rep[state])? != 0 {
                // repeat one of the last four distances
                if at == 0 {
                    return Err(CORRUPT.into());
                }
                if rc.bit(&mut self.is_rep_g0[state])? == 0 {
                    if rc.bit(&mut self.is_rep0_long[state][pos_state])? == 0 {
                        state = if state < 7 { 9 } else { 11 };
                        if rep0 >= at {
                            return Err(CORRUPT.into());
                        }
                        let byte = out[out.len() - rep0 - 1];
                        if out.len() >= max_out {
                            return Err(TOO_LARGE.into());
                        }
                        out.push(byte);
                        continue;
                    }
                } else {
                    let dist;
                    if rc.bit(&mut self.is_rep_g1[state])? == 0 {
                        dist = rep1;
                    } else {
                        if rc.bit(&mut self.is_rep_g2[state])? == 0 {
                            dist = rep2;
                        } else {
                            dist = rep3;
                            rep3 = rep2;
                        }
                        rep2 = rep1;
                    }
                    rep1 = rep0;
                    rep0 = dist;
                }
                len = self.rep_len.decode(rc, pos_state)?;
                state = if state < 7 { 8 } else { 11 };
            } else {
                // a new match: length, then distance
                rep3 = rep2;
                rep2 = rep1;
                rep1 = rep0;
                len = self.match_len.decode(rc, pos_state)?;
                state = if state < 7 { 7 } else { 10 };
                let slot = rc.tree(&mut self.pos_slot[len.min(3) as usize], 6)?;
                let dist = if slot < 4 {
                    slot
                } else {
                    let direct_bits = (slot >> 1) - 1;
                    let start = (2 | (slot & 1)) << direct_bits;
                    if slot < 14 {
                        let offset = (start - slot) as usize;
                        start + rc.reverse_tree(&mut self.pos_special[offset..], direct_bits)?
                    } else {
                        let high = rc.direct(direct_bits - 4)? << 4;
                        start.wrapping_add(high).wrapping_add(rc.reverse_tree(&mut self.align, 4)?)
                    }
                };
                if dist == 0xFFFF_FFFF {
                    break true;
                }
                rep0 = dist as usize;
            }
            let len = len as usize + 2;
            if rep0 >= at {
                return Err(CORRUPT.into());
            }
            if target.is_some_and(|n| out.len() + len > n) {
                return Err(CORRUPT.into());
            }
            if out.len() + len > max_out {
                return Err(TOO_LARGE.into());
            }
            let start = out.len() - rep0 - 1;
            for k in 0..len {
                let byte = out[start + k];
                out.push(byte);
            }
        };
        self.reps = [rep0, rep1, rep2, rep3];
        self.state = state;
        Ok(ended)
    }
}

/// Unpack a stream in the classic LZMA file layout: one properties byte,
/// a 4-byte dictionary size, an 8-byte unpacked size (all ones when the
/// stream carries an end marker instead), then the coded data.
pub fn lzma_alone(data: &[u8], max_out: usize) -> Result<Unpacked, String> {
    if data.len() < 13 {
        return Err(TRUNCATED.into());
    }
    let mut lzma = Lzma::new(data[0])?;
    let size = u64::from_le_bytes(data[5..13].try_into().map_err(|_| TRUNCATED)?);
    let known = (size != u64::MAX).then_some(size);
    if known.is_some_and(|n| n > max_out as u64) {
        return Err(TOO_LARGE.into());
    }
    let mut rc = RangeDecoder::new(&data[13..])?;
    let mut out: Vec<u8> = Vec::with_capacity(known.unwrap_or(0).min(1 << 26) as usize);
    lzma.run(&mut rc, &mut out, 0, known.map(|n| n as usize), max_out)?;
    // The coder reads a few bytes ahead, so the exact end of the stream is not known.
    Ok(Unpacked { data: out, consumed: None, verified: false })
}

/// Unpack bare LZMA data: no header, the properties and the unpacked size
/// are known from elsewhere. JFFS2 stores its LZMA data this way.
pub fn lzma_raw(data: &[u8], props: u8, size: usize) -> Result<Vec<u8>, String> {
    let mut lzma = Lzma::new(props)?;
    let mut rc = RangeDecoder::new(data)?;
    let mut out = Vec::with_capacity(size.min(1 << 26));
    lzma.run(&mut rc, &mut out, 0, Some(size), size)?;
    Ok(out)
}

// ---------------------------------------------------------------- LZMA2 and XZ

const XZ_SHORT: &str = "the XZ data is cut short";
const XZ_DAMAGED: &str = "the XZ data is damaged";

/// Decode an LZMA2 stream onto the end of `out`. Returns how many bytes of
/// `data` the stream took, its closing zero byte included.
fn lzma2(data: &[u8], out: &mut Vec<u8>, max_out: usize) -> Result<usize, String> {
    let be16 = |at: usize| -> Result<usize, String> { Ok(usize::from(*data.get(at).ok_or(XZ_SHORT)?) << 8 | usize::from(*data.get(at + 1).ok_or(XZ_SHORT)?)) };
    let mut base = out.len();
    let mut lzma: Option<Lzma> = None;
    let mut fresh_dictionary = false;
    let mut pos = 0;
    loop {
        let control = *data.get(pos).ok_or(XZ_SHORT)?;
        match control {
            0 => return Ok(pos + 1),
            1 | 2 => {
                // a chunk stored as it is
                if control == 1 {
                    base = out.len();
                    fresh_dictionary = true;
                } else if !fresh_dictionary {
                    return Err(XZ_DAMAGED.into());
                }
                let size = be16(pos + 1)? + 1;
                let chunk = data.get(pos + 3..pos + 3 + size).ok_or(XZ_SHORT)?;
                if out.len() + size > max_out {
                    return Err(TOO_LARGE.into());
                }
                out.extend_from_slice(chunk);
                pos += 3 + size;
            }
            0x80..=0xFF => {
                let unpacked = ((usize::from(control) & 0x1F) << 16 | be16(pos + 1)?) + 1;
                let packed = be16(pos + 3)? + 1;
                let reset = (control >> 5) & 3;
                pos += 5;
                if reset == 3 {
                    base = out.len();
                    fresh_dictionary = true;
                } else if !fresh_dictionary {
                    return Err(XZ_DAMAGED.into());
                }
                if reset >= 2 {
                    let props = *data.get(pos).ok_or(XZ_SHORT)?;
                    pos += 1;
                    let fresh = Lzma::new(props).map_err(|_| XZ_DAMAGED)?;
                    if fresh.lc as usize + fresh.lp_mask.count_ones() as usize > 4 {
                        return Err(XZ_DAMAGED.into());
                    }
                    lzma = Some(fresh);
                } else if reset == 1 {
                    // the same properties, everything else as new
                    let old = lzma.as_ref().ok_or(XZ_DAMAGED)?;
                    let props = ((old.pos_mask.count_ones() * 5 + old.lp_mask.count_ones()) * 9 + old.lc) as u8;
                    lzma = Some(Lzma::new(props)?);
                }
                let state = lzma.as_mut().ok_or(XZ_DAMAGED)?;
                let chunk = data.get(pos..pos + packed).ok_or(XZ_SHORT)?;
                if out.len() + unpacked > max_out {
                    return Err(TOO_LARGE.into());
                }
                let mut rc = RangeDecoder::new(chunk).map_err(|_| XZ_DAMAGED)?;
                let target = out.len() + unpacked;
                state.run(&mut rc, out, base, Some(target), max_out).map_err(|_| XZ_DAMAGED)?;
                pos += packed;
            }
            _ => return Err(XZ_DAMAGED.into()),
        }
    }
}

/// A number in the XZ format's variable-length form, and the position after it.
fn xz_number(data: &[u8], mut pos: usize) -> Result<(u64, usize), String> {
    let mut value = 0u64;
    for shift in (0..63).step_by(7) {
        let byte = *data.get(pos).ok_or(XZ_SHORT)?;
        pos += 1;
        value |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Ok((value, pos));
        }
    }
    Err(XZ_DAMAGED.into())
}

/// Undo one of the filters that XZ applies to program code before packing
/// it: each rewrites the targets of jump instructions, and this puts the
/// original values back. `id` is the filter's number in the XZ format.
fn undo_code_filter(id: u64, buf: &mut [u8], start: u32) -> Result<(), String> {
    let size = buf.len();
    match id {
        // x86
        0x04 => {
            const ALLOWED: [bool; 8] = [true, true, true, false, true, false, false, false];
            const BIT: [u32; 8] = [0, 1, 2, 2, 3, 3, 3, 3];
            let edge = |b: u8| b == 0x00 || b == 0xFF;
            if size <= 4 {
                return Ok(());
            }
            let mut prev_pos = usize::MAX;
            let mut prev_mask = 0u32;
            let mut i = 0;
            while i < size - 4 {
                if buf[i] & 0xFE != 0xE8 {
                    i += 1;
                    continue;
                }
                let gap = i.wrapping_sub(prev_pos);
                if gap > 3 {
                    prev_mask = 0;
                } else {
                    prev_mask = (prev_mask << (gap - 1)) & 7;
                    if prev_mask != 0 {
                        let b = buf[i + 4 - BIT[prev_mask as usize] as usize];
                        if !ALLOWED[prev_mask as usize] || edge(b) {
                            prev_pos = i;
                            prev_mask = (prev_mask << 1) | 1;
                            i += 1;
                            continue;
                        }
                    }
                }
                prev_pos = i;
                if edge(buf[i + 4]) {
                    let mut src = u32::from_le_bytes([buf[i + 1], buf[i + 2], buf[i + 3], buf[i + 4]]);
                    let mut dest;
                    loop {
                        dest = src.wrapping_sub(start.wrapping_add(i as u32).wrapping_add(5));
                        if prev_mask == 0 {
                            break;
                        }
                        let j = BIT[prev_mask as usize] * 8;
                        if !edge((dest >> (24 - j)) as u8) {
                            break;
                        }
                        src = dest ^ ((1u32 << (32 - j)) - 1);
                    }
                    dest &= 0x01FF_FFFF;
                    dest |= 0u32.wrapping_sub(dest & 0x0100_0000);
                    buf[i + 1..i + 5].copy_from_slice(&dest.to_le_bytes());
                    i += 5;
                } else {
                    prev_mask = (prev_mask << 1) | 1;
                    i += 1;
                }
            }
        }
        // PowerPC
        0x05 => {
            for i in (0..size.saturating_sub(3)).step_by(4) {
                let mut instr = u32::from_be_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
                if instr & 0xFC00_0003 == 0x4800_0001 {
                    instr = (instr & 0x03FF_FFFC).wrapping_sub(start.wrapping_add(i as u32)) & 0x03FF_FFFC | 0x4800_0001;
                    buf[i..i + 4].copy_from_slice(&instr.to_be_bytes());
                }
            }
        }
        // ARM
        0x07 => {
            for i in (0..size.saturating_sub(3)).step_by(4) {
                if buf[i + 3] == 0xEB {
                    let mut addr = u32::from(buf[i]) | u32::from(buf[i + 1]) << 8 | u32::from(buf[i + 2]) << 16;
                    addr = (addr << 2).wrapping_sub(start.wrapping_add(i as u32).wrapping_add(8)) >> 2;
                    buf[i] = addr as u8;
                    buf[i + 1] = (addr >> 8) as u8;
                    buf[i + 2] = (addr >> 16) as u8;
                }
            }
        }
        // ARM Thumb
        0x08 => {
            let mut i = 0;
            while i + 4 <= size {
                if buf[i + 1] & 0xF8 == 0xF0 && buf[i + 3] & 0xF8 == 0xF8 {
                    let mut addr = (u32::from(buf[i + 1]) & 7) << 19 | u32::from(buf[i]) << 11 | (u32::from(buf[i + 3]) & 7) << 8 | u32::from(buf[i + 2]);
                    addr = (addr << 1).wrapping_sub(start.wrapping_add(i as u32).wrapping_add(4)) >> 1;
                    buf[i + 1] = 0xF0 | ((addr >> 19) & 7) as u8;
                    buf[i] = (addr >> 11) as u8;
                    buf[i + 3] = 0xF8 | ((addr >> 8) & 7) as u8;
                    buf[i + 2] = addr as u8;
                    i += 2;
                }
                i += 2;
            }
        }
        // SPARC
        0x09 => {
            for i in (0..size.saturating_sub(3)).step_by(4) {
                let mut instr = u32::from_be_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
                if instr >> 22 == 0x100 || instr >> 22 == 0x1FF {
                    instr = (instr << 2).wrapping_sub(start.wrapping_add(i as u32)) >> 2;
                    instr = 0x4000_0000u32.wrapping_sub(instr & 0x40_0000) | 0x4000_0000 | (instr & 0x3F_FFFF);
                    buf[i..i + 4].copy_from_slice(&instr.to_be_bytes());
                }
            }
        }
        0x06 => return Err("the XZ data uses the Itanium code filter, which is not supported".into()),
        0x0A => return Err("the XZ data uses the ARM64 code filter, which is not supported".into()),
        0x0B => return Err("the XZ data uses the RISC-V code filter, which is not supported".into()),
        other => return Err(format!("the XZ data uses filter {other:#X}, which is not supported")),
    }
    Ok(())
}

/// Unpack an XZ stream: every block in it, with the filters each one names
/// undone and its CRC-32 checked when it carries one.
pub fn unxz(data: &[u8], max_out: usize) -> Result<Unpacked, String> {
    if data.len() < 12 || data[..6] != [0xFD, b'7', b'z', b'X', b'Z', 0x00] {
        return Err("not XZ data".into());
    }
    if data[6] != 0 || data[7] & 0xF0 != 0 || crc32(&data[6..8]).to_le_bytes() != data[8..12] {
        return Err(XZ_DAMAGED.into());
    }
    let check = data[7];
    let check_size = match check {
        0 => 0,
        1..=3 => 4,
        4..=6 => 8,
        7..=9 => 16,
        10..=12 => 32,
        _ => 64,
    };
    let mut out = Vec::new();
    let mut pos = 12;
    let mut verified = check == 1;
    loop {
        let first = *data.get(pos).ok_or(XZ_SHORT)?;
        if first == 0 {
            break;
        }
        let header_size = (usize::from(first) + 1) * 4;
        let header = data.get(pos..pos + header_size).ok_or(XZ_SHORT)?;
        if crc32(&header[..header_size - 4]).to_le_bytes() != header[header_size - 4..] {
            return Err(XZ_DAMAGED.into());
        }
        let flags = header[1];
        if flags & 0x3C != 0 {
            return Err(XZ_DAMAGED.into());
        }
        let mut at = 2;
        for bit in [0x40, 0x80] {
            if flags & bit != 0 {
                at = xz_number(header, at)?.1;
            }
        }
        // the filters, in the order they were applied when packing
        let mut filters: Vec<(u64, u32)> = Vec::new();
        for _ in 0..=(flags & 3) {
            let (id, next) = xz_number(header, at)?;
            let (props, next) = xz_number(header, next)?;
            let props_at = next;
            at = next + props as usize;
            let props = header.get(props_at..at).ok_or(XZ_DAMAGED)?;
            let value = match props.len() {
                0 => 0,
                1 => u32::from(props[0]),
                4 => u32::from_le_bytes([props[0], props[1], props[2], props[3]]),
                _ => return Err(XZ_DAMAGED.into()),
            };
            filters.push((id, value));
        }
        if filters.pop().map(|f| f.0) != Some(0x21) {
            return Err("the XZ data is not packed with LZMA2, which is the only method supported".into());
        }
        let body = pos + header_size;
        let block_start = out.len();
        let used = lzma2(data.get(body..).ok_or(XZ_SHORT)?, &mut out, max_out)?;
        for &(id, value) in filters.iter().rev() {
            let block = &mut out[block_start..];
            if id == 0x03 {
                // delta: each byte was stored as its difference from an earlier one
                let distance = value as usize + 1;
                for i in distance..block.len() {
                    block[i] = block[i].wrapping_add(block[i - distance]);
                }
            } else {
                undo_code_filter(id, block, value)?;
            }
        }
        pos = body + used.div_ceil(4) * 4;
        let stored = data.get(pos..pos + check_size).ok_or(XZ_SHORT)?;
        if check == 1 && crc32(&out[block_start..]).to_le_bytes() != stored {
            return Err("the unpacked data does not match its checksum; the stream is damaged or cut short".into());
        }
        pos += check_size;
    }
    // the index and the footer close the stream; without them its end is unknown
    let consumed = (|| -> Option<usize> {
        let (records, mut at) = xz_number(data, pos + 1).ok()?;
        for _ in 0..records.min(1 << 20) * 2 {
            at = xz_number(data, at).ok()?.1;
        }
        let end = pos + (at - pos).div_ceil(4) * 4 + 4 + 12;
        (data.get(end - 2..end)? == b"YZ").then_some(end)
    })();
    verified &= consumed.is_some();
    Ok(Unpacked { data: out, consumed, verified })
}

// ---------------------------------------------------------------- LZO and LZ4

/// Unpack LZO1X data, the kind file systems use, into at most `max_out` bytes.
pub fn lzo1x(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    const SHORT: &str = "the LZO data is cut short";
    const DAMAGED: &str = "the LZO data is damaged";
    let mut out: Vec<u8> = Vec::new();
    let mut ip = 0usize;
    let byte = |ip: &mut usize| -> Result<usize, String> {
        let b = *data.get(*ip).ok_or(SHORT)?;
        *ip += 1;
        Ok(usize::from(b))
    };
    // a length that did not fit its field: zero bytes each add 255
    let long = |ip: &mut usize, add: usize| -> Result<usize, String> {
        let mut extra = 0usize;
        loop {
            let b = byte(ip)?;
            if b != 0 {
                return Ok(extra + add + b);
            }
            extra += 255;
            if extra > max_out {
                return Err(DAMAGED.into());
            }
        }
    };
    let literals = |ip: &mut usize, out: &mut Vec<u8>, n: usize| -> Result<(), String> {
        let run = data.get(*ip..*ip + n).ok_or(SHORT)?;
        if out.len() + n > max_out {
            return Err(TOO_LARGE.into());
        }
        out.extend_from_slice(run);
        *ip += n;
        Ok(())
    };
    // how many literals followed the last instruction; 4 stands for a long run
    let mut state = 0usize;
    if let Some(&first) = data.first() {
        if first > 17 {
            ip = 1;
            let n = usize::from(first) - 17;
            literals(&mut ip, &mut out, n)?;
            state = if n < 4 { n } else { 4 };
        }
    }
    loop {
        let t = byte(&mut ip)?;
        let (distance, len, next);
        if t < 16 {
            if state == 0 {
                let n = if t == 0 { long(&mut ip, 15)? } else { t } + 3;
                literals(&mut ip, &mut out, n)?;
                state = 4;
                continue;
            }
            next = t & 3;
            let d = (t >> 2) + (byte(&mut ip)? << 2);
            if state == 4 {
                distance = d + 0x801;
                len = 3;
            } else {
                distance = d + 1;
                len = 2;
            }
        } else if t >= 64 {
            next = t & 3;
            distance = ((t >> 2) & 7) + (byte(&mut ip)? << 3) + 1;
            len = (t >> 5) + 1;
        } else if t >= 32 {
            len = if t & 31 == 0 { long(&mut ip, 31)? } else { t & 31 } + 2;
            let d = byte(&mut ip)? | byte(&mut ip)? << 8;
            distance = (d >> 2) + 1;
            next = d & 3;
        } else {
            len = if t & 7 == 0 { long(&mut ip, 7)? } else { t & 7 } + 2;
            let d = byte(&mut ip)? | byte(&mut ip)? << 8;
            let far = ((t & 8) << 11) + (d >> 2);
            if far == 0 {
                // the end mark
                return Ok(out);
            }
            distance = far + 0x4000;
            next = d & 3;
        }
        if distance > out.len() {
            return Err(DAMAGED.into());
        }
        if out.len() + len > max_out {
            return Err(TOO_LARGE.into());
        }
        let start = out.len() - distance;
        for k in 0..len {
            let b = out[start + k];
            out.push(b);
        }
        literals(&mut ip, &mut out, next)?;
        state = next;
    }
}

/// Unpack one LZ4 block (the bare form, with no frame around it).
pub fn lz4_block(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    const SHORT: &str = "the LZ4 data is cut short";
    let mut out: Vec<u8> = Vec::new();
    let mut ip = 0usize;
    let long = |ip: &mut usize, mut n: usize| -> Result<usize, String> {
        if n == 15 {
            loop {
                let b = *data.get(*ip).ok_or(SHORT)?;
                *ip += 1;
                n += usize::from(b);
                if b != 255 {
                    break;
                }
                if n > max_out {
                    return Err("the LZ4 data is damaged".into());
                }
            }
        }
        Ok(n)
    };
    while ip < data.len() {
        let token = usize::from(data[ip]);
        ip += 1;
        let run = long(&mut ip, token >> 4)?;
        let bytes = data.get(ip..ip + run).ok_or(SHORT)?;
        if out.len() + run > max_out {
            return Err(TOO_LARGE.into());
        }
        out.extend_from_slice(bytes);
        ip += run;
        if ip >= data.len() {
            // the last sequence is literals only
            break;
        }
        let distance = usize::from(*data.get(ip).ok_or(SHORT)?) | usize::from(*data.get(ip + 1).ok_or(SHORT)?) << 8;
        ip += 2;
        let len = long(&mut ip, token & 15)? + 4;
        if distance == 0 || distance > out.len() {
            return Err("the LZ4 data is damaged".into());
        }
        if out.len() + len > max_out {
            return Err(TOO_LARGE.into());
        }
        let start = out.len() - distance;
        for k in 0..len {
            let b = out[start + k];
            out.push(b);
        }
    }
    Ok(out)
}

/// Small packed samples shared by tests in this and other modules.
#[cfg(test)]
pub mod samples {
    pub fn hex(s: &str) -> Vec<u8> {
        let digits: Vec<u8> = s.bytes().filter(u8::is_ascii_hexdigit).collect();
        digits.chunks(2).map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap()).collect()
    }

    // gzip of "hello hello hello hello\n", file name "h.txt", followed by other bytes
    pub const GZIP_HELLO: &str = "1f8b08080000000002ff682e74787400cb48cdc9c957c84027b9000088590b18000000";
    // LZMA of the same text with an end marker, and with a known size
    pub const LZMA_HELLO_MARKER: &str = "5d00000100ffffffffffffffff00341949ee8de9560ac1b620b7ffffba340000";
    pub const LZMA_HELLO_SIZED: &str = "5d00000100180000000000000000341949ee8de9560ac1b620b7ffffba340000";
    pub const ZLIB_HELLO: &str = "78dacb48cdc9c957c84027b90070be08bb";
    pub const TEXT: &[u8] = b"hello hello hello hello\n";
}

#[cfg(test)]
mod tests {
    use super::samples::*;
    use super::*;

    #[test]
    fn gzip_is_unpacked_and_checked() {
        let mut packed = hex(GZIP_HELLO);
        let len = packed.len();
        packed.extend([0xAA; 32]); // unrelated data after the stream
        let got = gunzip(&packed, MAX_OUTPUT).unwrap();
        assert_eq!(got, Unpacked { data: TEXT.to_vec(), consumed: Some(len), verified: true });
        // damage is noticed
        let mut bad = packed.clone();
        bad[len - 6] ^= 1;
        assert!(gunzip(&bad, MAX_OUTPUT).is_err());
        assert!(gunzip(&packed[..len - 4], MAX_OUTPUT).is_err());
        assert!(gunzip(&packed, 10).is_err());
        assert!(gunzip(b"not gzip at all", MAX_OUTPUT).is_err());
    }

    #[test]
    fn zlib_is_unpacked_and_checked() {
        let mut packed = samples::hex(samples::ZLIB_HELLO);
        let len = packed.len();
        packed.extend_from_slice(&[0xFF; 32]);
        let got = unpack(Packing::Zlib, &packed).unwrap();
        assert_eq!((got.data.as_slice(), got.consumed, got.verified), (samples::TEXT, Some(len), true));
        packed[len - 1] ^= 1;
        assert!(unpack(Packing::Zlib, &packed).is_err());
        assert!(unpack(Packing::Zlib, &packed[..len - 2]).is_err());
        assert!(unpack(Packing::Zlib, &[0x78, 0x9D, 0, 0]).is_err());
    }

    #[test]
    fn lzma_is_unpacked_with_end_marker_or_known_size() {
        for packed in [hex(LZMA_HELLO_MARKER), hex(LZMA_HELLO_SIZED)] {
            let mut with_tail = packed.clone();
            with_tail.extend([0x55; 32]);
            assert_eq!(lzma_alone(&with_tail, MAX_OUTPUT).unwrap().data, TEXT);
        }
        let packed = hex(LZMA_HELLO_MARKER);
        assert!(lzma_alone(&packed[..packed.len() / 2], MAX_OUTPUT).is_err());
        assert!(lzma_alone(&packed, 5).is_err());
        assert!(lzma_alone(&[0xFF; 64], MAX_OUTPUT).is_err());
    }

    /// Larger samples made by a reference packer, read from a folder named in
    /// the environment; skipped when it is not set.
    #[test]
    fn reference_samples_round_trip() {
        let Ok(dir) = std::env::var("BURNISH_UNPACK_SAMPLES") else { return };
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            let packing = match path.extension().and_then(|e| e.to_str()) {
                Some("gz") => Packing::Gzip,
                Some("zlib") => Packing::Zlib,
                Some("lzma") => Packing::Lzma,
                _ => continue,
            };
            let plain = std::fs::read(path.with_extension("")).unwrap();
            let got = unpack(packing, &std::fs::read(&path).unwrap()).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(got.data == plain, "{} unpacked wrongly", path.display());
            checked += 1;
        }
        assert!(checked > 0, "no samples in {dir}");
        eprintln!("checked {checked} samples");
    }
}
