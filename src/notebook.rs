//! Board notebook: one folder per device, holding its dumps, free-form
//! notes, a list of the chips on the board, and any photos put there.

use std::path::{Path, PathBuf};

const NOTES_FILE: &str = "notes.md";
const CHIPS_FILE: &str = "chips.tsv";

/// One chip on the board.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChipRow {
    /// Where it is on the board, such as "U4".
    pub place: String,
    pub part: String,
    pub notes: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Dump,
    Picture,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub kind: FileKind,
}

pub struct Notebook {
    pub dir: PathBuf,
    pub notes: String,
    pub chips: Vec<ChipRow>,
}

fn clean(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

fn kind_of(name: &str) -> FileKind {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "bin" | "rom" | "hex" | "eep" | "ihx" | "img" => FileKind::Dump,
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "heic" => FileKind::Picture,
        _ => FileKind::Other,
    }
}

impl Notebook {
    /// Open the notebook kept in `dir`. A folder that has none yet becomes one
    /// when something is first saved.
    pub fn open(dir: &Path) -> Result<Notebook, String> {
        if !dir.is_dir() {
            return Err(format!("{} is not a folder.", dir.display()));
        }
        let notes = std::fs::read_to_string(dir.join(NOTES_FILE)).unwrap_or_default().replace("\r\n", "\n");
        let chips = std::fs::read_to_string(dir.join(CHIPS_FILE))
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .map(|l| {
                let mut p = l.split('\t');
                ChipRow { place: p.next().unwrap_or("").into(), part: p.next().unwrap_or("").into(), notes: p.next().unwrap_or("").into() }
            })
            .collect();
        Ok(Notebook { dir: dir.to_path_buf(), notes, chips })
    }

    /// The device's name: the folder's name.
    pub fn name(&self) -> String {
        self.dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| self.dir.display().to_string())
    }

    /// Write the notes and the chip list to the folder.
    pub fn save(&self) -> Result<(), String> {
        let write = |name: &str, text: String| std::fs::write(self.dir.join(name), text).map_err(|e| format!("Cannot write {name} in {}: {e}", self.dir.display()));
        write(NOTES_FILE, self.notes.clone())?;
        let mut chips = String::from("# place on the board, part, notes\n");
        for c in &self.chips {
            chips += &format!("{}\t{}\t{}\n", clean(&c.place), clean(&c.part), clean(&c.notes));
        }
        write(CHIPS_FILE, chips)
    }

    /// The files in the folder, newest dumps first, without the notebook's own two files.
    pub fn files(&self) -> Vec<Entry> {
        let mut entries: Vec<Entry> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                let name = e.file_name().to_string_lossy().to_string();
                (meta.is_file() && name != NOTES_FILE && name != CHIPS_FILE && !name.ends_with(".notes.txt")).then(|| Entry { kind: kind_of(&name), size: meta.len(), name })
            })
            .collect();
        entries.sort_by(|a, b| (a.kind as u8).cmp(&(b.kind as u8)).then(b.name.cmp(&a.name)));
        entries
    }

    /// Save a dump into the folder under a dated name. Nothing is overwritten.
    pub fn save_dump(&self, chip_name: &str, data: &[u8], now: std::time::SystemTime) -> Result<PathBuf, String> {
        let secs = now.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let chip: String = chip_name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
        let stem = format!("{}_{}", crate::backup::utc_stamp(secs), if chip.is_empty() { "dump" } else { &chip });
        let mut path = self.dir.join(format!("{stem}.bin"));
        let mut n = 2;
        while path.exists() {
            path = self.dir.join(format!("{stem}_{n}.bin"));
            n += 1;
        }
        std::fs::write(&path, data).map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notebook_keeps_notes_chips_and_dumps() {
        let dir = std::env::temp_dir().join(format!("burnish-notebook-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut book = Notebook::open(&dir).unwrap();
        assert!(book.notes.is_empty() && book.chips.is_empty() && book.files().is_empty());
        book.notes = "Pin 1 of J3 is ground.\nSerial at 115200.".into();
        book.chips.push(ChipRow { place: "U4".into(), part: "W25Q64".into(), notes: "main\tflash".into() });
        book.save().unwrap();
        let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let first = book.save_dump("W25Q64 (3.3V)", &[1, 2, 3], when).unwrap();
        let second = book.save_dump("W25Q64 (3.3V)", &[4, 5], when).unwrap();
        assert_ne!(first, second);
        std::fs::write(dir.join("board.jpg"), [0u8; 10]).unwrap();
        std::fs::write(dir.join("readme.txt"), "x").unwrap();

        let again = Notebook::open(&dir).unwrap();
        assert_eq!(again.notes, book.notes);
        assert_eq!(again.chips, [ChipRow { place: "U4".into(), part: "W25Q64".into(), notes: "main flash".into() }]);
        let files = again.files();
        assert_eq!(files.iter().map(|f| f.kind).collect::<Vec<_>>(), [FileKind::Dump, FileKind::Dump, FileKind::Picture, FileKind::Other]);
        assert!(files[0].name.ends_with("W25Q64__3_3V__2.bin"), "{}", files[0].name);
        assert_eq!(std::fs::read(&first).unwrap(), [1, 2, 3]);
        assert!(Notebook::open(&dir.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
