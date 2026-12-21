//! Finds readable text in a memory dump: plain single-byte text and
//! two-byte (UTF-16, little-endian) text as used by PC firmware.

/// One piece of text found in the data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub offset: usize,
    /// Length in bytes.
    pub len: usize,
    /// Two bytes per character.
    pub wide: bool,
}

impl Found {
    pub fn chars(&self) -> usize {
        if self.wide {
            self.len / 2
        } else {
            self.len
        }
    }
}

/// The scan stops after this many strings so a huge dump cannot use unbounded memory.
pub const MAX_STRINGS: usize = 1_000_000;

fn printable(b: u8) -> bool {
    (0x20..0x7F).contains(&b) || b == b'\t'
}

/// All runs of at least `min_chars` printable characters, sorted by offset.
pub fn find(data: &[u8], min_chars: usize) -> Vec<Found> {
    let min_chars = min_chars.max(1);
    let mut out = Vec::new();
    // single-byte text
    let mut start = None;
    for (i, &b) in data.iter().enumerate() {
        match (printable(b), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s >= min_chars {
                    out.push(Found { offset: s, len: i - s, wide: false });
                }
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start.filter(|s| data.len() - s >= min_chars) {
        out.push(Found { offset: s, len: data.len() - s, wide: false });
    }
    // two-byte text: a printable byte followed by a zero byte, repeated
    let mut i = 0;
    while i + 1 < data.len() {
        if printable(data[i]) && data[i + 1] == 0 {
            let s = i;
            while i + 1 < data.len() && printable(data[i]) && data[i + 1] == 0 {
                i += 2;
            }
            if (i - s) / 2 >= min_chars.max(2) {
                out.push(Found { offset: s, len: i - s, wide: true });
            }
        } else {
            i += 1;
        }
    }
    out.sort_by_key(|f| (f.offset, f.wide));
    out.truncate(MAX_STRINGS);
    out
}

/// The text of a found string, at most `max_chars` characters.
pub fn text(data: &[u8], found: &Found, max_chars: usize) -> String {
    let bytes = data.get(found.offset..found.offset + found.len).unwrap_or(&[]);
    let step = if found.wide { 2 } else { 1 };
    bytes.iter().step_by(step).take(max_chars).map(|&b| if b == b'\t' { ' ' } else { b as char }).collect()
}

/// Whether the string reads like words and not like chance bytes: mostly
/// letters, digits and spaces, with at least three letters in a row.
pub fn looks_like_text(data: &[u8], found: &Found) -> bool {
    let bytes = data.get(found.offset..found.offset + found.len).unwrap_or(&[]);
    let step = if found.wide { 2 } else { 1 };
    let (mut total, mut plain, mut run, mut longest) = (0usize, 0usize, 0usize, 0usize);
    for &b in bytes.iter().step_by(step) {
        total += 1;
        if b.is_ascii_alphanumeric() || b == b' ' {
            plain += 1;
        }
        run = if b.is_ascii_alphabetic() { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest >= 3 && plain * 10 >= total * 7
}

/// Whether the string is more than a character or two repeated, or a short
/// pattern repeated. Such runs come from padding, fill patterns and
/// pictures, not from text. A run of one character counts once, so text
/// with padding behind it is kept.
pub fn varied(data: &[u8], found: &Found) -> bool {
    let bytes = data.get(found.offset..found.offset + found.len).unwrap_or(&[]);
    let chars: Vec<u8> = bytes.iter().step_by(if found.wide { 2 } else { 1 }).copied().collect();
    let n = chars.len();
    let mut seen = [false; 256];
    chars.iter().for_each(|&c| seen[c as usize] = true);
    if seen.iter().filter(|&&s| s).count() < n.min(4) {
        return false;
    }
    !(1..=8).filter(|p| p * 3 <= n).any(|p| (p..n).filter(|&i| chars[i] == chars[i - p]).count() * 10 >= (n - p) * 9)
}

/// Whether the string contains `needle`, ignoring letter case. `needle` must be lower case.
pub fn contains(data: &[u8], found: &Found, needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    let bytes = data.get(found.offset..found.offset + found.len).unwrap_or(&[]);
    let step = if found.wide { 2 } else { 1 };
    let count = bytes.len() / step;
    if count < needle.len() {
        return false;
    }
    (0..=count - needle.len()).any(|at| needle.iter().enumerate().all(|(k, &n)| bytes[(at + k) * step].to_ascii_lowercase() == n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_plain_and_wide_text() {
        let mut d = vec![0xFFu8; 16];
        d.extend(b"bootargs=console=ttyS0");
        d.push(0);
        d.extend(b"abc"); // too short
        d.extend([0x01, 0x02]);
        let wide_at = d.len();
        for c in b"Setup Utility" {
            d.extend([*c, 0]);
        }
        d.extend([0xFF, 0xFF]);
        d.extend(b"tail text");
        let found = find(&d, 4);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!((found[0].offset, found[0].len, found[0].wide), (16, 22, false));
        assert_eq!(text(&d, &found[0], 200), "bootargs=console=ttyS0");
        assert_eq!((found[1].offset, found[1].chars(), found[1].wide), (wide_at, 13, true));
        assert_eq!(text(&d, &found[1], 200), "Setup Utility");
        assert_eq!(text(&d, &found[2], 4), "tail");
        // a longer minimum drops the shorter ones
        assert_eq!(find(&d, 14).len(), 1);
        // chance bytes are not mistaken for words, short paths and settings are kept
        let noise = b"$L!sr'\0xQ<!$'\0<<^b%%\0/etc/passwd\0ipaddr=192.168.1.1\0";
        let kept: Vec<String> = find(noise, 6).iter().filter(|f| looks_like_text(noise, f)).map(|f| text(noise, f, 99)).collect();
        assert_eq!(kept, ["/etc/passwd", "ipaddr=192.168.1.1"]);
        assert!(find(&[], 4).is_empty());
        assert!(find(&[0u8; 64], 4).is_empty());
    }

    #[test]
    fn repeated_characters_and_patterns_are_not_varied() {
        let check = |s: &[u8]| varied(s, &Found { offset: 0, len: s.len(), wide: false });
        for run in [&b"AAAAAAAAAAAA"[..], b"UUUUUUUUUUUUUUUUUUUUUUUUUUUUUUUU", b"0000000000", b"ababababababab", b"xxxxxxxxyyyyyyyy", b"0x00000000", b"abcdabcdabcdabcdabcd", b"0123456701234567012345670123", b"00:00:00:00"] {
            assert!(!check(run), "{}", String::from_utf8_lossy(run));
        }
        for text in [&b"bootargs=console=ttyS0"[..], b"/etc/passwd", b"ipaddr=192.168.1.1", b"Mississippi", b"ttyS0", b"CONFIG          ", b"version 2 AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", b"0123456789ABCDEF", b"The quick brown fox jumps over the lazy dog. The quick brown fox jumps over the lazy dog."] {
            assert!(check(text), "{}", String::from_utf8_lossy(text));
        }
        let wide: Vec<u8> = b"SSSSSSSS".iter().flat_map(|&c| [c, 0]).collect();
        assert!(!varied(&wide, &Found { offset: 0, len: wide.len(), wide: true }));
    }

    #[test]
    fn filter_ignores_case_in_both_kinds() {
        let mut d = b"Admin PassWord: hunter2".to_vec();
        d.push(0xFF);
        let wide_at = d.len();
        for c in b"Boot Password" {
            d.extend([*c, 0]);
        }
        let found = find(&d, 4);
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].offset, wide_at);
        for f in &found {
            assert!(contains(&d, f, b"password"));
            assert!(contains(&d, f, b""));
            assert!(!contains(&d, f, b"passwords"));
        }
        assert!(found.iter().all(|f| looks_like_text(&d, f)));
        assert!(contains(&d, &found[0], b"hunter2"));
        assert!(!contains(&d, &found[1], b"hunter2"));
    }
}
