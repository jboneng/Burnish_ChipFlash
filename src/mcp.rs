//! Agent interface: the program as a Model Context Protocol server, speaking
//! JSON-RPC over standard input and output, one message per line. An agent
//! can open and analyse dumps and work the programmer through the tools here.
//!
//! Tools that change a chip, and raw bus commands, are only offered when the
//! server is started with writing allowed.

use crate::chipdb::ChipDb;
use crate::json::{self, object, text, Value};
use crate::ops::{self, Job, Msg, Outcome};
use crate::platform::Settings;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

type Res<T> = Result<T, String>;

/// Protocol versions this server can speak, newest first.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Most bytes one `read_bytes` call returns.
const MAX_READ: usize = 4096;

struct Tool {
    name: &'static str,
    /// Changes a chip or sends raw commands: needs writing to be allowed.
    writes: bool,
    description: &'static str,
    /// JSON schema of the arguments.
    schema: &'static str,
}

const NO_ARGS: &str = r#"{"type":"object","properties":{}}"#;

const TOOLS: &[Tool] = &[
    Tool {
        name: "open_dump",
        writes: false,
        description: "Open a memory dump file (binary or Intel HEX) as the current buffer. Every analysis tool works on the current buffer. Notes saved next to the file are loaded too.",
        schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"Path of the dump file"}},"required":["path"]}"#,
    },
    Tool {
        name: "save_dump",
        writes: false,
        description: "Save the current buffer to a file. An existing file is only replaced when overwrite is true. A path ending in .hex saves Intel HEX.",
        schema: r#"{"type":"object","properties":{"path":{"type":"string"},"overwrite":{"type":"boolean"}},"required":["path"]}"#,
    },
    Tool {
        name: "put_file",
        writes: false,
        description: "Copy a file's bytes over the current buffer, starting at an offset. The buffer keeps its size and nothing after the file moves; a file that would run past the end is refused. Only the buffer changes: use save_dump to keep the result. If a checksum covers the bytes, it is not brought up to date.",
        schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"Path of the file to put in"},"offset":{"type":["integer","string"],"description":"Where its first byte goes"}},"required":["path","offset"]}"#,
    },
    Tool {
        name: "dump_info",
        writes: false,
        description: "Summary of the current buffer: where it came from, size, CRC-32, how much is empty, and how the rest divides into text, code or data, and compressed or encrypted data.",
        schema: NO_ARGS,
    },
    Tool {
        name: "firmware_map",
        writes: false,
        description: "List what the buffer holds: recognised boot images, file systems, compressed data, keys and pictures, plus best guesses for sections in no known format (marked 'guess'). One line per item: offset, size, type, details. Offsets are hex. For an 'Offset table' item, table_rows lists its rows with the names and sizes they carry.",
        schema: r#"{"type":"object","properties":{"start":{"type":"integer","description":"Index of the first item to list (default 0)"},"limit":{"type":"integer","description":"Most items to list (default 200)"}}}"#,
    },
    Tool {
        name: "table_rows",
        writes: false,
        description: "List the rows of an offset table from the firmware map: where each row points, the size and name the row carries when the table has such fields, and what the map found at that place. Names and sizes are worked out from the shape of the rows and are estimates.",
        schema: r#"{"type":"object","properties":{"offset":{"type":["integer","string"],"description":"Offset of the table as listed by firmware_map"},"start":{"type":"integer","description":"Index of the first row to list (default 0)"},"limit":{"type":"integer","description":"Most rows to list (default 200)"}},"required":["offset"]}"#,
    },
    Tool {
        name: "read_bytes",
        writes: false,
        description: "Show bytes of the buffer as hex and text, 16 per line. At most 4096 bytes per call.",
        schema: r#"{"type":"object","properties":{"offset":{"type":["integer","string"],"description":"Address of the first byte; a number, or hex text such as 0x1F000"},"length":{"type":"integer","description":"Number of bytes (default 256)"}},"required":["offset"]}"#,
    },
    Tool {
        name: "find_strings",
        writes: false,
        description: "List readable text in the buffer with its offsets. A filter keeps only strings containing it, in any letter case. Runs of one repeated character or short pattern are left out unless varied_only is false.",
        schema: r#"{"type":"object","properties":{"filter":{"type":"string"},"min_length":{"type":"integer","description":"Shortest string, in characters (default 6)"},"words_only":{"type":"boolean","description":"Hide strings that look like chance bytes (default true)"},"varied_only":{"type":"boolean","description":"Hide runs of a repeated character or short repeated pattern, as padding and pictures produce (default true)"},"from_offset":{"type":["integer","string"],"description":"Skip strings before this address"},"limit":{"type":"integer","description":"Most strings to list (default 100)"}}}"#,
    },
    Tool {
        name: "search_bytes",
        writes: false,
        description: "Find every place a byte pattern or a piece of text occurs in the buffer. Give either hex or text.",
        schema: r#"{"type":"object","properties":{"hex":{"type":"string","description":"Bytes as hex digits, such as 'DE AD BE EF'"},"text":{"type":"string"},"limit":{"type":"integer","description":"Most places to list (default 50)"}}}"#,
    },
    Tool {
        name: "extract_item",
        writes: false,
        description: "Save one item of the firmware map to a file, by the offset the map lists it at. With unpack true, compressed data is unpacked and the result saved instead.",
        schema: r#"{"type":"object","properties":{"offset":{"type":["integer","string"],"description":"Offset of the item as listed by firmware_map"},"path":{"type":"string","description":"File to write"},"unpack":{"type":"boolean"},"overwrite":{"type":"boolean"}},"required":["offset","path"]}"#,
    },
    Tool {
        name: "extract_all",
        writes: false,
        description: "Write every item of the firmware map into a new folder inside the given folder, with unpacked copies of compressed items and an index.txt listing them.",
        schema: r#"{"type":"object","properties":{"folder":{"type":"string","description":"Existing folder to create the output folder in"}},"required":["folder"]}"#,
    },
    Tool {
        name: "compare_dumps",
        writes: false,
        description: "Compare the current buffer with another dump file and list the areas that differ, with the bytes of both sides for short areas.",
        schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"The other dump"},"limit":{"type":"integer","description":"Most areas to list (default 50)"}},"required":["path"]}"#,
    },
    Tool {
        name: "list_archive",
        writes: false,
        description: "List the files inside an archive or file system in the buffer: cpio (as used for a Linux initramfs), tar, SquashFS (version 4) or JFFS2. Give the offset the firmware map shows for it. For a compressed archive, unpack it first with extract_item (unpack true), open the result, then list it. One line per file: index, mode, size, type, name.",
        schema: r#"{"type":"object","properties":{"offset":{"type":["integer","string"],"description":"Offset of the archive or file system (default 0)"},"filter":{"type":"string","description":"Only files whose name contains this"},"start":{"type":"integer"},"limit":{"type":"integer","description":"Most files to list (default 500)"}}}"#,
    },
    Tool {
        name: "extract_file",
        writes: false,
        description: "Save one file from an archive or file system in the buffer to a file on disk, by its index from list_archive (or by a name that matches exactly one file). Files in a file system are unpacked on the way.",
        schema: r#"{"type":"object","properties":{"offset":{"type":["integer","string"],"description":"Offset of the archive or file system (default 0)"},"index":{"type":"integer"},"name":{"type":"string"},"path":{"type":"string"},"overwrite":{"type":"boolean"}},"required":["path"]}"#,
    },
    Tool {
        name: "find_secrets",
        writes: false,
        description: "Scan the buffer for the things that matter most when working out what a device does: private keys and certificates, password hashes, Wi-Fi and login credentials, tokens and API keys, URLs, email and network addresses, and the lookup tables that reveal which cryptographic algorithms the firmware uses (AES, SHA, MD5, CRC-32). One line per find: offset, type, name, detail. These are leads matched by shape, not proof.",
        schema: r#"{"type":"object","properties":{"kind":{"type":"string","description":"Only finds of this kind: keys, certificates, hashes, wifi, credentials, tokens, urls, emails, addresses, crypto. Omit for all."},"limit":{"type":"integer","description":"Most finds to list (default 200)"},"start":{"type":"integer","description":"Index of the first find to list (default 0)"}}}"#,
    },
    Tool {
        name: "checksums",
        writes: false,
        description: "Work out the common checksums (CRC-32 variants, Adler-32, CRC-16 variants, byte sums) of a range of the buffer, and report where one of them is stored elsewhere in the buffer.",
        schema: r#"{"type":"object","properties":{"offset":{"type":["integer","string"]},"length":{"type":"integer"}},"required":["offset","length"]}"#,
    },
    Tool {
        name: "render_pixels",
        writes: false,
        description: "Draw part of the buffer as a raw picture and save it as a PNG, to look for images stored without a file format. Formats: mono, grey, rgb565, rgb565be, rgb, bgr, rgba, bgra, and index4 and index8, whose pixels pick colours from a palette: give palette_offset for a list of 16 or 256 colours in the buffer, or shades of grey are used. Without a width, the best-fitting one is guessed.",
        schema: r#"{"type":"object","properties":{"offset":{"type":["integer","string"]},"width":{"type":"integer","description":"Pixels per row"},"format":{"type":"string"},"palette_offset":{"type":["integer","string"],"description":"Where the list of colours for index4 or index8 starts"},"palette_format":{"type":"string","description":"How each colour of the palette is stored: rgb565 (default), rgb565be, rgb, bgr, rgba or bgra"},"rows":{"type":"integer","description":"Most rows to draw (default 512)"},"path":{"type":"string","description":"PNG file to write"},"overwrite":{"type":"boolean"}},"required":["offset","path"]}"#,
    },
    Tool {
        name: "transform",
        writes: false,
        description: "Apply simple steps to a range of the buffer, to undo the light scrambling or packing of a custom format, and show the start of the result. Steps, applied in order: xor <hex bytes> (a key that repeats), add <hex byte>, sub <hex byte>, not, rol <bits>, ror <bits>, swap <2|3|4|8> (reverse each group of bytes), nibbles, bitrev, unrle packbits, unrle count-value [value bytes], unrle value-count [value bytes]. The buffer itself is not changed. With path the result is saved to a file; with as_buffer true the result becomes the current buffer, so that find_strings, firmware_map and render_pixels work on it (open_dump brings the original back).",
        schema: r#"{"type":"object","properties":{"offset":{"type":["integer","string"]},"length":{"type":"integer","description":"Number of bytes (default: to the end of the buffer)"},"steps":{"type":"array","items":{"type":"string"},"description":"Such as [\"xor 5A\", \"unrle packbits\"]"},"path":{"type":"string","description":"File to save the result to"},"overwrite":{"type":"boolean"},"as_buffer":{"type":"boolean"}},"required":["offset","steps"]}"#,
    },
    Tool {
        name: "list_notes",
        writes: false,
        description: "List the notes kept on the current dump: named areas with free text.",
        schema: NO_ARGS,
    },
    Tool {
        name: "add_note",
        writes: false,
        description: "Record a finding about an area of the current dump. Notes are saved next to the dump file and shown in the program's Notes tab.",
        schema: r#"{"type":"object","properties":{"offset":{"type":["integer","string"]},"length":{"type":"integer","description":"Bytes covered (default 1)"},"name":{"type":"string"},"text":{"type":"string"}},"required":["offset","name"]}"#,
    },
    Tool {
        name: "programmer_status",
        writes: false,
        description: "Report whether a CH341A programmer is connected, which chip is selected, and whether this server may change chips.",
        schema: NO_ARGS,
    },
    Tool {
        name: "search_chips",
        writes: false,
        description: "Search the chip list by name, such as '25q64'.",
        schema: r#"{"type":"object","properties":{"query":{"type":"string"},"limit":{"type":"integer","description":"Most chips to list (default 30)"}},"required":["query"]}"#,
    },
    Tool {
        name: "select_chip",
        writes: false,
        description: "Select the chip to work on by its exact name from the chip list.",
        schema: r#"{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}"#,
    },
    Tool {
        name: "detect_chip",
        writes: false,
        description: "Ask the chip in the programmer for its ID and select it when the chip list has exactly one match. Lists the candidates otherwise.",
        schema: NO_ARGS,
    },
    Tool {
        name: "read_chip",
        writes: false,
        description: "Read the selected chip into the current buffer. With passes 3 or 5 the chip is read that many times and the most common value of each byte kept, which exposes an unreliable connection. With save_to, the dump is also written to that file.",
        schema: r#"{"type":"object","properties":{"passes":{"type":"integer","enum":[1,3,5]},"save_to":{"type":"string"},"overwrite":{"type":"boolean"}}}"#,
    },
    Tool {
        name: "verify_chip",
        writes: false,
        description: "Check that the selected chip holds exactly what is in the current buffer.",
        schema: NO_ARGS,
    },
    Tool {
        name: "bus_probe",
        writes: false,
        description: "Run read-only bus commands: 'scan' (find I2C devices), 'regs <addr> [count]' (dump an I2C device's registers), 'size [addr]' (work out the size of an unmarked I2C memory), 'hidden' (IDs, parameter table and security registers of an SPI flash chip), 'delay <ms>'. Addresses are hex.",
        schema: r#"{"type":"object","properties":{"commands":{"type":"array","items":{"type":"string"}}},"required":["commands"]}"#,
    },
    Tool {
        name: "bus_raw",
        writes: true,
        description: "Send raw bus commands exactly as given, such as 'spi 9F read 3' or 'i2c 50 write 00 10 read 16'. No safety check applies: a raw erase or write command takes effect at once.",
        schema: r#"{"type":"object","properties":{"commands":{"type":"array","items":{"type":"string"}}},"required":["commands"]}"#,
    },
    Tool {
        name: "write_chip",
        writes: true,
        description: "Write the current buffer to the selected chip. The chip is backed up first, then erased, written and verified. With changes_only, only the 4 KB sectors that differ are rewritten (SPI flash only). This replaces what the chip holds.",
        schema: r#"{"type":"object","properties":{"changes_only":{"type":"boolean"}}}"#,
    },
    Tool {
        name: "erase_chip",
        writes: true,
        description: "Erase the selected chip. The chip is backed up first. This destroys what the chip holds.",
        schema: NO_ARGS,
    },
];

