//! Simple changes applied to a range of bytes, to undo the light scrambling
//! and packing that custom formats use: XOR with a key, arithmetic on each
//! byte, reordering, and run-length packing.

/// How run-length packed data is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runs {
    /// A control byte: 0 to 127 copies that many bytes plus one, 129 to 255
    /// repeats the next byte 257 minus that many times.
    PackBits,
    /// A count, then the value to repeat.
    CountValue,
    /// A value, then how often to repeat it.
    ValueCount,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// XOR with a key that repeats.
    Xor(Vec<u8>),
    Add(u8),
    Not,
    /// Rotate each byte left by this many bits.
    RotateLeft(u32),
    /// Reverse the order of every group of this many bytes.
    Swap(usize),
    /// Swap the two halves of each byte.
    Nibbles,
    /// Reverse the order of the bits in each byte.
    BitReverse,
    /// Unpack run-length data whose values are this many bytes wide.
    Unpack(Runs, usize),
}

/// The steps that can be given, one per line.
pub const HELP: &str = "xor <hex bytes> (a key that repeats), add <hex byte>, sub <hex byte>, not, rol <bits>, ror <bits>, swap <2|3|4|8> (reverse each group of bytes), nibbles (swap the halves of each byte), bitrev (reverse the bits of each byte), unrle packbits, unrle count-value [value bytes], unrle value-count [value bytes]";

/// Unpacking stops with an error past this size.
pub const MAX_OUTPUT: usize = 64 << 20;

fn hex_bytes(words: &[&str]) -> Result<Vec<u8>, String> {
    let digits: String = words.iter().map(|w| w.trim_start_matches("0x").trim_start_matches("0X")).collect();
    if digits.is_empty() || digits.len() % 2 != 0 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("give bytes as pairs of hex digits, such as 5A or A1 B2 C3".into());
    }
    Ok((0..digits.len()).step_by(2).map(|i| u8::from_str_radix(&digits[i..i + 2], 16).unwrap_or(0)).collect())
}

/// Read one step, such as `xor 5A` or `unrle packbits`.
pub fn parse(line: &str) -> Result<Step, String> {
    let lower = line.trim().to_ascii_lowercase();
    let words: Vec<&str> = lower.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty()).collect();
    let Some((&name, rest)) = words.split_first() else { return Err("the step is empty".into()) };
    let one_byte = || hex_bytes(rest).ok().filter(|b| b.len() == 1 && rest.len() == 1).map(|b| b[0]).ok_or(format!("{name} needs one byte in hex, such as {name} 10"));
    let bits = || rest.first().and_then(|w| w.parse::<u32>().ok()).filter(|n| (1..8).contains(n)).filter(|_| rest.len() == 1).ok_or(format!("{name} needs a number of bits from 1 to 7"));
    let plain = |step: Step| if rest.is_empty() { Ok(step) } else { Err(format!("{name} takes nothing after it")) };
    match name {
        "xor" => hex_bytes(rest).map(Step::Xor).map_err(|e| format!("xor needs a key: {e}")),
        "add" => one_byte().map(Step::Add),
        "sub" => one_byte().map(|b| Step::Add(b.wrapping_neg())),
        "not" => plain(Step::Not),
        "rol" => bits().map(Step::RotateLeft),
        "ror" => bits().map(|n| Step::RotateLeft(8 - n)),
        "swap" => match rest {
            [n] if matches!(*n, "2" | "3" | "4" | "8") => Ok(Step::Swap(n.parse().unwrap_or(2))),
            _ => Err("swap needs the size of the groups: 2, 3, 4 or 8".into()),
        },
        "nibbles" => plain(Step::Nibbles),
        "bitrev" => plain(Step::BitReverse),
        "unrle" => {
            let runs = match rest.first().copied() {
                Some("packbits") => Runs::PackBits,
                Some("count-value") => Runs::CountValue,
                Some("value-count") => Runs::ValueCount,
                _ => return Err("unrle needs the layout: packbits, count-value or value-count".into()),
            };
            let unit = match rest.get(1) {
                None => 1,
                Some(w) if runs != Runs::PackBits && rest.len() == 2 => w.parse::<usize>().ok().filter(|n| (1..=4).contains(n)).ok_or("the size of a value is 1 to 4 bytes")?,
                Some(_) => return Err("too much after unrle; the size of a value can follow count-value and value-count".into()),
            };
            Ok(Step::Unpack(runs, unit))
        }
        other => Err(format!("\"{other}\" is not a known step. The steps are: {HELP}")),
    }
}

/// Read a list of steps. Empty lines are skipped.
pub fn parse_all<'a>(lines: impl IntoIterator<Item = &'a str>) -> Result<Vec<Step>, String> {
    let steps: Vec<Step> = lines.into_iter().filter(|l| !l.trim().is_empty()).map(|l| parse(l).map_err(|e| format!("\"{}\": {e}", l.trim()))).collect::<Result<_, _>>()?;
    if steps.is_empty() {
        return Err(format!("No steps were given. The steps are: {HELP}"));
    }
    Ok(steps)
}

