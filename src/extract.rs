//! Writing everything the firmware map lists into a folder.

use crate::fwmap::{extension_for, Region};
use crate::unpack::unpack;
use std::path::{Path, PathBuf};

pub struct Summary {
    pub folder: PathBuf,
    /// Items saved as they are in the dump.
    pub saved: usize,
    /// Unpacked copies written next to them.
    pub unpacked: usize,
    /// Files written out of archives and file systems, including nested ones.
    pub files: usize,
    /// Items that could not be unpacked, with the reason.
    pub problems: Vec<String>,
}

/// Write every file of an archive into a new subfolder of `parent`. Returns
/// how many files were written. Directories and empty files are skipped.
fn save_archive(data: &[u8], parent: &Path, name: &str, problems: &mut Vec<String>) -> Result<usize, String> {
    let listing = match crate::archive::list(data) {
        Ok(listing) => listing,
        Err(e) => {
            problems.push(format!("archive {name}: {e}"));
            return Ok(0);
        }
    };
    if let Some(problem) = &listing.problem {
        problems.push(format!("archive {name}: only the files before the damage were written ({problem})"));
    }
    let dir = parent.join(name);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let mut count = 0;
    // Two names can come out the same once made safe, or differ only in
    // letter case, which some file systems do not tell apart. Each file gets
    // a path of its own so none is silently written over another.
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut failed: Vec<String> = Vec::new();
    for entry in &listing.entries {
        if entry.kind != crate::archive::EntryKind::File || entry.size == 0 {
            continue;
        }
        let bytes = match listing.read(data, entry) {
            Ok(bytes) => bytes,
            Err(e) => {
                failed.push(format!("{}: {e}", entry.name));
                continue;
            }
        };
        // keep the path shape but make each part safe, and never climb out of the folder
        let safe: PathBuf = entry
            .name
            .split(['/', '\\'])
            .filter(|p| !p.is_empty() && *p != "." && *p != "..")
            .map(|p| p.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect::<String>())
            .collect();
        if safe.as_os_str().is_empty() {
            continue;
        }
        let mut path = dir.join(&safe);
        let mut copy = 2;
        while !used.insert(path.to_string_lossy().to_lowercase()) {
            let mut numbered = safe.clone().into_os_string();
            numbered.push(format!("_{copy}"));
            path = dir.join(numbered);
            copy += 1;
        }
        let written = match path.parent() {
            Some(up) => std::fs::create_dir_all(up),
            None => Ok(()),
        }
        .and_then(|()| std::fs::write(&path, &bytes));
        match written {
            Ok(()) => count += 1,
            Err(e) => failed.push(format!("{}: {e}", entry.name)),
        }
    }
    if let Some(first) = failed.first() {
        problems.push(format!("archive {name}: {} of its files could not be written (the first: {first})", failed.len()));
    }
    Ok(count)
}