struct Session {
    buffer: Vec<u8>,
    /// Where the buffer came from, in words.
    source: String,
    file: Option<PathBuf>,
    map: Option<crate::fwmap::Map>,
    notes: Vec<crate::notes::Note>,
    db: ChipDb,
    chip: Option<usize>,
    settings: Settings,
    allow_write: bool,
}

fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get(key).filter(|v| **v != Value::Null)
}

fn need_str<'a>(args: &'a Value, key: &str) -> Res<&'a str> {
    arg(args, key).and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or(format!("The \"{key}\" argument is needed, as text."))
}

fn need_usize(args: &Value, key: &str) -> Res<usize> {
    arg(args, key).and_then(Value::as_usize).ok_or(format!("The \"{key}\" argument is needed, as a whole number (or hex text such as 0x1000)."))
}

fn opt_usize(args: &Value, key: &str, default: usize) -> Res<usize> {
    match arg(args, key) {
        None => Ok(default),
        Some(v) => v.as_usize().ok_or(format!("\"{key}\" must be a whole number.")),
    }
}

fn flag(args: &Value, key: &str, default: bool) -> bool {
    arg(args, key).and_then(Value::as_bool).unwrap_or(default)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

fn ascii(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }).collect()
}

/// Write a file the agent asked for, refusing to replace one unless told to.
fn write_new(path: &Path, data: &[u8], overwrite: bool) -> Res<()> {
    if path.exists() && !overwrite {
        return Err(format!("{} already exists. Pass overwrite true to replace it, or choose another name.", path.display()));
    }
    std::fs::write(path, data).map_err(|e| format!("Cannot write {}: {e}", path.display()))
}

impl Session {
    fn new(allow_write: bool) -> Session {
        let settings = Settings::load();
        let (db, _) = crate::app::load_chip_db(&settings);
        Session { buffer: Vec::new(), source: String::new(), file: None, map: None, notes: Vec::new(), db, chip: None, settings, allow_write }
    }

    fn data(&self) -> Res<&[u8]> {
        if self.buffer.is_empty() {
            Err("The buffer is empty. Open a dump with open_dump, or read a chip with read_chip, first.".into())
        } else {
            Ok(&self.buffer)
        }
    }

    fn set_buffer(&mut self, data: Vec<u8>, source: String, file: Option<PathBuf>) {
        self.notes = file.as_deref().map(crate::notes::load).unwrap_or_default();
        self.buffer = data;
        self.source = source;
        self.file = file;
        self.map = None;
    }

    fn map(&mut self) -> Res<&crate::fwmap::Map> {
        self.data()?;
        if self.map.is_none() {
            self.map = Some(crate::fwmap::analyse(&self.buffer));
        }
        Ok(self.map.as_ref().unwrap())
    }

    fn digits(&self) -> usize {
        if self.buffer.len() > 1 << 24 {
            8
        } else {
            6
        }
    }

    // ------------------------------------------------------------ dumps

    fn open_dump(&mut self, args: &Value) -> Res<String> {
        let path = PathBuf::from(need_str(args, "path")?);
        let data = crate::fileio::load(&path)?;
        if data.is_empty() {
            return Err(format!("{} is empty.", path.display()));
        }
        let size = data.len();
        self.set_buffer(data, format!("file {}", path.display()), Some(path.clone()));
        let notes = if self.notes.is_empty() { String::new() } else { format!(" {} notes were loaded with it (see list_notes).", self.notes.len()) };
        Ok(format!("Opened {} ({size} bytes, {}).{notes} Use firmware_map for an overview.", path.display(), crate::chipdb::human_size(size as u64)))
    }

