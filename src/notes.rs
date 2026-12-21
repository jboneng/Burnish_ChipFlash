//! Notes on a dump: named, coloured areas with free text, kept in a small
//! text file next to the dump.

use std::path::{Path, PathBuf};

/// Colours an area can be marked with: name and RGB.
pub const COLORS: [(&str, [u8; 3]); 6] = [
    ("Green", [0x2F, 0xA8, 0x6B]),
    ("Purple", [0xA0, 0x6C, 0xE8]),
    ("Pink", [0xE5, 0x5C, 0xA2]),
    ("Yellow", [0xD4, 0xB1, 0x06]),
    ("Brown", [0xB0, 0x72, 0x4A]),
    ("Red", [0xE0, 0x52, 0x52]),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub offset: usize,
    /// Length in bytes; 1 for a bookmark.
    pub len: usize,
    pub name: String,
    /// Index into `COLORS`.
    pub color: usize,
    pub text: String,
}

const HEADER: &str = "# Burnish ChipFlash notes: offset, length (both hex), colour, name, text";

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "")
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

pub fn to_text(notes: &[Note]) -> String {
    let mut t = format!("{HEADER}\n");
    for n in notes {
        t += &format!("{:X}\t{:X}\t{}\t{}\t{}\n", n.offset, n.len, COLORS[n.color.min(COLORS.len() - 1)].0, escape(&n.name), escape(&n.text));
    }
    t
}

/// Read notes back. Lines that do not parse are skipped.
pub fn parse(text: &str) -> Vec<Note> {
    let mut notes = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(5, '\t');
        let (Some(offset), Some(len), Some(color), Some(name)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { continue };
        let (Ok(offset), Ok(len)) = (usize::from_str_radix(offset, 16), usize::from_str_radix(len, 16)) else { continue };
        notes.push(Note {
            offset,
            len: len.max(1),
            name: unescape(name),
            color: COLORS.iter().position(|c| c.0.eq_ignore_ascii_case(color)).unwrap_or(0),
            text: unescape(parts.next().unwrap_or("")),
        });
    }
    notes.sort_by_key(|n| n.offset);
    notes
}

/// The notes file that belongs to a dump: `dump.bin` -> `dump.bin.notes.txt`.
pub fn file_for(dump: &Path) -> PathBuf {
    let mut name = dump.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".notes.txt");
    dump.with_file_name(name)
}

/// Notes saved next to `dump`, or none.
pub fn load(dump: &Path) -> Vec<Note> {
    std::fs::read_to_string(file_for(dump)).map(|t| parse(&t)).unwrap_or_default()
}

/// Save the notes next to `dump`. With no notes left, the file is removed.
pub fn save(dump: &Path, notes: &[Note]) -> Result<(), String> {
    let path = file_for(dump);
    if notes.is_empty() {
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("Cannot remove {}: {e}", path.display()))?;
        }
        return Ok(());
    }
    std::fs::write(&path, to_text(notes)).map_err(|e| format!("Cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_survive_saving_and_loading() {
        let notes = vec![
            Note { offset: 0x1000, len: 0x200, name: "Boot\tloader".into(), color: 1, text: "line one\nline two \\ done".into() },
            Note { offset: 0x80000, len: 1, name: String::new(), color: 5, text: String::new() },
        ];
        let text = to_text(&notes);
        assert!(text.starts_with('#'));
        assert_eq!(parse(&text), notes);
        // broken lines are skipped, unknown colours fall back to the first
        assert_eq!(parse("zz\t1\tGreen\tx\ty\n10\t0\tMauve\tname\n"), [Note { offset: 0x10, len: 1, name: "name".into(), color: 0, text: String::new() }]);
        assert_eq!(file_for(Path::new("a/dump.bin")), Path::new("a/dump.bin.notes.txt"));
    }
}
