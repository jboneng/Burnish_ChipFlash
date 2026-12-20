//! Unpacking of compressed data found in a dump: gzip, zlib and LZMA streams.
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
}

impl Packing {
    pub fn label(self) -> &'static str {
        match self {
            Packing::Gzip => "gzip",
            Packing::Zlib => "zlib",
            Packing::Lzma => "LZMA",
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
    match packing {
        Packing::Gzip => gunzip(data, MAX_OUTPUT),
        Packing::Zlib => unzlib(data, MAX_OUTPUT),
        Packing::Lzma => lzma_alone(data, MAX_OUTPUT),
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

/// Unpack a stream in the classic LZMA file layout: one properties byte,
/// a 4-byte dictionary size, an 8-byte unpacked size (all ones when the
/// stream carries an end marker instead), then the coded data.
pub fn lzma_alone(data: &[u8], max_out: usize) -> Result<Unpacked, String> {
    if data.len() < 13 {
        return Err(TRUNCATED.into());
    }
    let props = u32::from(data[0]);
    if props >= 9 * 5 * 5 {
        return Err("not LZMA data".into());
    }
    let (lc, lp, pb) = (props % 9, props / 9 % 5, props / 45);
    let size = u64::from_le_bytes(data[5..13].try_into().map_err(|_| TRUNCATED)?);
    let known = (size != u64::MAX).then_some(size);
    if known.is_some_and(|n| n > max_out as u64) {
        return Err("the unpacked data is larger than the limit".into());
    }
    let mut rc = RangeDecoder::new(&data[13..])?;

    let mut literal = vec![HALF; 0x300usize << (lc + lp)];
    let mut is_match = [[HALF; 16]; 12];
    let mut is_rep = [HALF; 12];
    let mut is_rep_g0 = [HALF; 12];
    let mut is_rep_g1 = [HALF; 12];
    let mut is_rep_g2 = [HALF; 12];
    let mut is_rep0_long = [[HALF; 16]; 12];
    let mut pos_slot = [[HALF; 64]; 4];
    let mut pos_special = [HALF; 115];
    let mut align = [HALF; 16];
    let mut match_len = LengthDecoder::new();
    let mut rep_len = LengthDecoder::new();

    let mut out: Vec<u8> = Vec::with_capacity(known.unwrap_or(0).min(1 << 26) as usize);
    let (mut rep0, mut rep1, mut rep2, mut rep3) = (0usize, 0usize, 0usize, 0usize);
    let mut state = 0usize;
    let pos_mask = (1usize << pb) - 1;
    let lp_mask = (1usize << lp) - 1;

    loop {
        if known == Some(out.len() as u64) {
            break;
        }
        let pos_state = out.len() & pos_mask;
        if rc.bit(&mut is_match[state][pos_state])? == 0 {
            // a literal byte
            let prev = out.last().copied().unwrap_or(0) as usize;
            let base = 0x300 * (((out.len() & lp_mask) << lc) + (prev >> (8 - lc)));
            let probs = &mut literal[base..base + 0x300];
            let mut symbol = 1usize;
            if state >= 7 {
                let mut match_byte = *out.get(out.len().wrapping_sub(rep0 + 1)).ok_or(CORRUPT)? as usize;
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
                return Err("the unpacked data is larger than the limit".into());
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
        if rc.bit(&mut is_rep[state])? != 0 {
            // repeat one of the last four distances
            if out.is_empty() {
                return Err(CORRUPT.into());
            }
            if rc.bit(&mut is_rep_g0[state])? == 0 {
                if rc.bit(&mut is_rep0_long[state][pos_state])? == 0 {
                    state = if state < 7 { 9 } else { 11 };
                    let byte = *out.get(out.len().wrapping_sub(rep0 + 1)).ok_or(CORRUPT)?;
                    if out.len() >= max_out {
                        return Err("the unpacked data is larger than the limit".into());
                    }
                    out.push(byte);
                    continue;
                }
            } else {
                let dist;
                if rc.bit(&mut is_rep_g1[state])? == 0 {
                    dist = rep1;
                } else {
                    if rc.bit(&mut is_rep_g2[state])? == 0 {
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
            len = rep_len.decode(&mut rc, pos_state)?;
            state = if state < 7 { 8 } else { 11 };
        } else {
            // a new match: length, then distance
            rep3 = rep2;
            rep2 = rep1;
            rep1 = rep0;
            len = match_len.decode(&mut rc, pos_state)?;
            state = if state < 7 { 7 } else { 10 };
            let slot = rc.tree(&mut pos_slot[len.min(3) as usize], 6)?;
            let dist = if slot < 4 {
                slot
            } else {
                let direct_bits = (slot >> 1) - 1;
                let base = (2 | (slot & 1)) << direct_bits;
                if slot < 14 {
                    let offset = (base - slot) as usize;
                    base + rc.reverse_tree(&mut pos_special[offset..], direct_bits)?
                } else {
                    let high = rc.direct(direct_bits - 4)? << 4;
                    base.wrapping_add(high).wrapping_add(rc.reverse_tree(&mut align, 4)?)
                }
            };
            if dist == 0xFFFF_FFFF {
                // end marker
                if known.is_some() {
                    return Err(CORRUPT.into());
                }
                break;
            }
            rep0 = dist as usize;
        }
        let len = len as usize + 2;
        if rep0 >= out.len() {
            return Err(CORRUPT.into());
        }
        if known.is_some_and(|n| out.len() as u64 + len as u64 > n) {
            return Err(CORRUPT.into());
        }
        if out.len() + len > max_out {
            return Err("the unpacked data is larger than the limit".into());
        }
        let start = out.len() - rep0 - 1;
        for k in 0..len {
            let byte = out[start + k];
            out.push(byte);
        }
    }
    // The coder reads a few bytes ahead, so the exact end of the stream is not known.
    Ok(Unpacked { data: out, consumed: None, verified: false })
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