    fn save_dump(&mut self, args: &Value) -> Res<String> {
        let path = PathBuf::from(need_str(args, "path")?);
        self.data()?;
        if path.exists() && !flag(args, "overwrite", false) {
            return Err(format!("{} already exists. Pass overwrite true to replace it, or choose another name.", path.display()));
        }
        crate::fileio::save(&path, &self.buffer)?;
        if !self.notes.is_empty() {
            crate::notes::save(&path, &self.notes)?;
        }
        self.file = Some(path.clone());
        Ok(format!("Saved {} bytes to {}", self.buffer.len(), path.display()))
    }

    fn put_file(&mut self, args: &Value) -> Res<String> {
        self.data()?;
        let path = PathBuf::from(need_str(args, "path")?);
        let offset = need_usize(args, "offset")?;
        let data = crate::fileio::load(&path)?;
        let changed = crate::codec::place(&mut self.buffer, offset, &data)?;
        self.map = None;
        let digits = self.digits();
        Ok(format!(
            "Put {} ({} bytes) at {offset:0digits$X}-{:0digits$X}; {changed} bytes changed. Only the buffer changed: save it with save_dump.",
            path.display(),
            data.len(),
            offset + data.len() - 1
        ))
    }

    fn dump_info(&mut self) -> Res<String> {
        let crc = crate::codec::crc32(self.data()?);
        let (source, size) = (self.source.clone(), self.buffer.len());
        let map = self.map()?;
        let shares = map.shares();
        let recognised = map.regions.iter().filter(|r| !r.guess).count();
        Ok(format!(
            "Source: {source}\nSize: {size} bytes ({})\nCRC-32: {crc:08X}\nEmpty (all FF or 00): {:.0}%\nRepetitive or text: {:.0}%\nCode or data: {:.0}%\nCompressed or encrypted: {:.0}%\nFirmware map: {recognised} items recognised, {} more guessed from the shape of the data",
            crate::chipdb::human_size(size as u64),
            shares[0] * 100.0,
            shares[1] * 100.0,
            shares[2] * 100.0,
            shares[3] * 100.0,
            map.regions.len() - recognised
        ))
    }

    fn firmware_map(&mut self, args: &Value) -> Res<String> {
        let start = opt_usize(args, "start", 0)?;
        let limit = opt_usize(args, "limit", 200)?.clamp(1, 2000);
        let digits = self.digits();
        let map = self.map()?;
        let total = map.regions.len();
        if total == 0 {
            return Ok("Nothing was recognised and no sections could be told apart. Try find_strings and read_bytes.".into());
        }
        let mut out = String::new();
        if start == 0 {
            for table in &map.partitions {
                let chip = if table.device.is_empty() { String::new() } else { format!(", for \"{}\"", table.device) };
                out += &format!("{} partitions, as described by {}{chip}. Offsets count from the start of the chip. Columns: offset (hex), size in bytes, name, notes.\n", table.parts.len(), table.source);
                for part in &table.parts {
                    let mut notes: Vec<&str> = Vec::new();
                    if !part.note.is_empty() {
                        notes.push(&part.note);
                    }
                    if part.read_only {
                        notes.push("marked read-only");
                    }
                    if part.offset >= map.len as u64 {
                        notes.push("begins past the end of this buffer");
                    }
                    out += &format!("{:0digits$X}\t{}\t{}\t{}\n", part.offset, part.len.map_or("rest".to_string(), |n| n.to_string()), part.name, notes.join("; "));
                }
                out += "\n";
            }
        }
        out += &format!("{total} items; showing {} from index {start}. Columns: offset (hex), size in bytes, type, details.\n", total.saturating_sub(start).min(limit));
        for r in map.regions.iter().skip(start).take(limit) {
            let size = r.len.map(|n| n.to_string()).unwrap_or_else(|| "?".into());
            let mut marks = String::new();
            if r.guess {
                marks += " [guess]";
            }
            if let Some((packing, _)) = r.unpack {
                marks += &format!(" [can unpack: {}]", packing.label());
            }
            if let Some(part) = map.partition_at(r.offset) {
                marks += &format!(" [in partition \"{}\"]", part.name);
            }
            out += &format!("{:0digits$X}\t{size}\t{}\t{}{marks}\n", r.offset, r.kind, r.detail);
        }
        if start + limit < total {
            out += &format!("More items follow: call again with start {}.\n", start + limit);
        }
        Ok(out)
    }

    fn table_rows(&mut self, args: &Value) -> Res<String> {
        let offset = need_usize(args, "offset")?;
        let start = opt_usize(args, "start", 0)?;
        let limit = opt_usize(args, "limit", 200)?.clamp(1, 2000);
        let digits = self.digits();
        let map = self.map()?;
        let Some(table) = map.tables.iter().find(|t| t.offset == offset) else {
            let known: Vec<String> = map.tables.iter().take(20).map(|t| format!("{:0digits$X}", t.offset)).collect();
            return Err(if known.is_empty() { "The firmware map found no offset tables in this buffer.".to_string() } else { format!("The firmware map lists no offset table at {offset:X}. It lists tables at: {}.", known.join(", ")) });
        };
        let names = match table.names {
            Some(how) => format!("Names are {how}."),
            None => "No names were found in or through the rows.".to_string(),
        };
        let mut out = format!(
            "{} rows of {} bytes, offsets counted from {:0digits$X}; showing {} from row {start}. {names} Columns: row, where the row is, where it points, size, name, what the map lists there.\n",
            table.rows.len(),
            table.stride,
            table.base,
            table.rows.len().saturating_sub(start).min(limit)
        );
        for (i, row) in table.rows.iter().enumerate().skip(start).take(limit) {
            let there = map.regions.iter().find(|r| r.offset == row.target && r.kind != crate::layout::ENTRY).map_or("", |r| r.kind);
            let size = row.size.map(|n| n.to_string()).unwrap_or_else(|| "-".into());
            out += &format!("{i}\t{:0digits$X}\t{:0digits$X}\t{size}\t{}\t{there}\n", row.at, row.target, row.name.as_deref().unwrap_or("-"));
        }
        if start + limit < table.rows.len() {
            out += &format!("More rows follow: call again with start {}.\n", start + limit);
        }
        Ok(out)
    }

    fn transform(&mut self, args: &Value) -> Res<String> {
        let d = self.data()?;
        let offset = need_usize(args, "offset")?;
        if offset >= d.len() {
            return Err("That offset is past the end of the buffer.".into());
        }
        let length = opt_usize(args, "length", d.len() - offset)?;
        let end = offset.checked_add(length).filter(|&e| e <= d.len() && length > 0).ok_or("That range is not inside the buffer.")?;
        let lines: Vec<&str> = arg(args, "steps").and_then(Value::as_array).ok_or("\"steps\" is needed: a list of steps such as \"xor 5A\".")?.iter().filter_map(Value::as_str).collect();
        let steps = crate::transform::parse_all(lines.iter().copied())?;
        let result = crate::transform::apply(&steps, d[offset..end].to_vec()).map_err(|e| format!("The steps could not be applied: {e}."))?;
        if result.is_empty() {
            return Err("The steps leave no data.".into());
        }
        let mut out = format!("{length} bytes from {offset:X} give {} bytes. They start:\n", result.len());
        for (i, row) in result[..result.len().min(64)].chunks(16).enumerate() {
            out += &format!("{:06X}  {:<47}  |{}|\n", i * 16, hex(row), ascii(row));
        }
        if let Some(path) = arg(args, "path").and_then(Value::as_str).filter(|p| !p.is_empty()) {
            write_new(Path::new(path), &result, flag(args, "overwrite", false))?;
            out += &format!("Saved to {path}.\n");
        }
        if flag(args, "as_buffer", false) {
            let source = format!("{length} bytes from {offset:X} of {}, after: {}", self.source, lines.join(", "));
            self.set_buffer(result, source, None);
            out += "The result is now the current buffer; its offsets start at 0. Use open_dump to return to the original.\n";
        }
        Ok(out)
    }

    fn read_bytes(&mut self, args: &Value) -> Res<String> {
        let d = self.data()?;
        let offset = need_usize(args, "offset")?;
        let length = opt_usize(args, "length", 256)?.clamp(1, MAX_READ);
        if offset >= d.len() {
            return Err(format!("Offset {offset:X} is past the end of the buffer, which holds {:X} bytes.", d.len()));
        }
        let end = (offset + length).min(d.len());
        let digits = self.digits();
        let mut out = String::new();
        for (i, row) in d[offset..end].chunks(16).enumerate() {
            out += &format!("{:0digits$X}  {:<47}  |{}|\n", offset + i * 16, hex(row), ascii(row));
        }
        if end == d.len() {
            out += "(end of the buffer)\n";
        }
        Ok(out)
    }