fn unpack(d: &[u8], runs: Runs, unit: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let push = |out: &mut Vec<u8>, value: &[u8], times: usize| {
        if out.len() + value.len() * times > MAX_OUTPUT {
            return Err(format!("the result grows past {} MB; this is probably not data packed this way", MAX_OUTPUT >> 20));
        }
        (0..times).for_each(|_| out.extend_from_slice(value));
        Ok(())
    };
    let mut i = 0;
    match runs {
        Runs::PackBits => {
            while i < d.len() {
                let control = d[i] as usize;
                i += 1;
                if control < 128 {
                    let end = (i + control + 1).min(d.len());
                    push(&mut out, &d[i..end], 1)?;
                    i = end;
                } else if control > 128 && i < d.len() {
                    push(&mut out, &d[i..i + 1], 257 - control)?;
                    i += 1;
                }
            }
        }
        // a group that is cut short at the end is left out
        Runs::CountValue => {
            while i + 1 + unit <= d.len() {
                push(&mut out, &d[i + 1..i + 1 + unit], d[i] as usize)?;
                i += 1 + unit;
            }
        }
        Runs::ValueCount => {
            while i + unit + 1 <= d.len() {
                push(&mut out, &d[i..i + unit], d[i + unit] as usize)?;
                i += unit + 1;
            }
        }
    }
    Ok(out)
}

/// Apply the steps in order.
pub fn apply(steps: &[Step], mut data: Vec<u8>) -> Result<Vec<u8>, String> {
    for step in steps {
        match step {
            Step::Xor(key) => data.iter_mut().enumerate().for_each(|(i, b)| *b ^= key[i % key.len()]),
            Step::Add(n) => data.iter_mut().for_each(|b| *b = b.wrapping_add(*n)),
            Step::Not => data.iter_mut().for_each(|b| *b = !*b),
            Step::RotateLeft(n) => data.iter_mut().for_each(|b| *b = b.rotate_left(*n)),
            Step::Swap(n) => data.chunks_exact_mut(*n).for_each(<[u8]>::reverse),
            Step::Nibbles => data.iter_mut().for_each(|b| *b = b.rotate_left(4)),
            Step::BitReverse => data.iter_mut().for_each(|b| *b = b.reverse_bits()),
            Step::Unpack(runs, unit) => data = unpack(&data, *runs, *unit)?,
        }
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(steps: &[&str], data: &[u8]) -> Vec<u8> {
        apply(&parse_all(steps.iter().copied()).unwrap(), data.to_vec()).unwrap()
    }

    #[test]
    fn bytes_are_changed_one_step_after_another() {
        assert_eq!(run(&["xor 5A"], &[0x5A, 0x00, 0xFF]), [0x00, 0x5A, 0xA5]);
        assert_eq!(run(&["xor 01 02, 03"], &[0, 0, 0, 0]), [1, 2, 3, 1]);
        assert_eq!(run(&["add 10", "sub 0x11"], &[0x00, 0xFF]), [0xFF, 0xFE]);
        assert_eq!(run(&["not"], &[0x0F]), [0xF0]);
        assert_eq!(run(&["rol 1"], &[0x81]), [0x03]);
        assert_eq!(run(&["rol 3", "ror 3"], &[0x9C]), [0x9C]);
        assert_eq!(run(&["swap 2"], &[1, 2, 3, 4, 5]), [2, 1, 4, 3, 5]);
        assert_eq!(run(&["swap 4"], &[1, 2, 3, 4]), [4, 3, 2, 1]);
        assert_eq!(run(&["nibbles"], &[0x1F]), [0xF1]);
        assert_eq!(run(&["bitrev"], &[0x01, 0xC0]), [0x80, 0x03]);
        // steps run in the order given
        assert_eq!(run(&["xor FF", "", "unrle count-value"], &[0xFD, 0x55]), [0xAA, 0xAA]);
    }

    #[test]
    fn run_length_data_is_unpacked() {
        assert_eq!(run(&["unrle packbits"], &[0xFE, 0xAA, 0x02, 0x80, 0x00, 0x2A, 0x80, 0xFD, 0x11]), [0xAA, 0xAA, 0xAA, 0x80, 0x00, 0x2A, 0x11, 0x11, 0x11, 0x11]);
        assert_eq!(run(&["unrle count-value"], &[3, 7, 0, 9, 1, 8, 5]), [7, 7, 7, 8]);
        assert_eq!(run(&["unrle value-count"], &[7, 3, 8, 1]), [7, 7, 7, 8]);
        assert_eq!(run(&["unrle count-value 2"], &[2, 0x34, 0x12, 1, 0xCD, 0xAB]), [0x34, 0x12, 0x34, 0x12, 0xCD, 0xAB]);
        // literal data cut short at the end is kept as far as it goes
        assert_eq!(run(&["unrle packbits"], &[0x05, 1, 2]), [1, 2]);
        // data that keeps growing is stopped
        let steps = parse_all(["unrle count-value", "unrle count-value", "unrle count-value", "unrle count-value"]).unwrap();
        assert!(apply(&steps, vec![0xFF; 1 << 16]).is_err());
    }

    #[test]
    fn mistakes_in_steps_are_explained() {
        for bad in ["xor", "xor 5", "xor zz", "add 1 2", "rol 8", "rol", "swap 5", "not 1", "unrle", "unrle packbits 2", "unrle count-value 9", "shuffle"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse_all(["", "  "]).is_err());
        assert!(parse_all(["xor 5A", "shuffle"]).unwrap_err().contains("\"shuffle\""));
        assert_eq!(parse("  XOR 0xA1 b2 ").unwrap(), Step::Xor(vec![0xA1, 0xB2]));
        assert_eq!(parse("unrle value-count 3").unwrap(), Step::Unpack(Runs::ValueCount, 3));
    }
}
