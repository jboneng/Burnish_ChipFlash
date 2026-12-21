//! Checksum helper: common checksums of a range, a search for where one of
//! them is stored, and writing the new value back after an edit.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algo {
    Crc32,
    Crc32Bzip2,
    Crc32Mpeg2,
    Crc32c,
    Adler32,
    Sum32,
    Crc16Ccitt,
    Crc16Xmodem,
    Crc16Arc,
    Crc16Modbus,
    Sum16,
}

impl Algo {
    pub const ALL: [Algo; 11] = [
        Algo::Crc32,
        Algo::Crc32Bzip2,
        Algo::Crc32Mpeg2,
        Algo::Crc32c,
        Algo::Adler32,
        Algo::Sum32,
        Algo::Crc16Ccitt,
        Algo::Crc16Xmodem,
        Algo::Crc16Arc,
        Algo::Crc16Modbus,
        Algo::Sum16,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Algo::Crc32 => "CRC-32",
            Algo::Crc32Bzip2 => "CRC-32/BZIP2",
            Algo::Crc32Mpeg2 => "CRC-32/MPEG-2",
            Algo::Crc32c => "CRC-32C",
            Algo::Adler32 => "Adler-32",
            Algo::Sum32 => "Sum of bytes, 32-bit",
            Algo::Crc16Ccitt => "CRC-16/CCITT",
            Algo::Crc16Xmodem => "CRC-16/XMODEM",
            Algo::Crc16Arc => "CRC-16/ARC",
            Algo::Crc16Modbus => "CRC-16/MODBUS",
            Algo::Sum16 => "Sum of bytes, 16-bit",
        }
    }

    /// Bytes the stored value takes.
    pub fn width(self) -> usize {
        match self {
            Algo::Crc16Ccitt | Algo::Crc16Xmodem | Algo::Crc16Arc | Algo::Crc16Modbus | Algo::Sum16 => 2,
            _ => 4,
        }
    }

    pub fn compute(self, d: &[u8]) -> u32 {
        match self {
            Algo::Crc32 => crate::codec::crc32(d),
            Algo::Crc32Bzip2 => !crc_forward(d, 32, 0x04C1_1DB7, 0xFFFF_FFFF),
            Algo::Crc32Mpeg2 => crc_forward(d, 32, 0x04C1_1DB7, 0xFFFF_FFFF),
            Algo::Crc32c => !crc_reflected(d, 0x82F6_3B78, 0xFFFF_FFFF),
            Algo::Adler32 => crate::codec::adler32(d),
            Algo::Sum32 => d.iter().fold(0u32, |s, &b| s.wrapping_add(u32::from(b))),
            Algo::Crc16Ccitt => crc_forward(d, 16, 0x1021, 0xFFFF),
            Algo::Crc16Xmodem => crc_forward(d, 16, 0x1021, 0),
            Algo::Crc16Arc => crc_reflected(d, 0xA001, 0),
            Algo::Crc16Modbus => crc_reflected(d, 0xA001, 0xFFFF),
            Algo::Sum16 => d.iter().fold(0u32, |s, &b| s.wrapping_add(u32::from(b))) & 0xFFFF,
        }
    }
}

/// A CRC that takes the most significant bit first.
fn crc_forward(d: &[u8], bits: u32, poly: u32, init: u32) -> u32 {
    let top = 1u32 << (bits - 1);
    let mask = if bits == 32 { u32::MAX } else { (1 << bits) - 1 };
    let mut crc = init;
    for &b in d {
        crc ^= u32::from(b) << (bits - 8);
        for _ in 0..8 {
            crc = if crc & top != 0 { (crc << 1) ^ poly } else { crc << 1 };
        }
        crc &= mask;
    }
    crc
}

/// A CRC that takes the least significant bit first; `poly` is bit-reversed.
fn crc_reflected(d: &[u8], poly: u32, init: u32) -> u32 {
    let mut crc = init;
    for &b in d {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ poly } else { crc >> 1 };
        }
    }
    crc
}

/// A place where the checksum of a range is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub algo: Algo,
    pub at: usize,
    pub big_endian: bool,
}

/// Two-byte values turn up by chance, so they only count this close to the range.
pub const NEAR: usize = 64;

fn stored_bytes(value: u32, width: usize, big_endian: bool) -> Vec<u8> {
    let mut bytes = value.to_le_bytes()[..width].to_vec();
    if big_endian {
        bytes.reverse();
    }
    bytes
}