/// Make a new folder inside `parent`, named after `name`, and write every
/// region into it, with an unpacked copy where the program can unpack it and
/// an index of what is where. An existing folder is never written into.
pub fn save_all(d: &[u8], regions: &[Region], parent: &Path, name: &str) -> Result<Summary, String> {
    let clean: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    let folder = (1..1000)
        .map(|n| parent.join(if n == 1 { format!("{clean}_extracted") } else { format!("{clean}_extracted_{n}") }))
        .find(|p| !p.exists())
        .ok_or("could not find a free folder name")?;
    std::fs::create_dir_all(&folder).map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
    let write = |file: &str, bytes: &[u8]| std::fs::write(folder.join(file), bytes).map_err(|e| format!("cannot write {file}: {e}"));

    let digits = if d.len() > 1 << 24 { 8 } else { 6 };
    let mut summary = Summary { folder: folder.clone(), saved: 0, unpacked: 0, files: 0, problems: Vec::new() };
    let mut index = String::from("offset\tsize\ttype\tdetails\tfile\tunpacked file\n");
    for r in regions {
        let next = regions.iter().map(|o| o.offset).find(|&o| o > r.offset).unwrap_or(d.len());
        let Some(bytes) = d.get(r.extent(next)).filter(|b| !b.is_empty()) else { continue };
        let stem = format!("{:0digits$X}_{}", r.offset, r.slug());
        let file = format!("{stem}.{}", extension_for(bytes));
        write(&file, bytes)?;
        summary.saved += 1;
        let mut unpacked_file = String::new();
        if let Some((packing, at)) = r.unpack {
            match unpack(packing, &d[at.min(d.len())..]) {
                Ok(out) => {
                    unpacked_file = format!("{stem}_unpacked.{}", extension_for(&out.data));
                    write(&unpacked_file, &out.data)?;
                    summary.unpacked += 1;
                    // Unpack in layers: if the result is itself an archive, write its files too.
                    if crate::archive::identify(&out.data).is_some() {
                        summary.files += save_archive(&out.data, &folder, &format!("{stem}_files"), &mut summary.problems)?;
                    }
                }
                Err(e) => summary.problems.push(format!("{} at {:0digits$X}: {e}", r.kind, r.offset)),
            }
        } else if matches!(r.kind, "cpio archive" | "tar archive" | "SquashFS file system" | "JFFS2 file system") {
            // an archive or file system stored as it is: write its files out
            summary.files += save_archive(bytes, &folder, &format!("{stem}_files"), &mut summary.problems)?;
        }
        index += &format!("{:0digits$X}\t{}\t{}\t{}\t{file}\t{unpacked_file}\n", r.offset, bytes.len(), r.kind, r.detail);
    }
    write("index.txt", index.as_bytes())?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unpack::samples::{hex, TEXT, ZLIB_HELLO};

    #[test]
    fn archive_files_whose_names_clash_are_all_kept() {
        let mut a = Vec::new();
        for (name, data) in [("etc/Readme", "upper"), ("etc/readme", "lower"), ("a b", "space"), ("a_b", "underscore"), ("TRAILER!!!", "")] {
            a.extend(format!("070701{:08X}{:08X}{:032}{:08X}{:032}{:08X}{:08X}", 0, 0o100644, 0, data.len(), 0, name.len() + 1, 0).bytes());
            a.extend(name.bytes());
            a.push(0);
            a.resize(a.len().div_ceil(4) * 4, 0);
            a.extend(data.bytes());
            a.resize(a.len().div_ceil(4) * 4, 0);
        }
        let parent = std::env::temp_dir().join(format!("burnish-archive-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        std::fs::create_dir_all(&parent).unwrap();
        let mut problems = Vec::new();
        assert_eq!(save_archive(&a, &parent, "files", &mut problems).unwrap(), 4);
        assert!(problems.is_empty(), "{problems:?}");
        let read = |p: &str| std::fs::read_to_string(parent.join("files").join(p)).unwrap();
        assert_eq!((read("etc/Readme"), read("etc/readme_2")), ("upper".to_string(), "lower".to_string()));
        assert_eq!((read("a_b"), read("a_b_2")), ("space".to_string(), "underscore".to_string()));
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn every_item_is_written_with_unpacked_copies_and_an_index() {
        let mut d = vec![0xFFu8; 0x400];
        let stream = hex(ZLIB_HELLO);
        d[0x100..0x100 + stream.len()].copy_from_slice(&stream);
        d[0x200..0x211].copy_from_slice(b"-----BEGIN X-----");
        let regions = crate::fwmap::scan(&d);
        let parent = std::env::temp_dir().join(format!("burnish-extract-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        std::fs::create_dir_all(&parent).unwrap();

        let first = save_all(&d, &regions, &parent, "my dump.bin").unwrap();
        assert_eq!((first.saved, first.unpacked, first.problems.len()), (2, 1, 0));
        assert_eq!(first.folder, parent.join("my_dump.bin_extracted"));
        assert_eq!(std::fs::read(first.folder.join("000100_zlib-compressed-data.bin")).unwrap(), stream);
        assert_eq!(std::fs::read(first.folder.join("000100_zlib-compressed-data_unpacked.txt")).unwrap(), TEXT);
        // an item without a stated size runs to the end of the dump here
        assert_eq!(std::fs::read(first.folder.join("000200_pem-text-block.bin")).unwrap().len(), 0x200);
        let index = std::fs::read_to_string(first.folder.join("index.txt")).unwrap();
        assert_eq!(index.lines().count(), 3);
        assert!(index.contains("000100\t17\tzlib compressed data\tunpacks to 24 bytes; holds text\t000100_zlib-compressed-data.bin\t000100_zlib-compressed-data_unpacked.txt"), "{index}");

        // a second run gets its own folder
        let second = save_all(&d, &regions, &parent, "my dump.bin").unwrap();
        assert_eq!(second.folder, parent.join("my_dump.bin_extracted_2"));
        std::fs::remove_dir_all(&parent).unwrap();
    }
}