    fn find_strings(&mut self, args: &Value) -> Res<String> {
        let d = self.data()?;
        let min = opt_usize(args, "min_length", 6)?.clamp(3, 256);
        let limit = opt_usize(args, "limit", 100)?.clamp(1, 2000);
        let from = opt_usize(args, "from_offset", 0)?;
        let words_only = flag(args, "words_only", true);
        let varied_only = flag(args, "varied_only", true);
        let needle = arg(args, "filter").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let digits = self.digits();
        let found = crate::strings::find(d, min);
        let passing: Vec<&crate::strings::Found> =
            found.iter().filter(|f| f.offset >= from && (!words_only || crate::strings::looks_like_text(d, f)) && crate::strings::contains(d, f, needle.as_bytes())).collect();
        let matching: Vec<&crate::strings::Found> = passing.iter().copied().filter(|f| !varied_only || crate::strings::varied(d, f)).collect();
        let mut out = format!("{} strings match; showing {}.\n", matching.len(), matching.len().min(limit));
        if passing.len() > matching.len() {
            out += &format!("{} more are runs of a repeated character or pattern and are left out; pass varied_only false to list them.\n", passing.len() - matching.len());
        }
        for f in matching.iter().take(limit) {
            out += &format!("{:0digits$X}\t{}\n", f.offset, crate::strings::text(d, f, 300));
        }
        if let Some(next) = matching.get(limit) {
            out += &format!("More follow: call again with from_offset 0x{:X}.\n", next.offset);
        }
        if found.len() >= crate::strings::MAX_STRINGS {
            out += "The buffer holds more strings than are searched at once; raise min_length to reach the rest.\n";
        }
        Ok(out)
    }