/// The value stored at a hit, read from the buffer.
pub fn stored(d: &[u8], hit: &Hit) -> Option<u32> {
    let bytes = d.get(hit.at..hit.at + hit.algo.width())?;
    let mut le = [0u8; 4];
    for (i, &b) in bytes.iter().enumerate() {
        le[if hit.big_endian { bytes.len() - 1 - i } else { i }] = b;
    }
    Some(u32::from_le_bytes(le))
}

/// Look for the checksums of `range` stored elsewhere in the buffer, in
/// either byte order. Values that are all one byte (such as 0 or FFFFFFFF)
/// are not searched for: they are everywhere.
pub fn find(d: &[u8], range: Range<usize>) -> Vec<Hit> {
    let Some(data) = d.get(range.clone()) else { return Vec::new() };
    let mut hits = Vec::new();
    for algo in Algo::ALL {
        let width = algo.width();
        let value = algo.compute(data);
        let le = stored_bytes(value, width, false);
        if le.iter().all(|&b| b == le[0]) {
            continue;
        }
        let be = stored_bytes(value, width, true);
        // where to look: everywhere for four-byte values, nearby for two-byte ones
        let (from, to) = if width == 4 { (0, d.len()) } else { (range.start.saturating_sub(NEAR), (range.end + NEAR).min(d.len())) };
        let mut at = from;
        while at + width <= to {
            let outside = at + width <= range.start || at >= range.end;
            if outside {
                let window = &d[at..at + width];
                if window == le.as_slice() {
                    hits.push(Hit { algo, at, big_endian: false });
                } else if window == be.as_slice() {
                    hits.push(Hit { algo, at, big_endian: true });
                }
            }
            at += 1;
        }
    }
    hits.sort_by_key(|h| h.at);
    hits.truncate(200);
    hits
}

/// Write the current checksum of `range` at the hit. False when it does not fit.
pub fn update(d: &mut [u8], hit: &Hit, range: Range<usize>) -> bool {
    let Some(data) = d.get(range) else { return false };
    let bytes = stored_bytes(hit.algo.compute(data), hit.algo.width(), hit.big_endian);
    match d.get_mut(hit.at..hit.at + bytes.len()) {
        Some(slot) => {
            slot.copy_from_slice(&bytes);
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn algorithms_match_their_published_check_values() {
        let d = b"123456789";
        assert_eq!(Algo::Crc32.compute(d), 0xCBF4_3926);
        assert_eq!(Algo::Crc32Bzip2.compute(d), 0xFC89_1918);
        assert_eq!(Algo::Crc32Mpeg2.compute(d), 0x0376_E6E7);
        assert_eq!(Algo::Crc32c.compute(d), 0xE306_9283);
        assert_eq!(Algo::Adler32.compute(d), 0x091E_01DE);
        assert_eq!(Algo::Sum32.compute(d), 0x1DD);
        assert_eq!(Algo::Crc16Ccitt.compute(d), 0x29B1);
        assert_eq!(Algo::Crc16Xmodem.compute(d), 0x31C3);
        assert_eq!(Algo::Crc16Arc.compute(d), 0xBB3D);
        assert_eq!(Algo::Crc16Modbus.compute(d), 0x4B37);
    }

    #[test]
    fn a_stored_checksum_is_found_and_brought_up_to_date() {
        let mut d: Vec<u8> = (0..4096u32).map(|i| (i * 7 + i / 13) as u8).collect();
        let range = 0x100..0x900;
        let crc = Algo::Crc32.compute(&d[range.clone()]);
        d[0x20..0x24].copy_from_slice(&crc.to_be_bytes());
        let modbus = Algo::Crc16Modbus.compute(&d[range.clone()]) as u16;
        d[0x900..0x902].copy_from_slice(&modbus.to_le_bytes());
        let hits = find(&d, range.clone());
        assert!(hits.contains(&Hit { algo: Algo::Crc32, at: 0x20, big_endian: true }));
        assert!(hits.contains(&Hit { algo: Algo::Crc16Modbus, at: 0x900, big_endian: false }));
        let hit = Hit { algo: Algo::Crc32, at: 0x20, big_endian: true };
        assert_eq!(stored(&d, &hit), Some(crc));

        d[0x400] ^= 0x55; // an edit makes the stored value stale
        let now = Algo::Crc32.compute(&d[range.clone()]);
        assert_ne!(stored(&d, &hit), Some(now));
        assert!(update(&mut d, &hit, range.clone()));
        assert_eq!(stored(&d, &hit), Some(now));
        assert_eq!(d[0x20..0x24], now.to_be_bytes());
        // a range outside the buffer finds nothing
        assert!(find(&d, 0..9999).is_empty());
    }
}
