//! Automatic backups: a copy of the chip is saved before it is erased or
//! written, so a mistake can be undone.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// What happened to a backup.
#[derive(Debug, PartialEq, Eq)]
pub enum Stored {
    /// A new file was written.
    New(PathBuf),
    /// An earlier backup of this chip already holds exactly this data.
    AlreadySaved(PathBuf),
}

/// `YYYYMMDD-HHMMSS` in UTC for a time given as seconds since 1970.
pub fn utc_stamp(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Days since 1970-01-01 to a calendar date (proleptic Gregorian).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Chip name reduced to characters that are safe in a file name.
fn file_stem(chip_name: &str) -> String {
    let s: String = chip_name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
    if s.is_empty() {
        "chip".into()
    } else {
        s
    }
}

/// Save `data` as a backup of `chip_name` in `dir`, unless an earlier backup
/// of the same chip already holds the same bytes.
pub fn store(dir: &Path, chip_name: &str, data: &[u8], now: SystemTime) -> Result<Stored, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create the backup folder {}: {e}", dir.display()))?;
    let prefix = format!("{}_", file_stem(chip_name));
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let same_size = entry.metadata().map(|m| m.len() == data.len() as u64).unwrap_or(false);
            if name.starts_with(&prefix) && name.ends_with(".bin") && same_size && std::fs::read(entry.path()).is_ok_and(|old| old == data) {
                return Ok(Stored::AlreadySaved(entry.path()));
            }
        }
    }
    let secs = now.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let stamp = utc_stamp(secs);
    let mut path = dir.join(format!("{prefix}{stamp}.bin"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{prefix}{stamp}_{n}.bin"));
        n += 1;
    }
    std::fs::write(&path, data).map_err(|e| format!("cannot write the backup {}: {e}", path.display()))?;
    Ok(Stored::New(path))
}

/// The most recently written backup in `dir`.
pub fn latest(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "bin"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
        .map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn stamp_matches_known_dates() {
        assert_eq!(utc_stamp(0), "19700101-000000");
        assert_eq!(utc_stamp(951_782_400), "20000229-000000");
        assert_eq!(utc_stamp(1_700_000_000), "20231114-221320");
    }

    #[test]
    fn stores_once_and_finds_the_latest() {
        let dir = std::env::temp_dir().join(format!("burnish-backup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let t = UNIX_EPOCH + Duration::from_secs(1_700_000_000);

        let first = store(&dir, "W25Q64 (test)", &[1, 2, 3], t).unwrap();
        let Stored::New(first_path) = first else { panic!("expected a new file") };
        assert_eq!(first_path.file_name().unwrap().to_string_lossy(), "W25Q64__test__20231114-221320.bin");
        assert_eq!(std::fs::read(&first_path).unwrap(), [1, 2, 3]);

        // identical data is not saved twice
        assert_eq!(store(&dir, "W25Q64 (test)", &[1, 2, 3], t).unwrap(), Stored::AlreadySaved(first_path.clone()));

        // different data in the same second gets its own file
        let Stored::New(second_path) = store(&dir, "W25Q64 (test)", &[9, 9, 9], t).unwrap() else { panic!("expected a new file") };
        assert_ne!(second_path, first_path);
        assert!(latest(&dir).is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
