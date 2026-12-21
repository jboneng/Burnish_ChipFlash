//! Small self-contained codecs so the app needs no extra crates:
//! SHA-1, RC4, Base64, zlib/deflate decoding, CRC-32 and a minimal PNG writer.

// ---------------------------------------------------------------- SHA-1

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------- RC4

/// RC4 whose index counters restart at zero on every `apply` call while the
/// permutation carries over (the behaviour the chip list file was written with).
pub struct Rc4 {
    s: [u8; 256],
}

impl Rc4 {
    pub fn new(key: &[u8]) -> Self {
        let mut s = [0u8; 256];
        for (i, v) in s.iter_mut().enumerate() {
            *v = i as u8;
        }
        let mut j: u8 = 0;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
            s.swap(i, j as usize);
        }
        Rc4 { s }
    }

    pub fn apply(&mut self, data: &mut [u8]) {
        let (mut i, mut j) = (0u8, 0u8);
        for b in data.iter_mut() {
            i = i.wrapping_add(1);
            j = j.wrapping_add(self.s[i as usize]);
            self.s.swap(i as usize, j as usize);
            let k = self.s[self.s[i as usize].wrapping_add(self.s[j as usize]) as usize];
            *b ^= k;
        }
    }
}

// ---------------------------------------------------------------- Base64

pub fn base64_decode(text: &str) -> Vec<u8> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for c in text.bytes() {
        if let Some(v) = val(c) {
            acc = (acc << 6) | v;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
            }
        }
    }
    out
}

// ---------------------------------------------------------------- CRC-32 / Adler-32

pub fn crc32(data: &[u8]) -> u32 {
    crc32_update(0xFFFF_FFFF, data) ^ 0xFFFF_FFFF
}

pub fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (n, slot) in t.iter_mut().enumerate() {
            let mut c = n as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
            }
            *slot = c;
        }
        t
    });
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

// ---------------------------------------------------------------- Inflate

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit: u32,
    bits: u32,
}

impl<'a> BitReader<'a> {
    fn need(&mut self, n: u32) -> Result<(), String> {
        while self.bits < n {
            let byte = *self.data.get(self.pos).ok_or("unexpected end of compressed data")?;
            self.pos += 1;
            self.bit |= (byte as u32) << self.bits;
            self.bits += 8;
        }
        Ok(())
    }
    fn get(&mut self, n: u32) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        self.need(n)?;
        let v = self.bit & ((1u32 << n) - 1);
        self.bit >>= n;
        self.bits -= n;
        Ok(v)
    }
    fn align(&mut self) {
        self.bit = 0;
        self.bits = 0;
    }
}

struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Self {
        let mut counts = [0u16; 16];
        for &l in lengths {
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        let mut offs = [0u16; 16];
        for i in 1..16 {
            offs[i] = offs[i - 1] + counts[i - 1];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbols[offs[l as usize] as usize] = s as u16;
                offs[l as usize] += 1;
            }
        }
        Huffman { counts, symbols }
    }

    /// Build a code set read from the data, refusing one no packer would
    /// write: more codes than fit, or gaps that leave some bit patterns
    /// without a meaning (allowed only for a set of at most one code).
    fn checked(lengths: &[u8]) -> Result<Self, String> {
        let used: u32 = lengths.iter().filter(|&&l| l != 0).map(|&l| 1u32 << (15 - l)).sum();
        let codes = lengths.iter().filter(|&&l| l != 0).count();
        if used > 1 << 15 || (used < 1 << 15 && codes > 1) {
            return Err("bad huffman code lengths".into());
        }
        Ok(Self::new(lengths))
    }

    fn decode(&self, br: &mut BitReader) -> Result<u16, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= br.get(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("bad huffman code".into())
    }
}

const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

/// Decode a raw deflate stream.
pub fn inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    inflate_limited(data, usize::MAX).map(|(out, _)| out)
}

