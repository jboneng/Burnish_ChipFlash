//! Comparing two dumps: where they differ, as a list of areas.

use std::ops::Range;

/// Differing areas closer together than this are listed as one.
pub const JOIN_GAP: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    /// Areas that differ, in order. An area may hold a few equal bytes
    /// between differing ones.
    pub areas: Vec<Range<usize>>,
    /// How many bytes differ within the length both sides share.
    pub bytes: usize,
    /// The length both sides share.
    pub common: usize,
    /// Lengths of the two sides.
    pub lens: (usize, usize),
}

impl Diff {
    /// Index of the first area that starts after `offset`.
    pub fn next_after(&self, offset: usize) -> Option<usize> {
        let i = self.areas.partition_point(|a| a.start <= offset);
        (i < self.areas.len()).then_some(i)
    }

    /// Index of the last area that starts before `offset`.
    pub fn last_before(&self, offset: usize) -> Option<usize> {
        self.areas.partition_point(|a| a.start < offset).checked_sub(1)
    }
}

/// Compare two buffers. Bytes past the end of the shorter one are not
/// counted; the caller reports the difference in length.
pub fn diff(a: &[u8], b: &[u8]) -> Diff {
    let common = a.len().min(b.len());
    let mut areas: Vec<Range<usize>> = Vec::new();
    let mut bytes = 0;
    const BLOCK: usize = 4096;
    let mut at = 0;
    while at < common {
        let end = (at + BLOCK).min(common);
        // whole blocks that match are skipped without looking at each byte
        if a[at..end] != b[at..end] {
            for i in at..end {
                if a[i] != b[i] {
                    bytes += 1;
                    match areas.last_mut() {
                        Some(last) if i <= last.end + JOIN_GAP => last.end = i + 1,
                        _ => areas.push(i..i + 1),
                    }
                }
            }
        }
        at = end;
    }
    Diff { areas, bytes, common, lens: (a.len(), b.len()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differences_are_grouped_into_areas() {
        let a = vec![0u8; 20_000];
        let mut b = a.clone();
        b[10] = 1;
        b[12] = 1; // two bytes on, same area
        b[30] = 1; // further than the joining gap: a new area
        b[9_000] = 1;
        b.extend([7, 7, 7]);
        let d = diff(&a, &b);
        assert_eq!(d.areas, [10..13, 30..31, 9_000..9_001]);
        assert_eq!(d.bytes, 4);
        assert_eq!(d.common, 20_000);
        assert_eq!(d.lens, (20_000, 20_003));
        assert_eq!(d.next_after(10), Some(1));
        assert_eq!(d.next_after(9_000), None);
        assert_eq!(d.last_before(30), Some(0));
        assert_eq!(d.last_before(10), None);
        assert_eq!(diff(&a, &a).areas, []);
    }
}
