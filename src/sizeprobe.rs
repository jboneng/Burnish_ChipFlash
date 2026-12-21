//! Working out the size of an unmarked I2C memory by reading it: where the
//! contents start to repeat is where its addresses wrap around. Nothing is
//! written to the chip.

type Res<T> = Result<T, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// Size in bytes, when it could be worked out.
    pub size: Option<u64>,
    pub lines: Vec<String>,
}

/// The usual part name for a memory of this size.
pub fn part_name(size: u64) -> Option<&'static str> {
    Some(match size {
        128 => "24C01",
        256 => "24C02",
        512 => "24C04",
        1024 => "24C08",
        2048 => "24C16",
        4096 => "24C32",
        8192 => "24C64",
        16384 => "24C128",
        32768 => "24C256",
        65536 => "24C512",
        131072 => "24CM01",
        _ => return None,
    })
}

fn uniform(d: &[u8]) -> bool {
    d.iter().all(|&b| b == d[0])
}

fn finish(size: u64, wide: bool, mut lines: Vec<String>) -> Report {
    let part = part_name(size).map(|p| format!(", like a {p}")).unwrap_or_default();
    lines.push(format!("Looks like a {} memory with a {} address{part}.", crate::chipdb::human_size(size), if wide { "two-byte" } else { "one-byte" }));
    lines.push("This is worked out from where the contents repeat, so check it against what the board needs before writing.".into());
    Report { size: Some(size), lines }
}