/// Decode a raw deflate stream that may be followed by other data. Returns
/// the output and the number of input bytes the stream occupied. Fails when
/// the output would exceed `max_out` bytes.
pub fn inflate_limited(data: &[u8], max_out: usize) -> Result<(Vec<u8>, usize), String> {
    const TOO_BIG: &str = "the unpacked data is larger than the limit";
    let mut out: Vec<u8> = Vec::with_capacity(data.len().saturating_mul(4).min(1 << 16));
    let mut br = BitReader { data, pos: 0, bit: 0, bits: 0 };
    loop {
        let last = br.get(1)?;
        let kind = br.get(2)?;
        match kind {
            0 => {
                br.align();
                if br.pos + 4 > data.len() {
                    return Err("truncated stored block".into());
                }
                let len = u16::from_le_bytes([data[br.pos], data[br.pos + 1]]) as usize;
                br.pos += 4;
                let end = br.pos + len;
                if end > data.len() {
                    return Err("truncated stored block".into());
                }
                if out.len() + len > max_out {
                    return Err(TOO_BIG.into());
                }
                out.extend_from_slice(&data[br.pos..end]);
                br.pos = end;
            }
            1 | 2 => {
                let (lit, dist) = if kind == 1 {
                    let mut l = [0u8; 288];
                    for (i, v) in l.iter_mut().enumerate() {
                        *v = match i {
                            0..=143 => 8,
                            144..=255 => 9,
                            256..=279 => 7,
                            _ => 8,
                        };
                    }
                    (Huffman::new(&l), Huffman::new(&[5u8; 30]))
                } else {
                    let hlit = br.get(5)? as usize + 257;
                    let hdist = br.get(5)? as usize + 1;
                    let hclen = br.get(4)? as usize + 4;
                    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                    let mut cl = [0u8; 19];
                    for &o in ORDER.iter().take(hclen) {
                        cl[o] = br.get(3)? as u8;
                    }
                    let clh = Huffman::checked(&cl)?;
                    let mut lens = vec![0u8; hlit + hdist];
                    let mut i = 0;
                    while i < hlit + hdist {
                        let sym = clh.decode(&mut br)?;
                        match sym {
                            0..=15 => {
                                lens[i] = sym as u8;
                                i += 1;
                            }
                            16 => {
                                let prev = *lens.get(i.wrapping_sub(1)).ok_or("repeat without previous length")?;
                                for _ in 0..3 + br.get(2)? {
                                    if i < lens.len() {
                                        lens[i] = prev;
                                        i += 1;
                                    }
                                }
                            }
                            17 => i += 3 + br.get(3)? as usize,
                            _ => i += 11 + br.get(7)? as usize,
                        }
                    }
                    lens.truncate(hlit + hdist);
                    if lens[256] == 0 {
                        return Err("block without an end code".into());
                    }
                    (Huffman::checked(&lens[..hlit])?, Huffman::checked(&lens[hlit..])?)
                };
                loop {
                    let sym = lit.decode(&mut br)?;
                    if sym < 256 {
                        if out.len() >= max_out {
                            return Err(TOO_BIG.into());
                        }
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let s = (sym - 257) as usize;
                        if s >= 29 {
                            return Err("bad length symbol".into());
                        }
                        let len = LEN_BASE[s] as usize + br.get(LEN_EXTRA[s] as u32)? as usize;
                        let d = dist.decode(&mut br)? as usize;
                        if d >= 30 {
                            return Err("bad distance symbol".into());
                        }
                        let distance = DIST_BASE[d] as usize + br.get(DIST_EXTRA[d] as u32)? as usize;
                        if distance > out.len() {
                            return Err("distance too far back".into());
                        }
                        if out.len() + len > max_out {
                            return Err(TOO_BIG.into());
                        }
                        let start = out.len() - distance;
                        for k in 0..len {
                            let b = out[start + k];
                            out.push(b);
                        }
                    }
                }
            }
            _ => return Err("invalid block type".into()),
        }
        if last == 1 {
            break;
        }
    }
    // The reader takes whole bytes only as needed, so `pos` is the end of the stream.
    Ok((out, br.pos))
}

/// Decode a zlib stream (2-byte header, deflate data, Adler-32).
pub fn zlib_decode(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 6 || (u16::from(data[0]) << 8 | u16::from(data[1])) % 31 != 0 || data[0] & 0x0F != 8 {
        return Err("not a zlib stream".into());
    }
    let out = inflate(&data[2..])?;
    Ok(out)
}

// ---------------------------------------------------------------- PNG writer

/// Encode RGBA pixels as a PNG (uncompressed deflate blocks, always valid).
pub fn png_encode(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
    for row in rgba.chunks(width as usize * 4) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    if chunks.peek().is_none() {
        z.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    while let Some(c) = chunks.next() {
        let last = chunks.peek().is_none();
        z.push(if last { 1 } else { 0 });
        let len = c.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(c);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut chunk = |kind: &[u8; 4], body: &[u8]| {
        png.extend_from_slice(&(body.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(body);
        png.extend_from_slice(&c);
        png.extend_from_slice(&crc32(&c).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    png
}

/// Copy `data` over `buffer` starting at `offset`, leaving everything else as
/// it is. Returns how many bytes ended up different. Nothing is changed when
/// the data is empty or does not fit.
pub fn place(buffer: &mut [u8], offset: usize, data: &[u8]) -> Result<usize, String> {
    if data.is_empty() {
        return Err("That file is empty. Nothing was changed.".into());
    }
    if offset >= buffer.len() {
        return Err(format!("{offset:06X} is past the end of the buffer. Nothing was changed."));
    }
    let room = buffer.len() - offset;
    if data.len() > room {
        return Err(format!("The file does not fit: placed at {offset:06X} it would run {} bytes past the end of the buffer. Nothing was changed.", data.len() - room));
    }
    let target = &mut buffer[offset..offset + data.len()];
    let changed = target.iter().zip(data).filter(|(a, b)| a != b).count();
    target.copy_from_slice(data);
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn place_overwrites_only_its_own_range() {
        let mut buffer = vec![0xFF; 8];
        assert_eq!(place(&mut buffer, 2, &[1, 0xFF, 3]), Ok(2));
        assert_eq!(buffer, [0xFF, 0xFF, 1, 0xFF, 3, 0xFF, 0xFF, 0xFF]);
        // up to the last byte is fine; one more is not, and changes nothing
        assert_eq!(place(&mut buffer, 6, &[7, 8]), Ok(2));
        let before = buffer.clone();
        assert!(place(&mut buffer, 7, &[9, 9]).is_err());
        assert!(place(&mut buffer, 8, &[9]).is_err());
        assert!(place(&mut buffer, 0, &[]).is_err());
        assert_eq!(buffer, before);
    }
    #[test]
    fn sha1_abc() {
        let h = sha1(b"abc");
        assert_eq!(h[0], 0xA9);
        assert_eq!(h[19], 0x9D);
    }
}