    fn search_bytes(&mut self, args: &Value) -> Res<String> {
        let d = self.data()?;
        let limit = opt_usize(args, "limit", 50)?.clamp(1, 1000);
        let needle: Vec<u8> = match (arg(args, "hex").and_then(Value::as_str), arg(args, "text").and_then(Value::as_str)) {
            (Some(h), _) => {
                let digits: String = h.chars().filter(|c| !c.is_whitespace() && *c != ',').collect::<String>().replace("0x", "");
                if digits.is_empty() || digits.len() % 2 != 0 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("\"hex\" must be pairs of hex digits, such as 'DE AD BE EF'.".into());
                }
                (0..digits.len()).step_by(2).map(|i| u8::from_str_radix(&digits[i..i + 2], 16).unwrap_or(0)).collect()
            }
            (None, Some(t)) if !t.is_empty() => t.as_bytes().to_vec(),
            _ => return Err("Give the bytes to look for as \"hex\", or text as \"text\".".into()),
        };
        let digits = self.digits();
        let mut places = Vec::new();
        let mut count = 0usize;
        if d.len() >= needle.len() {
            for at in 0..=d.len() - needle.len() {
                if d[at] == needle[0] && d[at..at + needle.len()] == needle[..] {
                    count += 1;
                    if places.len() < limit {
                        places.push(at);
                    }
                }
            }
        }
        if count == 0 {
            return Ok("Not found.".into());
        }
        let mut out = format!("Found at {count} place{}; showing {}.\n", if count == 1 { "" } else { "s" }, places.len());
        for at in places {
            let end = (at + needle.len() + 16).min(d.len());
            out += &format!("{at:0digits$X}\t{}\n", ascii(&d[at..end]));
        }
        Ok(out)
    }

    fn extract_item(&mut self, args: &Value) -> Res<String> {
        let offset = need_usize(args, "offset")?;
        let path = PathBuf::from(need_str(args, "path")?);
        let (unpack, overwrite) = (flag(args, "unpack", false), flag(args, "overwrite", false));
        let total = self.data()?.len();
        let map = self.map()?;
        let Some(region) = map.regions.iter().find(|r| r.offset == offset).cloned() else {
            return Err(format!("The firmware map lists no item at offset {offset:X}. Use the offsets firmware_map shows, or read_bytes for any other range."));
        };
        let next = map.regions.iter().map(|r| r.offset).find(|&o| o > offset).unwrap_or(total);
        let range = region.extent(next);
        if unpack {
            let Some((packing, at)) = region.unpack else {
                return Err(format!("The {} at {offset:X} is not something this program can unpack.", region.kind));
            };
            let unpacked = crate::unpack::unpack(packing, &self.buffer[at..]).map_err(|e| format!("Could not unpack the {} data at {at:X}: {e}.", packing.label()))?;
            write_new(&path, &unpacked.data, overwrite)?;
            let checked = if unpacked.verified { "checksum correct" } else { "the format carries no checksum to confirm it" };
            return Ok(format!("Unpacked {} at {at:X} to {} ({} bytes, {checked}). Open it with open_dump to analyse what is inside.", packing.label(), path.display(), unpacked.data.len()));
        }
        let bytes = self.buffer.get(range.clone()).ok_or("That item is no longer inside the buffer.")?;
        write_new(&path, bytes, overwrite)?;
        let sized = if region.len.is_some() { "" } else { " The format does not state a size, so this is everything up to the next item." };
        Ok(format!("Saved the {} at {offset:X} to {} ({} bytes).{sized}", region.kind, path.display(), bytes.len()))
    }

    fn extract_all(&mut self, args: &Value) -> Res<String> {
        let folder = PathBuf::from(need_str(args, "folder")?);
        let name = self.file.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "buffer".into());
        self.map()?;
        let regions = &self.map.as_ref().ok_or("No map.")?.regions;
        let summary = crate::extract::save_all(&self.buffer, regions, &folder, &name)?;
        let mut out = format!("Saved {} items, {} unpacked copies and {} files from archives and file systems to {}. The file index.txt there lists them.", summary.saved, summary.unpacked, summary.files, summary.folder.display());
        for problem in summary.problems.iter().take(10) {
            out += &format!("\nProblem: {problem}.");
        }
        Ok(out)
    }

    /// The archive at `offset` and its file list, or a helpful error.
    fn archive_at(&self, offset: usize) -> Res<(&[u8], crate::archive::Listing)> {
        let d = self.data()?;
        let body = d.get(offset..).filter(|b| !b.is_empty()).ok_or("That offset is past the end of the buffer.")?;
        if crate::archive::identify(body).is_none() && !body.starts_with(b"hsqs") && !body.starts_with(b"sqsh") {
            return Err(format!("There is no cpio or tar archive, nor a SquashFS or JFFS2 file system, at {offset:X}. Use firmware_map to find one; for a compressed archive, unpack it first with extract_item and open the result."));
        }
        let listing = crate::archive::list(body).map_err(|e| format!("The item at {offset:X} could not be read: {e}."))?;
        Ok((body, listing))
    }

    fn list_archive(&mut self, args: &Value) -> Res<String> {
        let offset = opt_usize(args, "offset", 0)?;
        let start = opt_usize(args, "start", 0)?;
        let limit = opt_usize(args, "limit", 500)?.clamp(1, 10_000);
        let needle = arg(args, "filter").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let (_, listing) = self.archive_at(offset)?;
        let entries = &listing.entries;
        let matching: Vec<(usize, &crate::archive::Entry)> =
            entries.iter().enumerate().filter(|(_, e)| needle.is_empty() || e.name.to_ascii_lowercase().contains(&needle)).collect();
        let noun = listing.format.noun();
        let mut out = format!("{} files in the {noun} at {offset:X}; showing {} from index {start}. Columns: index, mode, size, type, name.\n", matching.len(), matching.len().saturating_sub(start).min(limit));
        for (i, e) in matching.iter().skip(start).take(limit) {
            out += &format!("{i}\t{:04o}\t{}\t{}\t{}\n", e.mode, e.size, e.kind.label(), e.name);
        }
        if start + limit < matching.len() {
            out += &format!("More files follow: call again with start {}.\n", start + limit);
        }
        if let Some(problem) = &listing.problem {
            out += &format!("The {noun} is cut off or damaged ({problem}); these are the files that could be read.\n");
        }
        Ok(out)
    }

    fn extract_file(&mut self, args: &Value) -> Res<String> {
        let offset = opt_usize(args, "offset", 0)?;
        let path = PathBuf::from(need_str(args, "path")?);
        let overwrite = flag(args, "overwrite", false);
        let (body, listing) = self.archive_at(offset)?;
        let entries = &listing.entries;
        let entry = match (arg(args, "index").and_then(Value::as_usize), arg(args, "name").and_then(Value::as_str)) {
            (Some(i), _) => entries.get(i).ok_or(format!("There is no file with index {i}; the list holds {}.", entries.len()))?,
            (None, Some(name)) => {
                let hits: Vec<&crate::archive::Entry> = entries.iter().filter(|e| e.name == name).collect();
                match hits.len() {
                    1 => hits[0],
                    0 => return Err(format!("No file is named exactly \"{name}\". Use list_archive to see the names.")),
                    n => return Err(format!("{n} files are named \"{name}\". Use index instead.")),
                }
            }
            (None, None) => return Err("Give the file to save as index or name.".into()),
        };
        let bytes = listing.read(body, entry).map_err(|e| format!("\"{}\" could not be read: {e}.", entry.name))?;
        write_new(&path, &bytes, overwrite)?;
        Ok(format!("Saved \"{}\" ({} bytes, {}) to {}.", entry.name, bytes.len(), entry.kind.label(), path.display()))
    }

    fn find_secrets(&mut self, args: &Value) -> Res<String> {
        use crate::secrets::Kind;
        let limit = opt_usize(args, "limit", 200)?.clamp(1, 5000);
        let start = opt_usize(args, "start", 0)?;
        let want = arg(args, "kind").and_then(Value::as_str).map(str::to_ascii_lowercase);
        let only: Option<Kind> = match want.as_deref() {
            None => None,
            Some("keys") => Some(Kind::PrivateKey),
            Some("certificates") => Some(Kind::Certificate),
            Some("hashes") => Some(Kind::PasswordHash),
            Some("wifi") => Some(Kind::WiFi),
            Some("credentials") => Some(Kind::Credential),
            Some("tokens") => Some(Kind::Token),
            Some("urls") => Some(Kind::Url),
            Some("emails") => Some(Kind::Email),
            Some("addresses") => Some(Kind::Address),
            Some("crypto") => Some(Kind::Crypto),
            Some(other) => return Err(format!("Unknown kind \"{other}\". Use keys, certificates, hashes, wifi, credentials, tokens, urls, emails, addresses or crypto.")),
        };
        let digits = self.digits();
        let scan = crate::secrets::scan(self.data()?);
        let all = &scan.finds;
        let finds: Vec<&crate::secrets::Find> = all.iter().filter(|f| only.is_none_or(|k| f.kind == k)).collect();
        if finds.is_empty() {
            return Ok(match &want {
                Some(k) => format!("No finds of kind \"{k}\". Call find_secrets without a kind to see what there is."),
                None => "Nothing matched. Keys, hashes and credentials turn up mostly in Linux-based firmware; a bare game or appliance dump may hold none.".into(),
            });
        }
        let mut out = format!("{} finds", finds.len());
        if only.is_none() {
            let tally = crate::secrets::tally(all);
            out += &format!(" ({})", tally.iter().map(|(k, n)| format!("{} {}", n, k.label().to_ascii_lowercase())).collect::<Vec<_>>().join(", "));
        }
        out += &format!("; showing {} from index {start}. These are leads matched by shape, not proof. Columns: offset (hex), type, name, detail.\n", finds.len().saturating_sub(start).min(limit));
        for f in finds.iter().skip(start).take(limit) {
            out += &format!("{:0digits$X}\t{}\t{}\t{}\n", f.offset, f.kind.label(), f.what, f.detail);
        }
        if start + limit < finds.len() {
            out += &format!("More follow: call again with start {}.\n", start + limit);
        }
        if scan.capped {
            out += &format!("The search stopped at its limit of {} finds, so finds in text towards the end of the buffer are missing. Keys and algorithm tables are always searched in full.\n", crate::secrets::MAX_FINDS);
        }
        Ok(out)
    }

    fn compare_dumps(&mut self, args: &Value) -> Res<String> {
        let path = PathBuf::from(need_str(args, "path")?);
        let limit = opt_usize(args, "limit", 50)?.clamp(1, 1000);
        let d = self.data()?;
        let other = crate::fileio::load(&path)?;
        let diff = crate::compare::diff(d, &other);
        let digits = self.digits();
        let mut out = String::new();
        if diff.lens.0 != diff.lens.1 {
            out += &format!("The buffer holds {} bytes and {} holds {}; only the first {} can be compared.\n", diff.lens.0, path.display(), diff.lens.1, diff.common);
        }
        if diff.bytes == 0 {
            return Ok(out + &format!("No differences in the {} bytes both hold.", diff.common));
        }
        out += &format!("{} bytes differ in {} areas; showing {}. Columns: offset (hex), length, bytes in the buffer, bytes in the other dump.\n", diff.bytes, diff.areas.len(), diff.areas.len().min(limit));
        for a in diff.areas.iter().take(limit) {
            let shown = a.start..a.end.min(a.start + 16);
            let more = if a.len() > 16 { " ..." } else { "" };
            out += &format!("{:0digits$X}\t{}\t{}{more}\t{}{more}\n", a.start, a.len(), hex(&d[shown.clone()]), hex(&other[shown]));
        }
        Ok(out)
    }

    fn checksums(&mut self, args: &Value) -> Res<String> {
        let d = self.data()?;
        let offset = need_usize(args, "offset")?;
        let length = need_usize(args, "length")?;
        let end = offset.checked_add(length).filter(|&e| e <= d.len() && length > 0).ok_or("That range is not inside the buffer.")?;
        let mut out = format!("Checksums of {offset:06X}-{:06X} ({length} bytes):\n", end - 1);
        for algo in crate::checksum::Algo::ALL {
            out += &format!("{}\t{:0w$X}\n", algo.label(), algo.compute(&d[offset..end]), w = algo.width() * 2);
        }
        let hits = crate::checksum::find(d, offset..end);
        if hits.is_empty() {
            out += "None of these values is stored in the buffer outside the range. The checksum may cover a different range, be of another kind, or sit inside the range.\n";
        } else {
            out += "Stored in the buffer:\n";
            for h in hits.iter().take(40) {
                out += &format!("{:06X}\t{}, {} byte first\n", h.at, h.algo.label(), if h.big_endian { "high" } else { "low" });
            }
            out += "Two-byte matches can be chance; four-byte ones rarely are.\n";
        }
        Ok(out)
    }

    fn render_pixels(&mut self, args: &Value) -> Res<String> {
        use crate::pixels::Format;
        let d = self.data()?;
        let offset = need_usize(args, "offset")?;
        let path = PathBuf::from(need_str(args, "path")?);
        let rows = opt_usize(args, "rows", 512)?.clamp(1, 4096);
        if offset >= d.len() {
            return Err("That offset is past the end of the buffer.".into());
        }
        let format = match arg(args, "format").and_then(Value::as_str) {
            None => Format::Rgb565Le,
            Some(key) => Format::ALL.into_iter().find(|f| f.key() == key).ok_or_else(|| format!("Unknown format \"{key}\". Use one of: {}.", Format::ALL.map(|f| f.key()).join(", ")))?,
        };
        let (width, guessed) = match arg(args, "width") {
            Some(w) => (w.as_usize().filter(|w| (1..=4096).contains(w)).ok_or("\"width\" must be between 1 and 4096.")?, false),
            None => (crate::pixels::guess_width(&d[offset..], format).ok_or("No width stands out for this data in this format. It may not be a plain picture; give a width to draw it anyway.")?, true),
        };
        let palette = match (arg(args, "palette_offset"), format.palette_size()) {
            (None, _) => None,
            (Some(_), None) => return Err("A palette only applies to the formats index4 and index8.".into()),
            (Some(at), Some(count)) => {
                let at = at.as_usize().filter(|&at| at < d.len()).ok_or("\"palette_offset\" must be an address inside the buffer.")?;
                let stored = match arg(args, "palette_format").and_then(Value::as_str) {
                    None => Format::Rgb565Le,
                    Some(key) => Format::COLOURS.into_iter().find(|f| f.key() == key).ok_or_else(|| format!("Unknown palette format \"{key}\". Use one of: {}.", Format::COLOURS.map(|f| f.key()).join(", ")))?,
                };
                Some(crate::pixels::palette(&d[at..], stored, count).ok_or(format!("There are not {count} colours in that format between {at:X} and the end of the buffer."))?)
            }
        };
        let (rgba, drawn) = crate::pixels::render_with(&d[offset..], width, rows, format, palette.as_deref());
        if drawn == 0 {
            return Err("There is not enough data there for one row at that width.".into());
        }
        write_new(&path, &crate::codec::png_encode(width as u32, drawn as u32, &rgba), flag(args, "overwrite", false))?;
        let colours = match (format.palette_size(), &palette) {
            (Some(_), None) => " No palette was given, so shades of grey stand in for the colours.",
            _ => "",
        };
        Ok(format!("Saved {width} x {drawn} pixels ({}) from {offset:X} to {}.{}{colours}", format.label(), path.display(), if guessed { " The width was guessed." } else { "" }))
    }

    fn list_notes(&mut self) -> Res<String> {
        if self.notes.is_empty() {
            return Ok("There are no notes on this dump yet.".into());
        }
        let mut out = String::from("Columns: offset (hex), length, name, text.\n");
        for n in &self.notes {
            out += &format!("{:06X}\t{}\t{}\t{}\n", n.offset, n.len, n.name, n.text.replace('\n', " / "));
        }
        Ok(out)
    }

    fn add_note(&mut self, args: &Value) -> Res<String> {
        let size = self.data()?.len();
        let offset = need_usize(args, "offset")?;
        let len = opt_usize(args, "length", 1)?.max(1);
        if offset >= size {
            return Err("That offset is past the end of the buffer.".into());
        }
        let name = need_str(args, "name")?.to_string();
        let note = crate::notes::Note { offset, len: len.min(size - offset), name, color: self.notes.len() % crate::notes::COLORS.len(), text: arg(args, "text").and_then(Value::as_str).unwrap_or("").to_string() };
        self.notes.push(note);
        self.notes.sort_by_key(|n| n.offset);
        match &self.file {
            Some(file) => {
                crate::notes::save(file, &self.notes)?;
                Ok(format!("Noted. Saved to {}", crate::notes::file_for(file).display()))
            }
            None => Ok("Noted. The buffer has no file yet: the notes are written when it is saved with save_dump.".into()),
        }
    }

    // ------------------------------------------------------------ programmer

    fn chip_line(&self, i: usize) -> String {
        let c = &self.db.chips[i];
        format!("{}\t{}\t{}\t{}\t{}{}", c.name, c.brand, c.family.label(), c.size_text(), c.vcc_text(), if c.supported() { "" } else { "\tnot yet supported" })
    }

    fn programmer_status(&mut self) -> Res<String> {
        use crate::ch341::Presence;
        let programmer = match crate::ch341::presence() {
            Presence::VendorDriver => "CH341A connected (chip maker's driver)",
            Presence::RawUsb => "CH341A connected (raw USB)",
            Presence::Absent => "No CH341A programmer found. It has to be plugged in before chips can be reached.",
        };
        let chip = match self.chip {
            Some(i) => format!("Selected chip: {}", self.chip_line(i)),
            None => "No chip selected. Use detect_chip, or search_chips and select_chip.".into(),
        };
        let writes = if self.allow_write {
            "This server may write and erase chips and send raw bus commands."
        } else {
            "This server is read-only: it cannot write or erase chips or send raw bus commands. The user can allow that by starting it with --allow-write."
        };
        Ok(format!("{programmer}\n{chip}\n{writes}"))
    }

    fn search_chips(&mut self, args: &Value) -> Res<String> {
        let query = need_str(args, "query")?;
        let limit = opt_usize(args, "limit", 30)?.clamp(1, 500);
        let found = self.db.search(query);
        if found.is_empty() {
            return Ok(format!("No chip in the list matches \"{query}\"."));
        }
        let mut out = format!("{} chips match; showing {}. Columns: name, maker, type, size, voltage.\n", found.len(), found.len().min(limit));
        for &i in found.iter().take(limit) {
            out += &self.chip_line(i);
            out.push('\n');
        }
        Ok(out)
    }

    fn select_chip(&mut self, args: &Value) -> Res<String> {
        let name = need_str(args, "name")?;
        let i = self.db.chips.iter().position(|c| c.name.eq_ignore_ascii_case(name) || c.display_name().eq_ignore_ascii_case(name)).ok_or_else(|| format!("No chip is named \"{name}\". Use search_chips to find the exact name."))?;
        self.chip = Some(i);
        Ok(format!("Selected: {}", self.chip_line(i)))
    }

    /// Run a chip operation and wait for it. Returns the log and the outcome.
    fn run(&self, job: Job, read_passes: u8) -> (String, Res<Outcome>) {
        use crate::ch341::{I2cSpeed, UsbAccess};
        let (tx, rx) = std::sync::mpsc::channel();
        let cx = ops::Context {
            tx,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            skip_ff: self.settings.skip_ff,
            i2c_speed: I2cSpeed::ALL[self.settings.i2c_speed as usize & 3],
            usb_access: UsbAccess::from_code(self.settings.usb_access),
            i2c_pins: 0,
            contact_check: self.settings.contact_check,
            // a chip is never changed from here without a backup
            backup_dir: crate::platform::backup_dir(),
            read_passes,
            slow_spi: self.settings.slow_spi,
        };
        ops::run(job, cx);
        let mut log = String::new();
        let mut outcome = Err("The operation ended without a result.".to_string());
        for msg in rx.try_iter() {
            match msg {
                Msg::Log(line) => {
                    log += &line;
                    log.push('\n');
                }
                Msg::Progress(..) => {}
                Msg::Done(result) => outcome = result,
            }
        }
        (log, outcome)
    }

    /// The outcome of a chip operation as a tool result: the log, then what happened.
    fn finish(log: String, outcome: Res<Outcome>, done: impl FnOnce(Outcome) -> Res<String>) -> Res<String> {
        match outcome.and_then(done) {
            Ok(text) => Ok(format!("{log}{text}")),
            Err(e) => Err(format!("{log}{e}")),
        }
    }

    fn job_chip(&self) -> Res<crate::chipdb::Chip> {
        match self.chip.map(|i| &self.db.chips[i]) {
            None => Err("No chip is selected. Use detect_chip, or search_chips and select_chip.".into()),
            Some(c) if !c.supported() => Err(format!("{} is listed but not yet supported by this version.", c.display_name())),
            Some(c) => Ok(c.clone()),
        }
    }

    fn detect_chip(&mut self) -> Res<String> {
        let (log, outcome) = self.run(Job::Detect, 1);
        let outcome = match outcome {
            Ok(Outcome::Detected { id, i2c, sfdp }) => (id, i2c, sfdp),
            Ok(_) => return Err(format!("{log}Detection gave no answer.")),
            Err(e) => return Err(format!("{log}{e}")),
        };
        let (id, i2c, sfdp) = outcome;
        let mut out = log;
        if id.is_empty() {
            if i2c.is_empty() {
                return Err(format!("{out}No chip answered. Check that the chip is seated correctly (pin 1) and the adapter matches it. {}", ops::ON_BOARD_ADVICE));
            }
            out += &format!("I2C memory answered at {}. I2C chips cannot report their type: 'size' in bus_probe estimates the size, then pick the 24Cxx part with search_chips and select_chip.", i2c.iter().map(|a| format!("0x{a:02X}")).collect::<Vec<_>>().join(", "));
            return Ok(out);
        }
        let mut matches = self.db.find_by_id(&id);
        matches.retain(|&i| !self.db.chips[i].name.starts_with("Unlisted "));
        if let Some(info) = sfdp {
            out += &format!("The chip describes itself as {}.\n", crate::chipdb::human_size(info.size));
            let agreeing: Vec<usize> = matches.iter().copied().filter(|&i| self.db.chips[i].size == info.size).collect();
            if !agreeing.is_empty() {
                matches = agreeing;
            }
        }
        match (matches.len(), sfdp) {
            (0, Some(info)) => {
                let brand = self.db.maker_name(id[0]).unwrap_or_else(|| "Unknown".into());
                let i = self.db.add_or_replace(crate::chipdb::Chip::self_described(&id, info.size, info.page, brand));
                self.chip = Some(i);
                out += &format!("The ID is not in the chip list, so the size and page size the chip reports are used.\nSelected: {}", self.chip_line(i));
            }
            (0, None) => out += "The ID is not in the chip list and the chip does not describe itself. Find the part with search_chips and choose it with select_chip.",
            (1, _) => {
                self.chip = Some(matches[0]);
                out += &format!("Selected: {}", self.chip_line(matches[0]));
            }
            (n, _) => {
                out += &format!("{n} chips share this ID. Choose one with select_chip, going by the marking on the chip and its voltage:\n");
                for &i in matches.iter().take(40) {
                    out += &self.chip_line(i);
                    out.push('\n');
                }
            }
        }
        Ok(out)
    }

    fn read_chip(&mut self, args: &Value) -> Res<String> {
        let chip = self.job_chip()?;
        let passes = match opt_usize(args, "passes", 1)? {
            1 => 1,
            3 => 3,
            5 => 5,
            _ => return Err("\"passes\" must be 1, 3 or 5.".into()),
        };
        let save_to = arg(args, "save_to").and_then(Value::as_str).map(PathBuf::from);
        if let Some(path) = &save_to {
            if path.exists() && !flag(args, "overwrite", false) {
                return Err(format!("{} already exists. Pass overwrite true to replace it, or choose another name. The chip was not read.", path.display()));
            }
        }
        let name = chip.display_name().to_string();
        let (log, outcome) = self.run(Job::Read(chip), passes);
        let data = match outcome {
            Ok(Outcome::Data(data)) => data,
            Ok(_) => return Err(format!("{log}The read gave no data.")),
            Err(e) => return Err(format!("{log}{e}")),
        };
        let size = data.len();
        self.set_buffer(data, format!("chip {name}, read just now"), None);
        let mut out = format!("{log}The buffer now holds the {size} bytes read from {name}.");
        if let Some(path) = save_to {
            crate::fileio::save(&path, &self.buffer)?;
            out += &format!(" Saved to {}.", path.display());
            self.file = Some(path);
        } else {
            out += " It is not saved to a file yet: use save_dump to keep it.";
        }
        Ok(out)
    }

    fn verify_chip(&mut self) -> Res<String> {
        let chip = self.job_chip()?;
        let data = self.data()?.to_vec();
        let (log, outcome) = self.run(Job::Verify { chip, data }, 1);
        Self::finish(log, outcome, |_| Ok("The chip matches the buffer.".into()))
    }

    fn bus(&mut self, args: &Value, raw: bool) -> Res<String> {
        let lines = arg(args, "commands").and_then(Value::as_array).ok_or("\"commands\" is needed: a list of command lines.")?;
        let mut commands = Vec::new();
        for line in lines {
            let line = line.as_str().ok_or("Each command must be a line of text.")?;
            let Some(command) = crate::bus::parse_line(line).map_err(|e| format!("\"{line}\": {e}"))? else { continue };
            if !raw && matches!(command.op, crate::bus::Op::Spi { .. } | crate::bus::Op::I2c { .. }) {
                return Err(format!("\"{line}\" is a raw command, which can change a chip. bus_probe only runs scan, regs, size, hidden and delay; raw commands need bus_raw."));
            }
            commands.push(command);
        }
        if commands.is_empty() {
            return Err("There are no commands to run.".into());
        }
        let (log, outcome) = self.run(Job::Bus(commands), 1);
        Self::finish(log, outcome, |o| match o {
            Outcome::Bus { lines, .. } => Ok(lines.into_iter().map(|l| l.text).collect::<Vec<_>>().join("\n")),
            _ => Err("The commands gave no answer.".into()),
        })
    }

    fn write_chip(&mut self, args: &Value) -> Res<String> {
        let chip = self.job_chip()?;
        let data = self.data()?.to_vec();
        if data.len() > chip.size as usize {
            return Err(format!("The buffer ({} bytes) is larger than the chip ({} bytes). Nothing was written.", data.len(), chip.size));
        }
        if crate::platform::backup_dir().is_none() {
            return Err("No backup folder is available on this system, so the chip is left untouched.".into());
        }
        let job = if flag(args, "changes_only", false) {
            Job::WriteChanged { chip, data }
        } else {
            Job::Write { chip, data, steps: ops::WriteSteps { unprotect: self.settings.write_unprotect, erase: true, blank_check: false, write: true, verify: true } }
        };
        let (log, outcome) = self.run(job, 1);
        Self::finish(log, outcome, |_| Ok("The chip was written and checked against the buffer.".into()))
    }

    fn erase_chip(&mut self) -> Res<String> {
        let chip = self.job_chip()?;
        if crate::platform::backup_dir().is_none() {
            return Err("No backup folder is available on this system, so the chip is left untouched.".into());
        }
        let (log, outcome) = self.run(Job::Erase(chip), 1);
        Self::finish(log, outcome, |_| Ok("The chip was erased.".into()))
    }

    fn call(&mut self, name: &str, args: &Value) -> Res<String> {
        let Some(tool) = TOOLS.iter().find(|t| t.name == name) else { return Err(format!("There is no tool named \"{name}\".")) };
        if tool.writes && !self.allow_write {
            return Err(format!("{name} can change a chip, and this server was started read-only. The user can allow it by starting the server with --allow-write."));
        }
        match name {
            "open_dump" => self.open_dump(args),
            "save_dump" => self.save_dump(args),
            "put_file" => self.put_file(args),
            "dump_info" => self.dump_info(),
            "firmware_map" => self.firmware_map(args),
            "read_bytes" => self.read_bytes(args),
            "table_rows" => self.table_rows(args),
            "transform" => self.transform(args),
            "find_strings" => self.find_strings(args),
            "search_bytes" => self.search_bytes(args),
            "extract_item" => self.extract_item(args),
            "extract_all" => self.extract_all(args),
            "compare_dumps" => self.compare_dumps(args),
            "find_secrets" => self.find_secrets(args),
            "list_archive" => self.list_archive(args),
            "extract_file" => self.extract_file(args),
            "checksums" => self.checksums(args),
            "render_pixels" => self.render_pixels(args),
            "list_notes" => self.list_notes(),
            "add_note" => self.add_note(args),
            "programmer_status" => self.programmer_status(),
            "search_chips" => self.search_chips(args),
            "select_chip" => self.select_chip(args),
            "detect_chip" => self.detect_chip(),
            "read_chip" => self.read_chip(args),
            "verify_chip" => self.verify_chip(),
            "bus_probe" => self.bus(args, false),
            "bus_raw" => self.bus(args, true),
            "write_chip" => self.write_chip(args),
            "erase_chip" => self.erase_chip(),
            _ => Err(format!("There is no tool named \"{name}\".")),
        }
    }

    /// Answer one message. Notifications get no answer.
    fn handle(&mut self, line: &str) -> Option<String> {
        let reply = |id: Value, body: (&str, Value)| json::to_string(&object(vec![("jsonrpc", text("2.0")), ("id", id), body]));
        let error = |id: Value, code: i32, message: &str| reply(id, ("error", object(vec![("code", Value::Num(f64::from(code))), ("message", text(message))])));
        let message = match json::parse(line) {
            Ok(m) => m,
            Err(e) => return Some(error(Value::Null, -32700, &format!("The message is not valid JSON: {e}"))),
        };
        let id = message.get("id").cloned();
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            // an answer to something this server never asked: nothing to do
            return id.filter(|_| message.get("result").is_none() && message.get("error").is_none()).map(|id| error(id, -32600, "The message names no method."));
        };
        let empty = Value::Obj(Vec::new());
        let params = message.get("params").unwrap_or(&empty);
        let id = id?; // a notification: no answer is sent
        Some(match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
                let version = VERSIONS.iter().copied().find(|v| *v == asked).unwrap_or(VERSIONS[0]);
                let instructions = format!(
                    "Burnish ChipFlash reads memory chips with a CH341A USB programmer and analyses firmware dumps. Start with open_dump (a file) or detect_chip then read_chip (a chip in the programmer); then firmware_map gives the overview, and find_strings, read_bytes, search_bytes, table_rows, extract_item and compare_dumps dig in; find_secrets gathers keys, credentials and crypto constants; transform and render_pixels help with data in a format of the device's own. Offsets are hex in results and may be given as hex text such as 0x1000. The firmware map's guesses and the bus tools' hints are estimates. {}",
                    if self.allow_write { "Writing and erasing chips is allowed in this session; both replace what a chip holds, so do either only when the user asks for it." } else { "This session is read-only: chips cannot be written or erased." }
                );
                reply(
                    id,
                    (
                        "result",
                        object(vec![
                            ("protocolVersion", text(version)),
                            ("capabilities", object(vec![("tools", empty.clone())])),
                            ("serverInfo", object(vec![("name", text("burnish-chipflash")), ("title", text("Burnish ChipFlash")), ("version", text(env!("CARGO_PKG_VERSION")))])),
                            ("instructions", text(instructions)),
                        ]),
                    ),
                )
            }
            "ping" => reply(id, ("result", empty.clone())),
            "tools/list" => {
                let tools: Vec<Value> = TOOLS
                    .iter()
                    .filter(|t| self.allow_write || !t.writes)
                    .map(|t| {
                        object(vec![
                            ("name", text(t.name)),
                            ("description", text(t.description)),
                            ("inputSchema", json::parse(t.schema).unwrap_or(Value::Null)),
                            ("annotations", object(vec![("readOnlyHint", Value::Bool(!t.writes)), ("destructiveHint", Value::Bool(t.writes))])),
                        ])
                    })
                    .collect();
                reply(id, ("result", object(vec![("tools", Value::Arr(tools))])))
            }
            "tools/call" => {
                let Some(name) = params.get("name").and_then(Value::as_str) else { return Some(error(id, -32602, "tools/call needs the name of a tool.")) };
                let args = params.get("arguments").unwrap_or(&empty);
                let (body, failed) = match self.call(name, args) {
                    Ok(body) => (body, false),
                    Err(body) => (body, true),
                };
                reply(id, ("result", object(vec![("content", Value::Arr(vec![object(vec![("type", text("text")), ("text", text(body))])])), ("isError", Value::Bool(failed))])))
            }
            other => error(id, -32601, &format!("This server does not know the method \"{other}\".")),
        })
    }
}