/// Probe the memory at 7-bit address `base`. `answers` tells whether a device
/// address acknowledges; `read` sets the address pointer with the given bytes
/// and reads.
pub fn probe(base: u8, answers: &mut dyn FnMut(u8) -> Res<bool>, read: &mut dyn FnMut(u8, &[u8], usize) -> Res<Vec<u8>>) -> Res<Report> {
    if !answers(base)? {
        return Err(format!("No device answered at I2C address 0x{base:02X}."));
    }
    let mut lines = Vec::new();
    // With a one-byte address, setting the pointer to 0 always reads the same
    // bytes. A two-byte memory takes that byte as half an address and keeps
    // counting on, so each reading differs.
    let first = read(base, &[0], 256)?;
    let again = read(base, &[0], 256)?;
    let upper = read(base, &[0x80], 16)?;
    if uniform(&first) && uniform(&again) && first[0] == again[0] {
        return Ok(Report {
            size: None,
            lines: vec![format!("The memory reads as all {:02X} from the start, so its size cannot be told by reading. Nothing was written.", first[0])],
        });
    }
    let narrow = first == again && upper == first[0x80..0x90];
    if narrow {
        if first[..128] == first[128..] {
            return Ok(finish(128, false, lines));
        }
        // larger one-byte memories answer on several device addresses in a row
        let mut blocks = 1u8;
        while blocks < 8 && base & (blocks * 2 - 1) == 0 {
            let mut all = true;
            for a in base + blocks..base + blocks * 2 {
                all &= answers(a)?;
            }
            if !all {
                break;
            }
            blocks *= 2;
        }
        if blocks > 1 {
            let second = read(base + 1, &[0], 256)?;
            if second == first {
                lines.push(format!("The same contents answer at {blocks} device addresses, so the address pins of this memory seem not to be connected."));
                blocks = 1;
            } else {
                lines.push(format!("It answers at {blocks} device addresses in a row, 0x{base:02X} to 0x{:02X}.", base + blocks - 1));
            }
        }
        return Ok(finish(256 * u64::from(blocks), false, lines));
    }
    // Two-byte address: find the smallest step after which the start comes back.
    let at = |read: &mut dyn FnMut(u8, &[u8], usize) -> Res<Vec<u8>>, offset: u32| read(base, &[(offset >> 8) as u8, offset as u8], 32);
    let mut reference = at(read, 0)?;
    let mut shift = 0u32;
    if uniform(&reference) {
        // look a little further in for bytes that can be told apart
        for candidate in [0x20u32, 0x40, 0x80] {
            let r = at(read, candidate)?;
            if !uniform(&r) {
                reference = r;
                shift = candidate;
                break;
            }
        }
        if uniform(&reference) {
            return Ok(Report { size: None, lines: vec!["The start of the memory is blank, so its size cannot be told by reading. Nothing was written.".into()] });
        }
    }
    if at(read, shift)? != reference {
        return Err("The memory gave different answers to the same question. Check the connection and try again.".into());
    }
    for bits in 8..16u32 {
        let size = 1u32 << bits;
        if at(read, size + shift)? == reference {
            return Ok(finish(u64::from(size), true, lines));
        }
    }
    // no repeat within 64 KB: one more device address may hold a second half
    let mut size = 65536u64;
    if base & 1 == 0 && answers(base + 1)? && read(base + 1, &[(shift >> 8) as u8, shift as u8], 32)? != reference {
        size *= 2;
        lines.push(format!("A second half answers at device address 0x{:02X}.", base + 1));
    }
    Ok(finish(size, true, lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pretend memory: `size` bytes, `wide` for a two-byte address.
    struct Chip {
        data: Vec<u8>,
        wide: bool,
        pointer: usize,
        writes: usize,
    }

    impl Chip {
        fn new(size: usize, wide: bool) -> Chip {
            Chip { data: (0..size).map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[3] ^ (i >> 3) as u8).collect(), wide, pointer: 0, writes: 0 }
        }
        /// Device addresses this memory answers on, counted from 0x50.
        fn blocks(&self) -> u8 {
            if self.wide {
                (self.data.len() / 65536).max(1) as u8
            } else {
                (self.data.len() / 256).max(1) as u8
            }
        }
        fn read(&mut self, dev: u8, ptr: &[u8], len: usize) -> Vec<u8> {
            let block = usize::from(dev - 0x50);
            if self.wide {
                match ptr {
                    [hi] => self.pointer = (usize::from(*hi) << 8) | (self.pointer & 0xFF),
                    [hi, lo] => self.pointer = (usize::from(*hi) << 8) | usize::from(*lo),
                    _ => {}
                }
                self.pointer = (self.pointer & 0xFFFF) | (block << 16);
            } else {
                match ptr {
                    [a] => self.pointer = usize::from(*a),
                    // a second byte would be data: this must never happen to a small memory
                    [_, _] => self.writes += 1,
                    _ => {}
                }
                self.pointer = (self.pointer & 0xFF) | (block << 8);
            }
            let size = self.data.len();
            (0..len)
                .map(|_| {
                    let b = self.data[self.pointer % size];
                    self.pointer += 1;
                    b
                })
                .collect()
        }
    }

    fn run(chip: &mut Chip) -> Report {
        let blocks = chip.blocks();
        let cell = std::cell::RefCell::new(chip);
        let report = probe(0x50, &mut |a| Ok((0x50..0x50 + blocks).contains(&a)), &mut |dev, ptr, len| Ok(cell.borrow_mut().read(dev, ptr, len))).unwrap();
        assert_eq!(cell.borrow().writes, 0, "a small memory was sent two address bytes");
        report
    }

    #[test]
    fn sizes_of_common_memories_are_found() {
        for (size, wide) in [(128, false), (256, false), (512, false), (2048, false), (4096, true), (8192, true), (32768, true), (65536, true), (131072, true)] {
            let report = run(&mut Chip::new(size, wide));
            assert_eq!(report.size, Some(size as u64), "{size} {wide}: {:?}", report.lines);
        }
        assert!(run(&mut Chip::new(4096, true)).lines.iter().any(|l| l.contains("24C32")));
    }

    #[test]
    fn a_blank_memory_is_left_alone() {
        let mut blank = Chip::new(256, false);
        blank.data.fill(0xFF);
        let report = run(&mut blank);
        assert_eq!(report.size, None);
        assert!(report.lines[0].contains("Nothing was written"));
        assert!(probe(0x50, &mut |_| Ok(false), &mut |_, _, _| Ok(vec![])).is_err());
    }
}
