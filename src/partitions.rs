//! Finding out how a device divides its flash memory, from what the firmware
//! itself says about it. Three places are read:
//!
//! - the `mtdparts=` setting in a boot loader's environment or the kernel's
//!   command line, such as `mtdparts=spi0.0:256k(u-boot),64k(env),-(firmware)`;
//! - a device tree, whose flash node lists its partitions with a `label` and
//!   a `reg` (offset and size) each;
//! - the partition table of an ESP32 module.
//!
//! All of them count offsets from the start of the flash chip, so they fit a
//! dump of the whole chip. In a dump of one part of it they are still worth
//! knowing, but the offsets will not line up.

/// One partition of a flash chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partition {
    pub offset: u64,
    /// `None` when the partition takes whatever is left of the chip.
    pub len: Option<u64>,
    pub name: String,
    pub read_only: bool,
    /// What kind of partition it is, where the source says.
    pub note: String,
}

/// The partitions of one flash chip, as one source describes them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    /// Where this was read from, for the user: "boot arguments at 040010".
    pub source: String,
    /// The chip's name in the source, when it gives one.
    pub device: String,
    pub parts: Vec<Partition>,
}

impl Table {
    /// The same partitions as another table, wherever each was found.
    fn same_parts(&self, other: &Table) -> bool {
        self.parts == other.parts
    }

    /// How many of the partitions begin inside a buffer of `len` bytes.
    pub fn inside(&self, len: usize) -> usize {
        self.parts.iter().filter(|p| p.offset < len as u64).count()
    }
}

/// Most partitions one chip is taken to have; more is a sign of a false find.
const MAX_PARTS: usize = 64;
/// No flash chip a programmer reads is larger than this.
const MAX_FLASH: u64 = 1 << 40;

// ----------------------------------------------------------------- mtdparts

/// A size or offset as the kernel writes them: decimal or `0x` hex, with an
/// optional `k`, `m` or `g`. Returns the value and what follows it.
fn mem_size(s: &str) -> Option<(u64, &str)> {
    let (digits, radix, rest) = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => {
            let end = hex.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(hex.len());
            (&hex[..end], 16, &hex[end..])
        }
        None => {
            let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
            (&s[..end], 10, &s[end..])
        }
    };
    let value = u64::from_str_radix(digits, radix).ok()?;
    let (shift, rest) = match rest.chars().next() {
        Some('k' | 'K') => (10, &rest[1..]),
        Some('m' | 'M') => (20, &rest[1..]),
        Some('g' | 'G') => (30, &rest[1..]),
        _ => (0, rest),
    };
    Some((value.checked_shl(shift).filter(|v| v >> shift == value)?, rest))
}