/// Serve agents over standard input and output until the input closes.
pub fn serve(allow_write: bool) {
    let mut session = Session::new(allow_write);
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(answer) = session.handle(&line) {
            if writeln!(stdout, "{answer}").and_then(|_| stdout.flush()).is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(allow_write: bool) -> Session {
        Session { buffer: Vec::new(), source: String::new(), file: None, map: None, notes: Vec::new(), db: ChipDb::builtin(), chip: None, settings: Settings::default(), allow_write }
    }

    /// Call a tool the way an agent would; returns the text and whether it failed.
    fn call(s: &mut Session, name: &str, args: &str) -> (String, bool) {
        let line = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{name}","arguments":{args}}}}}"#);
        let answer = json::parse(&s.handle(&line).unwrap()).unwrap();
        let result = answer.get("result").unwrap();
        let body = result.get("content").and_then(Value::as_array).unwrap()[0].get("text").and_then(Value::as_str).unwrap().to_string();
        (body, result.get("isError").and_then(Value::as_bool).unwrap())
    }

    fn path_arg(p: &Path) -> String {
        json::to_string(&text(p.display().to_string()))
    }

    #[test]
    fn the_handshake_lists_tools_and_hides_the_dangerous_ones() {
        let mut s = session(false);
        let hello = json::parse(&s.handle(r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{}}}"#).unwrap()).unwrap();
        assert_eq!(hello.get("result").and_then(|r| r.get("protocolVersion")).and_then(Value::as_str), Some("2025-03-26"));
        assert_eq!(s.handle(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#), None);
        let names = |s: &mut Session| -> Vec<String> {
            let list = json::parse(&s.handle(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap()).unwrap();
            list.get("result").and_then(|r| r.get("tools")).and_then(Value::as_array).unwrap().iter().map(|t| t.get("name").and_then(Value::as_str).unwrap().to_string()).collect()
        };
        let read_only = names(&mut s);
        assert!(read_only.contains(&"firmware_map".to_string()) && !read_only.contains(&"write_chip".to_string()));
        assert_eq!(names(&mut session(true)).len(), TOOLS.len());
        // every schema is valid JSON, and a hidden tool cannot be called anyway
        assert!(TOOLS.iter().all(|t| json::parse(t.schema).is_ok()));
        let (body, failed) = call(&mut s, "erase_chip", "{}");
        assert!(failed && body.contains("read-only"), "{body}");
        let (body, failed) = call(&mut s, "bus_probe", r#"{"commands":["spi 06"]}"#);
        assert!(failed && body.contains("raw command"), "{body}");
        assert!(s.handle("not json").unwrap().contains("-32700"));
        assert!(s.handle(r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#).unwrap().contains("-32601"));
    }

    #[test]
    fn a_dump_can_be_opened_and_analysed() {
        let dir = std::env::temp_dir().join(format!("burnish-agent-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut dump = vec![0xFFu8; 0x4000];
        dump[0x100..0x118].copy_from_slice(b"firmware version 1.2.3\0\0");
        let packed = crate::unpack::samples::hex(crate::unpack::samples::ZLIB_HELLO);
        dump[0x1000..0x1000 + packed.len()].copy_from_slice(&packed);
        let file = dir.join("dump.bin");
        std::fs::write(&file, &dump).unwrap();

        let mut s = session(false);
        let (body, failed) = call(&mut s, "firmware_map", "{}");
        assert!(failed && body.contains("open_dump"), "{body}");
        let (body, failed) = call(&mut s, "open_dump", &format!(r#"{{"path":{}}}"#, path_arg(&file)));
        assert!(!failed && body.contains("16384 bytes"), "{body}");
        assert!(call(&mut s, "dump_info", "{}").0.contains("Size: 16384 bytes"));

        // a file put at an offset changes just those bytes, and one that does not fit changes nothing
        let piece = dir.join("piece.bin");
        std::fs::write(&piece, [1u8, 2, 3, 0xFF]).unwrap();
        let (body, failed) = call(&mut s, "put_file", &format!(r#"{{"path":{},"offset":"0x3000"}}"#, path_arg(&piece)));
        assert!(!failed && body.contains("003000-003003") && body.contains("3 bytes changed"), "{body}");
        assert_eq!(&s.buffer[0x2FFF..0x3005], &[0xFF, 1, 2, 3, 0xFF, 0xFF]);
        let (body, failed) = call(&mut s, "put_file", &format!(r#"{{"path":{},"offset":"0x3FFE"}}"#, path_arg(&piece)));
        assert!(failed && body.contains("does not fit"), "{body}");
        assert_eq!(s.buffer.len(), 0x4000);
        std::fs::write(&piece, [0xFFu8; 4]).unwrap();
        assert!(!call(&mut s, "put_file", &format!(r#"{{"path":{},"offset":"0x3000"}}"#, path_arg(&piece))).1);
        let (map, _) = call(&mut s, "firmware_map", "{}");
        assert!(map.contains("001000\t") && map.contains("can unpack"), "{map}");
        let (strings, _) = call(&mut s, "find_strings", r#"{"filter":"VERSION"}"#);
        assert!(strings.contains("000100\tfirmware version 1.2.3"), "{strings}");
        let (bytes, _) = call(&mut s, "read_bytes", r#"{"offset":"0x100","length":16}"#);
        assert!(bytes.starts_with("000100  66 69 72 6D"), "{bytes}");
        assert!(call(&mut s, "search_bytes", r#"{"text":"version"}"#).0.contains("000109"));
        assert!(call(&mut s, "search_bytes", r#"{"hex":"66 69 72 6d"}"#).0.contains("000100"));

        let out = dir.join("hello.bin");
        let (body, failed) = call(&mut s, "extract_item", &format!(r#"{{"offset":4096,"unpack":true,"path":{}}}"#, path_arg(&out)));
        assert!(!failed, "{body}");
        assert!(std::fs::read(&out).unwrap().starts_with(b"hello"));
        // a file that exists is not replaced unless asked
        assert!(call(&mut s, "extract_item", &format!(r#"{{"offset":4096,"path":{}}}"#, path_arg(&out))).1);

        let mut other = dump.clone();
        other[0x2000] = 0;
        let other_file = dir.join("other.bin");
        std::fs::write(&other_file, &other).unwrap();
        let (diff, _) = call(&mut s, "compare_dumps", &format!(r#"{{"path":{}}}"#, path_arg(&other_file)));
        assert!(diff.contains("1 bytes differ in 1 areas") && diff.contains("002000\t1\tFF\t00"), "{diff}");
        assert!(call(&mut s, "checksums", r#"{"offset":256,"length":24}"#).0.contains("CRC-32\t"));

        let (body, failed) = call(&mut s, "add_note", r#"{"offset":"0x100","length":24,"name":"Version text","text":"plain ASCII"}"#);
        assert!(!failed, "{body}");
        assert!(call(&mut s, "list_notes", "{}").0.contains("000100\t24\tVersion text\tplain ASCII"));
        assert_eq!(crate::notes::load(&file).len(), 1);
        assert!(call(&mut s, "read_bytes", r#"{"offset":99999}"#).1);

        // a range is unscrambled and unpacked, and can become the buffer
        let (body, failed) = call(&mut s, "transform", r#"{"offset":"0x100","length":8,"steps":["xor 20"]}"#);
        assert!(!failed && body.contains("|FIRMWARE|"), "{body}");
        assert!(call(&mut s, "transform", r#"{"offset":0,"steps":["shuffle"]}"#).1);
        let (strings, _) = call(&mut s, "find_strings", r#"{"min_length":4}"#);
        assert!(!strings.contains("more are runs"), "{strings}");
        let mut packed = Vec::new();
        b"hello, this is run-length text!!".iter().for_each(|&c| packed.extend([1, c]));
        packed.extend([40, b'A']);
        std::fs::write(&file, &packed).unwrap();
        call(&mut s, "open_dump", &format!(r#"{{"path":{}}}"#, path_arg(&file)));
        let (body, failed) = call(&mut s, "transform", r#"{"offset":0,"steps":["unrle count-value"],"as_buffer":true}"#);
        assert!(!failed && body.contains("give 72 bytes"), "{body}");
        let (strings, _) = call(&mut s, "find_strings", "{}");
        assert!(strings.contains("000000\thello, this is run-length text!!AAAA"), "{strings}");
        call(&mut s, "open_dump", &format!(r#"{{"path":{}}}"#, path_arg(&file)));
        std::fs::write(&file, [b"menu text here\0".as_slice(), &[b'U'; 40], &[0], b"more words\0"].concat()).unwrap();
        call(&mut s, "open_dump", &format!(r#"{{"path":{}}}"#, path_arg(&file)));
        let (strings, _) = call(&mut s, "find_strings", "{}");
        assert!(strings.starts_with("2 strings match") && strings.contains("1 more are runs") && !strings.contains("UUUU"), "{strings}");
        assert!(call(&mut s, "find_strings", r#"{"varied_only":false}"#).0.contains("UUUU"));

        // palette pictures
        let picture = dir.join("p.png");
        let mut d = vec![0x00, 0xF8, 0xE0, 0x07];
        d.resize(32, 0);
        d.extend([0x01u8; 64]);
        std::fs::write(&file, &d).unwrap();
        call(&mut s, "open_dump", &format!(r#"{{"path":{}}}"#, path_arg(&file)));
        let (body, failed) = call(&mut s, "render_pixels", &format!(r#"{{"offset":32,"width":16,"format":"index4","palette_offset":0,"path":{}}}"#, path_arg(&picture)));
        assert!(!failed && body.contains("16 x 8 pixels"), "{body}");
        assert!(call(&mut s, "render_pixels", &format!(r#"{{"offset":32,"width":16,"format":"index8","palette_offset":0,"overwrite":true,"path":{}}}"#, path_arg(&picture))).0.contains("not 256 colours"));
        assert!(call(&mut s, "table_rows", r#"{"offset":0}"#).0.contains("no offset tables"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chips_can_be_found_and_selected_without_a_programmer() {
        let mut s = session(false);
        let (found, _) = call(&mut s, "search_chips", r#"{"query":"25q64"}"#);
        assert!(found.contains("chips match"), "{found}");
        let (body, failed) = call(&mut s, "read_chip", "{}");
        assert!(failed && body.contains("No chip is selected"), "{body}");
        let name = s.db.chips.iter().find(|c| c.supported()).unwrap().name.clone();
        let (body, failed) = call(&mut s, "select_chip", &format!(r#"{{"name":{}}}"#, json::to_string(&text(name))));
        assert!(!failed && body.starts_with("Selected:"), "{body}");
        assert!(call(&mut s, "select_chip", r#"{"name":"no such chip"}"#).1);
    }
}
