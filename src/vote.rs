//! Vote read: several readings of the same chip combined byte by byte, so
//! that a flaky connection shows up instead of ending up in the dump.

use std::ops::Range;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Voted {
    pub data: Vec<u8>,
    /// Areas where the readings did not all agree.
    pub unstable: Vec<Range<usize>>,
    /// Bytes on which the readings did not all agree.
    pub disputed: usize,
    /// Disputed bytes where no value had more than half of the readings.
    pub undecided: usize,
}

/// Take the most common value of each byte across `reads`, which must all be
/// the same length. Where no value has a majority, the first reading's is kept.
pub fn combine(reads: &[Vec<u8>]) -> Voted {
    let Some(first) = reads.first() else { return Voted::default() };
    let mut out = Voted { data: first.clone(), ..Voted::default() };
    const BLOCK: usize = 4096;
    let len = first.len();
    let mut at = 0;
    while at < len {
        let end = (at + BLOCK).min(len);
        if reads[1..].iter().any(|r| r[at..end] != first[at..end]) {
            for i in at..end {
                if reads[1..].iter().all(|r| r[i] == first[i]) {
                    continue;
                }
                out.disputed += 1;
                match out.unstable.last_mut() {
                    Some(last) if i <= last.end + 16 => last.end = i + 1,
                    _ => out.unstable.push(i..i + 1),
                }
                let mut best = (first[i], 0);
                for r in reads {
                    let count = reads.iter().filter(|o| o[i] == r[i]).count();
                    if count > best.1 {
                        best = (r[i], count);
                    }
                }
                if best.1 * 2 > reads.len() {
                    out.data[i] = best.0;
                } else {
                    out.undecided += 1;
                }
            }
        }
        at = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_majority_wins_and_trouble_is_reported() {
        let good: Vec<u8> = (0..10_000u32).map(|i| i as u8).collect();
        let (mut a, mut b, mut c) = (good.clone(), good.clone(), good.clone());
        a[5] = 0xEE; // one reading wrong: outvoted
        b[6] = 0xEE;
        a[9_000] = 1; // all three differ: no majority, first reading kept
        b[9_000] = 2;
        c[9_000] = 3;
        let v = combine(&[a, b, c]);
        assert_eq!(v.data[..9_000], good[..9_000]);
        assert_eq!(v.data[9_000], 1);
        assert_eq!(v.unstable, [5..7, 9_000..9_001]);
        assert_eq!((v.disputed, v.undecided), (3, 1));
        let clean = combine(&[good.clone(), good.clone(), good.clone()]);
        assert_eq!((clean.data, clean.disputed), (good, 0));
    }
}