/// The partitions of one chip from one `id:size(name),size(name)...` definition.
fn mtd_definition(def: &str) -> Option<(String, Vec<Partition>)> {
    // the chip's name ends at the last colon before the first partition's size
    let first_part = def.find(['(', ',']).unwrap_or(def.len());
    let colon = def[..first_part].rfind(':')?;
    let device = def[..colon].to_string();
    let mut parts: Vec<Partition> = Vec::new();
    let mut next = 0u64;
    let mut rest_taken = false;
    for (index, text) in def[colon + 1..].split(',').enumerate() {
        if rest_taken || parts.len() >= MAX_PARTS {
            return None;
        }
        let (len, mut rest) = match text.strip_prefix('-') {
            Some(rest) => (None, rest),
            None => {
                let (n, rest) = mem_size(text)?;
                (Some(n), rest)
            }
        };
        if len == Some(0) {
            return None;
        }
        let mut offset = next;
        if let Some(at) = rest.strip_prefix('@') {
            (offset, rest) = mem_size(at)?;
        }
        let name = match rest.strip_prefix('(') {
            Some(named) => {
                let end = named.find(')')?;
                rest = &named[end + 1..];
                named[..end].to_string()
            }
            None => format!("Partition_{index:03}"),
        };
        let mut read_only = false;
        loop {
            if let Some(r) = rest.strip_prefix("ro") {
                read_only = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("lk").or_else(|| rest.strip_prefix("slc")) {
                rest = r;
            } else {
                break;
            }
        }
        if !rest.is_empty() || name.is_empty() || offset >= MAX_FLASH || len.is_some_and(|n| n > MAX_FLASH) {
            return None;
        }
        match len {
            Some(n) => next = offset + n,
            None => rest_taken = true,
        }
        parts.push(Partition { offset, len, name, read_only, note: String::new() });
    }
    (!parts.is_empty()).then_some((device, parts))
}

/// Every `mtdparts=` setting in `d`.
fn mtdparts(d: &[u8], place: &dyn Fn(usize) -> String) -> Vec<Table> {
    const KEY: &[u8] = b"mtdparts=";
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(hit) = d[from..].windows(KEY.len()).position(|w| w == KEY).map(|p| p + from) {
        from = hit + KEY.len();
        // a boot loader stores the setting as "mtdparts=mtdparts=..."
        let mut start = from;
        if d[start..].starts_with(KEY) {
            start += KEY.len();
            from = start;
        }
        let end = d[start..].iter().position(|&b| !(b.is_ascii_graphic()) || matches!(b, b'"' | b'\'')).map_or(d.len(), |p| start + p);
        let Ok(text) = std::str::from_utf8(&d[start..end]) else { continue };
        for def in text.split(';') {
            if let Some((device, parts)) = mtd_definition(def) {
                // one partition with a made-up name says too little to be worth showing
                if parts.len() >= 2 {
                    out.push(Table { source: format!("the boot arguments {}", place(hit)), device, parts });
                }
            }
        }
    }
    out
}

// ----------------------------------------------------------------- device tree

fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

/// What is remembered of a device tree node while its children are read.
#[derive(Default)]
struct Node {
    name: String,
    label: Option<String>,
    reg: Vec<u8>,
    read_only: bool,
    holds_partitions: bool,
    address_cells: Option<u32>,
    size_cells: Option<u32>,
    /// The partitions found among this node's children.
    parts: Vec<Partition>,
}

/// The partition lists in the device tree blob that begins at the start of `d`.
fn device_tree(d: &[u8], source: &str) -> Vec<Table> {
    let mut out = Vec::new();
    let header = (|| {
        let total = be32(d, 4)? as usize;
        let (structs, strings, version) = (be32(d, 8)? as usize, be32(d, 12)? as usize, be32(d, 20)?);
        let (strings_len, structs_len) = (be32(d, 32)? as usize, be32(d, 36)? as usize);
        let sane = (16..=17).contains(&version) && total <= d.len() && structs.checked_add(structs_len)? <= total && strings.checked_add(strings_len)? <= total;
        sane.then_some((structs, structs_len, strings, strings_len))
    })();
    let Some((structs, structs_len, strings, strings_len)) = header else { return out };
    let names = &d[strings..strings + strings_len];
    let mut stack: Vec<Node> = Vec::new();
    let mut pos = structs;
    let end = structs + structs_len;
    while pos + 4 <= end {
        let token = be32(d, pos).unwrap_or(9);
        pos += 4;
        match token {
            // a node begins: its name follows
            1 => {
                let Some(len) = d[pos..end].iter().position(|&b| b == 0) else { return out };
                let name = String::from_utf8_lossy(&d[pos..pos + len]).to_string();
                pos += (len + 1).div_ceil(4) * 4;
                if stack.len() > 32 {
                    return out;
                }
                stack.push(Node { name, ..Default::default() });
            }
            // a node ends: if it is a partition, hand it to its parent
            2 => {
                let Some(node) = stack.pop() else { return out };
                if !node.parts.is_empty() {
                    let path: String = stack.iter().map(|n| n.name.as_str()).filter(|n| !n.is_empty()).chain([node.name.as_str()]).collect::<Vec<_>>().join("/");
                    let mut parts = node.parts;
                    parts.sort_by_key(|p| p.offset);
                    out.push(Table { source: source.to_string(), device: path, parts });
                }
                let Some(parent) = stack.last_mut() else { continue };
                let listed = parent.holds_partitions || parent.name == "partitions" || node.name.starts_with("partition@");
                let (cells_a, cells_s) = (parent.address_cells.unwrap_or(1) as usize, parent.size_cells.unwrap_or(1) as usize);
                if let (true, Some(label), true) = (listed, node.label, (1..=2).contains(&cells_a) && (1..=2).contains(&cells_s) && node.reg.len() == (cells_a + cells_s) * 4) {
                    let number = |bytes: &[u8]| bytes.iter().fold(0u64, |v, &b| v << 8 | u64::from(b));
                    let (offset, len) = (number(&node.reg[..cells_a * 4]), number(&node.reg[cells_a * 4..]));
                    if !label.is_empty() && len > 0 && offset < MAX_FLASH && len <= MAX_FLASH && parent.parts.len() < MAX_PARTS {
                        parent.parts.push(Partition { offset, len: Some(len), name: label, read_only: node.read_only, note: String::new() });
                    }
                }
            }
            // a property of the node being read
            3 => {
                let (Some(len), Some(name_at)) = (be32(d, pos).map(|v| v as usize), be32(d, pos + 4).map(|v| v as usize)) else { return out };
                pos += 8;
                let Some(value) = d.get(pos..pos.checked_add(len).filter(|&e| e <= end).unwrap_or(usize::MAX)) else { return out };
                pos += len.div_ceil(4) * 4;
                let name = names.get(name_at..).map(|n| &n[..n.iter().position(|&b| b == 0).unwrap_or(n.len())]).unwrap_or(&[]);
                let Some(node) = stack.last_mut() else { continue };
                let text = || String::from_utf8_lossy(value.split(|&b| b == 0).next().unwrap_or(&[])).to_string();
                let cell = || (value.len() == 4).then(|| u32::from_be_bytes([value[0], value[1], value[2], value[3]]));
                match name {
                    b"label" => node.label = Some(text()),
                    b"reg" => node.reg = value.to_vec(),
                    b"read-only" => node.read_only = true,
                    b"compatible" => node.holds_partitions = value.split(|&b| b == 0).any(|c| c == b"fixed-partitions"),
                    b"#address-cells" => node.address_cells = cell(),
                    b"#size-cells" => node.size_cells = cell(),
                    _ => {}
                }
            }
            4 => {}
            _ => break,
        }
    }
    out
}

/// The partition lists of every device tree in `d`.
fn device_trees(d: &[u8], place: &dyn Fn(usize) -> String) -> Vec<Table> {
    const MAGIC: [u8; 4] = [0xD0, 0x0D, 0xFE, 0xED];
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(hit) = d[from..].windows(4).position(|w| w == MAGIC).map(|p| p + from) {
        from = hit + 4;
        out.extend(device_tree(&d[hit..], &format!("the device tree {}", place(hit))));
    }
    out
}

// ----------------------------------------------------------------- ESP32

/// The partition table of an ESP32 module: 32-byte rows that each begin
/// with the bytes AA 50, at the start of a 4 KB block.
fn esp32(d: &[u8]) -> Vec<Table> {
    let mut out = Vec::new();
    for start in (0..d.len().saturating_sub(64)).step_by(0x1000) {
        let mut parts: Vec<Partition> = Vec::new();
        for row in d[start..].chunks_exact(32).take(96) {
            if row[..2] != [0xAA, 0x50] {
                break;
            }
            let (kind, subkind) = (row[2], row[3]);
            let offset = u64::from(u32::from_le_bytes([row[4], row[5], row[6], row[7]]));
            let len = u64::from(u32::from_le_bytes([row[8], row[9], row[10], row[11]]));
            let label = &row[12..28];
            let label = &label[..label.iter().position(|&b| b == 0).unwrap_or(16)];
            if label.is_empty() || !label.iter().all(|b| b.is_ascii_graphic()) || len == 0 || offset < 0x1000 {
                parts.clear();
                break;
            }
            let note = match (kind, subkind) {
                (0, 0) => "program, the factory copy".to_string(),
                (0, 0x10..=0x1F) => format!("program, update slot {}", subkind - 0x10),
                (0, 0x20) => "program, test".to_string(),
                (0, _) => "program".to_string(),
                (1, 0) => "data: which update slot to start".to_string(),
                (1, 1) => "data: radio calibration".to_string(),
                (1, 2) => "data: settings store".to_string(),
                (1, 3) => "data: crash dump".to_string(),
                (1, 4) => "data: keys for the settings store".to_string(),
                (1, 0x81) => "data: FAT file system".to_string(),
                (1, 0x82) => "data: SPIFFS file system".to_string(),
                (1, 0x83) => "data: LittleFS file system".to_string(),
                (1, _) => "data".to_string(),
                _ => format!("type {kind:#04X}"),
            };
            parts.push(Partition { offset, len: Some(len), name: String::from_utf8_lossy(label).to_string(), read_only: false, note });
        }
        if parts.len() >= 2 && parts.windows(2).all(|w| w[0].offset < w[1].offset) {
            out.push(Table { source: format!("the ESP32 partition table at {start:06X}"), device: String::new(), parts });
        }
    }
    out
}

// ----------------------------------------------------------------- all together

/// Every partition list found in the buffer itself.
pub fn find(d: &[u8]) -> Vec<Table> {
    let place = |at: usize| format!("at {at:06X}");
    let mut out = esp32(d);
    out.extend(mtdparts(d, &place));
    out.extend(device_trees(d, &place));
    out
}

/// Every partition list found in data unpacked from the buffer. `what` names
/// the packed item, as in "the LZMA data at 020200".
pub fn find_in_unpacked(data: &[u8], what: &str) -> Vec<Table> {
    let place = |_: usize| format!("inside {what}, unpacked");
    let mut out = mtdparts(data, &place);
    out.extend(device_trees(data, &place));
    out
}

/// Put the tables in the order to show them, for a buffer of `len` bytes:
/// each list of partitions once, however often it was found, and the one
/// that says most about this buffer first. Tables with no partition inside
/// the buffer describe another chip and are left out.
pub fn arrange(tables: Vec<Table>, len: usize) -> Vec<Table> {
    let mut out: Vec<Table> = Vec::new();
    for table in tables {
        if table.inside(len) > 0 && !out.iter().any(|t| t.same_parts(&table)) {
            out.push(table);
        }
    }
    out.sort_by_key(|t| std::cmp::Reverse(t.inside(len)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(offset: u64, len: Option<u64>, name: &str, read_only: bool) -> Partition {
        Partition { offset, len, name: name.into(), read_only, note: String::new() }
    }

    #[test]
    fn boot_arguments_give_the_partitions() {
        let mut d = vec![0xFFu8; 0x400];
        d.extend(b"bootargs=console=ttyS0,115200 root=/dev/mtdblock2 mtdparts=spi0.0:256k(u-boot)ro,64k(u-boot-env),0x100000@0x60000(kernel),-(rootfs) quiet\0");
        d.extend(b"mtdparts=mtdparts=nor:1m(boot),4M(data)ro;nand0:16m(a),16m(b)\0");
        // a template for the setting and a broken one are not partitions
        d.extend(b"mtdparts=%s\0mtdparts=spi0.0:12q(x),1k(y)\0mtdparts=spi0.0:64k(only)\0");
        let found = find(&d);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!((found[0].device.as_str(), found[0].source.as_str()), ("spi0.0", "the boot arguments at 000432"));
        assert_eq!(
            found[0].parts,
            [part(0, Some(0x40000), "u-boot", true), part(0x40000, Some(0x10000), "u-boot-env", false), part(0x60000, Some(0x100000), "kernel", false), part(0x160000, None, "rootfs", false)]
        );
        assert_eq!((found[1].device.as_str(), &found[1].parts), ("nor", &vec![part(0, Some(1 << 20), "boot", false), part(1 << 20, Some(4 << 20), "data", true)]));
        assert_eq!((found[2].device.as_str(), found[2].parts.len()), ("nand0", 2));
        // a chip's name may itself hold a colon; a partition without a name gets a number
        let (device, parts) = mtd_definition("1f000000.spi:0:64k,128k@1m(cfg)").unwrap();
        assert_eq!((device.as_str(), parts), ("1f000000.spi:0", vec![part(0, Some(0x10000), "Partition_000", false), part(1 << 20, Some(0x20000), "cfg", false)]));
        assert!(mtd_definition("spi:-(all),64k(more)").is_none());
    }

    /// A small device tree: `/flash@0/partitions` with two partitions, and
    /// an old-style chip whose partitions are its direct children.
    fn tree() -> Vec<u8> {
        let mut strings: Vec<u8> = Vec::new();
        let mut body: Vec<u8> = Vec::new();
        fn pad(v: &mut Vec<u8>) {
            while v.len() % 4 != 0 {
                v.push(0);
            }
        }
        let mut prop = |body: &mut Vec<u8>, name: &str, value: &[u8]| {
            let at = strings.len() as u32;
            strings.extend(name.bytes());
            strings.push(0);
            body.extend(3u32.to_be_bytes());
            body.extend((value.len() as u32).to_be_bytes());
            body.extend(at.to_be_bytes());
            body.extend(value);
            pad(body);
        };
        let begin = |body: &mut Vec<u8>, name: &str| {
            body.extend(1u32.to_be_bytes());
            body.extend(name.bytes());
            body.push(0);
            pad(body);
        };
        let end = |body: &mut Vec<u8>| body.extend(2u32.to_be_bytes());
        let reg = |a: u32, b: u32| [a.to_be_bytes(), b.to_be_bytes()].concat();
        begin(&mut body, "");
        begin(&mut body, "flash@0");
        prop(&mut body, "label", b"the chip, not a partition\0");
        begin(&mut body, "partitions");
        prop(&mut body, "compatible", b"fixed-partitions\0");
        prop(&mut body, "#address-cells", &1u32.to_be_bytes());
        prop(&mut body, "#size-cells", &1u32.to_be_bytes());
        begin(&mut body, "partition@20000");
        prop(&mut body, "label", b"firmware\0");
        prop(&mut body, "reg", &reg(0x20000, 0x7D0000));
        end(&mut body);
        begin(&mut body, "partition@0");
        prop(&mut body, "label", b"u-boot\0");
        prop(&mut body, "reg", &reg(0, 0x20000));
        prop(&mut body, "read-only", b"");
        end(&mut body);
        end(&mut body);
        end(&mut body);
        begin(&mut body, "nand@1");
        begin(&mut body, "partition@0");
        prop(&mut body, "label", b"ubi\0");
        prop(&mut body, "reg", &reg(0, 0x800_0000));
        end(&mut body);
        end(&mut body);
        end(&mut body);
        body.extend(9u32.to_be_bytes());
        let mut d = Vec::new();
        let total = 40 + body.len() + strings.len();
        for v in [0xD00D_FEEDu32, total as u32, 40, 40 + body.len() as u32, 40, 17, 16, 0, strings.len() as u32, body.len() as u32] {
            d.extend(v.to_be_bytes());
        }
        d.extend(body);
        d.extend(strings);
        d
    }

    #[test]
    fn a_device_tree_gives_the_partitions() {
        let mut d = vec![0u8; 0x100];
        d.extend(tree());
        d.extend([0xD0, 0x0D, 0xFE, 0xED, 1, 2, 3, 4]); // the magic number alone is not a tree
        let found = find(&d);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!((found[0].source.as_str(), found[0].device.as_str()), ("the device tree at 000100", "flash@0/partitions"));
        assert_eq!(found[0].parts, [part(0, Some(0x20000), "u-boot", true), part(0x20000, Some(0x7D0000), "firmware", false)]);
        assert_eq!((found[1].device.as_str(), &found[1].parts), ("nand@1", &vec![part(0, Some(0x800_0000), "ubi", false)]));
        // found in unpacked data, the source says so
        let inside = find_in_unpacked(&tree(), "the LZMA data at 020200");
        assert_eq!(inside[0].source, "the device tree inside the LZMA data at 020200, unpacked");
        // a tree cut short gives nothing and does not panic
        for cut in [10, 40, 60, 150] {
            assert!(device_tree(&tree()[..cut], "x").is_empty());
        }
    }

    #[test]
    fn an_esp32_table_gives_the_partitions() {
        let mut d = vec![0xFFu8; 0x10000];
        let mut row = |index: usize, kind: u8, subkind: u8, offset: u32, len: u32, label: &str| {
            let at = 0x8000 + index * 32;
            d[at..at + 32].fill(0);
            d[at..at + 4].copy_from_slice(&[0xAA, 0x50, kind, subkind]);
            d[at + 4..at + 8].copy_from_slice(&offset.to_le_bytes());
            d[at + 8..at + 12].copy_from_slice(&len.to_le_bytes());
            d[at + 12..at + 12 + label.len()].copy_from_slice(label.as_bytes());
        };
        row(0, 1, 2, 0x9000, 0x5000, "nvs");
        row(1, 1, 0, 0xE000, 0x2000, "otadata");
        row(2, 0, 0x10, 0x10000, 0x140000, "app0");
        row(3, 1, 0x82, 0x290000, 0x170000, "spiffs");
        d[0x8000 + 4 * 32..0x8000 + 4 * 32 + 2].copy_from_slice(&[0xEB, 0xEB]); // the table's checksum row
        let found = find(&d);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].source, "the ESP32 partition table at 008000");
        let listed: Vec<(u64, &str, &str)> = found[0].parts.iter().map(|p| (p.offset, p.name.as_str(), p.note.as_str())).collect();
        assert_eq!(listed, [(0x9000, "nvs", "data: settings store"), (0xE000, "otadata", "data: which update slot to start"), (0x10000, "app0", "program, update slot 0"), (0x290000, "spiffs", "data: SPIFFS file system")]);
    }

    #[test]
    fn tables_are_shown_once_and_the_most_telling_first() {
        let table = |source: &str, parts: Vec<Partition>| Table { source: source.into(), device: String::new(), parts };
        let small = vec![part(0, Some(0x1000), "a", false), part(0x90_0000, None, "b", false)];
        let full = vec![part(0, Some(0x1000), "a", false), part(0x1000, Some(0x1000), "b", false), part(0x2000, None, "c", false)];
        let elsewhere = vec![part(0x4000_0000, Some(0x1000), "other chip", false)];
        let shown = arrange(vec![table("first", small.clone()), table("second", full.clone()), table("third", small), table("fourth", elsewhere)], 0x80_0000);
        assert_eq!(shown.iter().map(|t| t.source.as_str()).collect::<Vec<_>>(), ["second", "first"]);
    }
}
