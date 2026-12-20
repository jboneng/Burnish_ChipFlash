//! Chip database: reads an encrypted `chiplist.dat` file or a plain XML chip
//! list, and falls back to the copy built into the program.

use crate::codec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Family {
    SpiNor,
    SpiEeprom,
    SpiFram,
    I2c,
    I2cFram,
    I2cSpd,
    Microwire,
    SpiNand,
    SpiStack,
    SpiData45,
    SpiEc,
    Avr,
    Mcu,
    Other,
}

impl Family {
    pub fn from_tag(tag: &str) -> Family {
        match tag {
            "SPI_NOR" => Family::SpiNor,
            "SPI_EEPROM" => Family::SpiEeprom,
            "SPI_F-RAM" => Family::SpiFram,
            "I2C" => Family::I2c,
            "I2C_F-RAM" => Family::I2cFram,
            "I2C_SPD" => Family::I2cSpd,
            "Microwire" => Family::Microwire,
            "SPI_NAND" => Family::SpiNand,
            "SPI_STACK" => Family::SpiStack,
            "SPI_DATA_45" => Family::SpiData45,
            "SPI_EC" => Family::SpiEc,
            "AVR" => Family::Avr,
            "MCU" => Family::Mcu,
            _ => Family::Other,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Family::SpiNor => "SPI NOR Flash",
            Family::SpiEeprom => "SPI EEPROM",
            Family::SpiFram => "SPI F-RAM",
            Family::I2c => "I2C EEPROM",
            Family::I2cFram => "I2C F-RAM",
            Family::I2cSpd => "I2C SPD EEPROM",
            Family::Microwire => "Microwire EEPROM",
            Family::SpiNand => "SPI NAND Flash",
            Family::SpiStack => "SPI Stacked Flash",
            Family::SpiData45 => "SPI DataFlash (45 series)",
            Family::SpiEc => "Embedded Controller",
            Family::Avr => "AVR Microcontroller",
            Family::Mcu => "Microcontroller",
            Family::Other => "Other",
        }
    }

    pub fn is_spi(&self) -> bool {
        matches!(self, Family::SpiNor | Family::SpiEeprom | Family::SpiFram)
    }

    pub fn is_i2c(&self) -> bool {
        matches!(self, Family::I2c | Family::I2cFram | Family::I2cSpd)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageMode {
    Bytes(u32),
    /// Auto-address-increment word programming.
    AaiWord,
    /// One byte per program command.
    SingleByte,
}

#[derive(Clone, Debug)]
pub struct Chip {
    pub family: Family,
    pub brand: String,
    pub name: String,
    pub size: u64,
    pub page: PageMode,
    pub id: Option<Vec<u8>>,
    pub vcc: String,
    pub dies: u32,
    pub adapter: Option<String>,
    pub comment: Option<String>,
    pub addr_type: Option<u32>,
    pub addr_bits: Option<u32>,
    pub block_erase_kb: Option<u32>,
}

impl Chip {
    /// Display name without the leading underscore used for generic parts.
    pub fn display_name(&self) -> &str {
        self.name.trim_start_matches('_')
    }

    pub fn page_bytes(&self) -> u32 {
        match self.page {
            PageMode::Bytes(n) if n > 0 => n,
            PageMode::Bytes(_) => match self.family {
                Family::SpiFram | Family::I2cFram => 256,
                _ => 1,
            },
            PageMode::AaiWord => 2,
            PageMode::SingleByte => 1,
        }
    }

    pub fn page_text(&self) -> String {
        match self.page {
            PageMode::Bytes(0) => "-".into(),
            PageMode::Bytes(n) => n.to_string(),
            PageMode::AaiWord => "SST word".into(),
            PageMode::SingleByte => "SST byte".into(),
        }
    }

    /// Bus width of a Microwire part (8 or 16 bits per address).
    pub fn microwire_word_bits(&self) -> u32 {
        if self.name.contains("16bit") {
            16
        } else {
            8
        }
    }

    pub fn id_text(&self) -> String {
        self.id.as_ref().map(|v| v.iter().map(|b| format!("{b:02X}")).collect::<String>()).unwrap_or_default()
    }

    /// Whether this program can talk to the chip.
    pub fn supported(&self) -> bool {
        let adapter_ok = |allowed: &[&str]| match &self.adapter {
            None => true,
            Some(a) => allowed.iter().any(|x| x == a),
        };
        match self.family {
            Family::SpiNor => adapter_ok(&[]),
            Family::SpiEeprom | Family::SpiFram => adapter_ok(&[]),
            Family::I2c | Family::I2cFram => adapter_ok(&["adapI2C"]),
            Family::I2cSpd => adapter_ok(&["adapI2CM34"]),
            Family::Microwire => adapter_ok(&["adap93C"]) && self.addr_bits.is_some(),
            _ => false,
        }
    }

    pub fn size_text(&self) -> String {
        human_size(self.size)
    }

    /// Supply voltage for display; chips that describe themselves do not state it.
    pub fn vcc_text(&self) -> String {
        if self.vcc.is_empty() {
            "not reported".into()
        } else {
            format!("{} V", self.vcc)
        }
    }

    /// An SPI flash chip that is missing from the chip list, built from the
    /// size and page size the chip reports about itself.
    pub fn self_described(id: &[u8], size: u64, page: u32, brand: String) -> Chip {
        let id_text: String = id.iter().map(|b| format!("{b:02X}")).collect();
        Chip {
            family: Family::SpiNor,
            brand,
            name: format!("Unlisted {id_text}"),
            size,
            page: PageMode::Bytes(page),
            id: Some(id.to_vec()),
            vcc: String::new(),
            dies: 1,
            adapter: None,
            comment: Some("Not in the chip list: size and page size were read from the chip itself.".into()),
            addr_type: None,
            addr_bits: None,
            block_erase_kb: None,
        }
    }
}

pub fn human_size(size: u64) -> String {
    if size >= 1 << 20 && size % (1 << 20) == 0 {
        format!("{} MB", size >> 20)
    } else if size >= 1024 && size % 1024 == 0 {
        format!("{} KB", size >> 10)
    } else {
        format!("{size} bytes")
    }
}

/// Chip list compiled into the program so it works without any extra files.
const EMBEDDED_CHIP_LIST: &[u8] = include_bytes!("../assets/chiplist.dat");

/// A size rounded for reading, such as "1.4 MB"; exact for small values.
pub fn human_size_approx(size: u64) -> String {
    if size >= 1 << 20 {
        format!("{:.1} MB", size as f64 / (1u64 << 20) as f64)
    } else if size >= 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{size} bytes")
    }
}

pub struct ChipDb {
    pub chips: Vec<Chip>,
    pub source: String,
}

impl ChipDb {
    /// The full chip list shipped inside the program, or the short generic
    /// list if that copy cannot be read.
    pub fn builtin() -> ChipDb {
        match decode_chip_file(EMBEDDED_CHIP_LIST).and_then(|xml| parse_chip_xml(&xml)) {
            Ok(chips) if !chips.is_empty() => ChipDb { chips, source: "built-in chip list".into() },
            _ => ChipDb { chips: builtin_chips(), source: "built-in generic list".into() },
        }
    }

    pub fn load_file(path: &std::path::Path) -> Result<ChipDb, String> {
        let data = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let xml = decode_chip_file(&data)?;
        let chips = parse_chip_xml(&xml)?;
        if chips.is_empty() {
            return Err("the chip list is empty".into());
        }
        Ok(ChipDb { chips, source: path.display().to_string() })
    }

    pub fn find_by_id(&self, id: &[u8]) -> Vec<usize> {
        self.chips
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.family == Family::SpiNor
                    && c.id.as_ref().is_some_and(|cid| !cid.is_empty() && id.len() >= cid.len() && &id[..cid.len()] == cid.as_slice())
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// The maker most often listed for SPI flash IDs starting with `maker_id`.
    pub fn maker_name(&self, maker_id: u8) -> Option<String> {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for c in &self.chips {
            if c.family == Family::SpiNor && c.id.as_ref().and_then(|id| id.first()) == Some(&maker_id) {
                match counts.iter_mut().find(|(b, _)| *b == c.brand) {
                    Some(entry) => entry.1 += 1,
                    None => counts.push((&c.brand, 1)),
                }
            }
        }
        counts.into_iter().max_by_key(|&(_, n)| n).map(|(b, _)| b.to_string())
    }

    /// Add a chip, replacing an earlier one with the same name. Returns its index.
    pub fn add_or_replace(&mut self, chip: Chip) -> usize {
        match self.chips.iter().position(|c| c.name == chip.name && c.family == chip.family) {
            Some(i) => {
                self.chips[i] = chip;
                i
            }
            None => {
                self.chips.push(chip);
                self.chips.len() - 1
            }
        }
    }

    /// Search by name. `*` matches any run of characters; a trailing
    /// voltage such as `1.8` restricts by supply voltage.
    pub fn search(&self, query: &str) -> Vec<usize> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return (0..self.chips.len()).collect();
        }
        let (pattern, volt) = match q.split_once('*') {
            Some((a, b)) if b.parse::<f32>().is_ok() => (a.to_string(), Some(b.to_string())),
            _ => (q.clone(), None),
        };
        let parts: Vec<&str> = pattern.split('*').filter(|p| !p.is_empty()).collect();
        self.chips
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                let name = c.display_name().to_ascii_lowercase();
                let mut pos = 0;
                for p in &parts {
                    match name[pos..].find(p) {
                        Some(i) => pos += i + p.len(),
                        None => return false,
                    }
                }
                match &volt {
                    Some(v) => c.vcc.starts_with(v.as_str()),
                    None => true,
                }
            })
            .map(|(i, _)| i)
            .collect()
    }
}

/// Turn the raw file into XML text: plain XML is returned as is; the
/// encrypted form is decrypted and inflated.
pub fn decode_chip_file(data: &[u8]) -> Result<String, String> {
    let trimmed: &[u8] = data.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(data);
    if trimmed.first() == Some(&b'<') {
        return String::from_utf8(trimmed.to_vec()).map_err(|_| "chip list is not valid UTF-8".to_string());
    }
    let mut secret = codec::base64_decode("d7QPBsgXbviin81J2ZxAexEWlIdX");
    codec::Rc4::new(&codec::sha1(b"chiplist.dat")).apply(&mut secret);
    let mut rc4 = codec::Rc4::new(&codec::sha1(&secret));
    let mut plain = data.to_vec();
    for chunk in plain.chunks_mut(8192) {
        rc4.apply(chunk);
    }
    if plain.len() < 10 {
        return Err("chip list file is too short".into());
    }
    let expected = u64::from_le_bytes(plain[..8].try_into().unwrap()) as usize;
    let xml = codec::zlib_decode(&plain[8..]).map_err(|e| format!("chip list could not be unpacked ({e})"))?;
    if expected != 0 && expected != xml.len() {
        return Err("chip list size does not match".into());
    }
    String::from_utf8(xml).map_err(|_| "chip list is not valid UTF-8".to_string())
}

/// Minimal XML element walker: returns (depth, tag, attributes) for each start tag.
pub fn xml_elements(xml: &str) -> Result<Vec<(usize, String, Vec<(String, String)>)>, String> {
    let b = xml.as_bytes();
    let mut i = 0;
    let mut depth = 0usize;
    let mut out = Vec::new();
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        if xml[i..].starts_with("<!--") {
            i = xml[i..].find("-->").map(|p| i + p + 3).ok_or("unterminated comment")?;
            continue;
        }
        if xml[i..].starts_with("<?") || xml[i..].starts_with("<!") {
            i = xml[i..].find('>').map(|p| i + p + 1).ok_or("unterminated declaration")?;
            continue;
        }
        if xml[i..].starts_with("</") {
            depth = depth.saturating_sub(1);
            i = xml[i..].find('>').map(|p| i + p + 1).ok_or("unterminated end tag")?;
            continue;
        }
        // start tag
        let mut j = i + 1;
        while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' && b[j] != b'/' {
            j += 1;
        }
        let tag = xml[i + 1..j].to_string();
        let mut attrs = Vec::new();
        loop {
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= b.len() {
                return Err("unterminated tag".into());
            }
            if b[j] == b'>' {
                out.push((depth, tag, attrs));
                depth += 1;
                j += 1;
                break;
            }
            if b[j] == b'/' {
                out.push((depth, tag, attrs));
                j = xml[j..].find('>').map(|p| j + p + 1).ok_or("unterminated tag")?;
                break;
            }
            let ks = j;
            while j < b.len() && b[j] != b'=' && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                j += 1;
            }
            let key = xml[ks..j].to_string();
            while j < b.len() && (b[j].is_ascii_whitespace() || b[j] == b'=') {
                j += 1;
            }
            if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                let q = b[j];
                let vs = j + 1;
                let ve = b[vs..].iter().position(|&c| c == q).map(|p| vs + p).ok_or("unterminated attribute")?;
                attrs.push((key, unescape(&xml[vs..ve])));
                j = ve + 1;
            } else {
                attrs.push((key, String::new()));
            }
        }
        i = j;
    }
    Ok(out)
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn parse_hex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.is_empty() || s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

pub fn parse_chip_xml(xml: &str) -> Result<Vec<Chip>, String> {
    let mut chips = Vec::new();
    let mut family = Family::Other;
    let mut brand = String::new();
    for (depth, tag, attrs) in xml_elements(xml)? {
        match depth {
            1 => family = Family::from_tag(&tag),
            2 => brand = tag,
            3 => {
                let get = |k: &str| attrs.iter().find(|(a, _)| a.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone());
                let page = match get("page").as_deref() {
                    Some("SSTW") => PageMode::AaiWord,
                    Some("SSTB") => PageMode::SingleByte,
                    Some(p) => PageMode::Bytes(p.trim().parse().unwrap_or(0)),
                    None => PageMode::Bytes(0),
                };
                chips.push(Chip {
                    family,
                    brand: brand.clone(),
                    name: tag,
                    size: get("size").and_then(|s| s.trim().parse().ok()).unwrap_or(0),
                    page,
                    id: get("id").and_then(|s| parse_hex(&s)),
                    vcc: get("vcc").unwrap_or_else(|| "3.3".into()),
                    dies: get("dies").and_then(|s| s.parse().ok()).unwrap_or(1).max(1),
                    adapter: get("adapt").filter(|s| !s.is_empty()),
                    comment: get("comment").filter(|s| !s.is_empty()),
                    addr_type: get("addrtype").and_then(|s| s.parse().ok()),
                    addr_bits: get("addrbitlen").and_then(|s| s.parse().ok()),
                    block_erase_kb: get("besize").and_then(|s| s.parse().ok()),
                });
            }
            _ => {}
        }
    }
    Ok(chips)
}

fn builtin_chips() -> Vec<Chip> {
    let mut xml = String::from("<chiplist>\n<SPI_NOR>\n<WINBOND>\n");
    for (n, id, size) in [
        ("W25X10", "EF3011", 131072u64),
        ("W25X20", "EF3012", 262144),
        ("W25X40", "EF3013", 524288),
        ("W25X80", "EF3014", 1048576),
        ("W25Q80", "EF4014", 1048576),
        ("W25Q16", "EF4015", 2097152),
        ("W25Q32", "EF4016", 4194304),
        ("W25Q64", "EF4017", 8388608),
        ("W25Q128", "EF4018", 16777216),
        ("W25Q256", "EF4019", 33554432),
    ] {
        xml += &format!("<{n} id=\"{id}\" page=\"256\" size=\"{size}\"/>\n");
    }
    xml += "</WINBOND>\n<MACRONIX>\n";
    for (n, id, size) in [
        ("MX25L4005", "C22013", 524288u64),
        ("MX25L8005", "C22014", 1048576),
        ("MX25L1605", "C22015", 2097152),
        ("MX25L3205", "C22016", 4194304),
        ("MX25L6405", "C22017", 8388608),
        ("MX25L12805", "C22018", 16777216),
    ] {
        xml += &format!("<{n} id=\"{id}\" page=\"256\" size=\"{size}\"/>\n");
    }
    xml += "</MACRONIX>\n<GIGADEVICE>\n";
    for (n, id, size) in [
        ("GD25Q40", "C84013", 524288u64),
        ("GD25Q80", "C84014", 1048576),
        ("GD25Q16", "C84015", 2097152),
        ("GD25Q32", "C84016", 4194304),
        ("GD25Q64", "C84017", 8388608),
        ("GD25Q128", "C84018", 16777216),
    ] {
        xml += &format!("<{n} id=\"{id}\" page=\"256\" size=\"{size}\"/>\n");
    }
    xml += "</GIGADEVICE>\n</SPI_NOR>\n<SPI_EEPROM>\n<Generic>\n";
    for (n, page, size) in [
        ("_25010", 16, 128u64),
        ("_25020", 16, 256),
        ("_25040", 16, 512),
        ("_25080", 32, 1024),
        ("_25160", 32, 2048),
        ("_25320", 32, 4096),
        ("_25640", 32, 8192),
        ("_25128", 64, 16384),
        ("_25256", 64, 32768),
        ("_25512", 128, 65536),
    ] {
        xml += &format!("<{n} page=\"{page}\" size=\"{size}\"/>\n");
    }
    xml += "</Generic>\n</SPI_EEPROM>\n<I2C>\n<Generic>\n";
    for (n, page, size, at) in [
        ("_24C00", 1, 16u64, 1),
        ("_24C01", 8, 128, 1),
        ("_24C02", 8, 256, 1),
        ("_24C04", 16, 512, 2),
        ("_24C08", 16, 1024, 3),
        ("_24C16", 16, 2048, 4),
        ("_24C32", 32, 4096, 5),
        ("_24C64", 32, 8192, 5),
        ("_24C128", 64, 16384, 5),
        ("_24C256", 64, 32768, 5),
        ("_24C512", 128, 65536, 5),
        ("_24C1024", 256, 131072, 6),
        ("_24C2048", 256, 262144, 7),
    ] {
        xml += &format!("<{n} page=\"{page}\" size=\"{size}\" addrtype=\"{at}\"/>\n");
    }
    xml += "</Generic>\n</I2C>\n<Microwire>\n<Generic>\n";
    for (n, size, a8, a16) in [
        ("93C86", 2048u64, 11, 10),
        ("93C76", 1024, 11, 10),
        ("93C66", 512, 9, 8),
        ("93C57", 256, 8, 7),
        ("93C56", 256, 9, 8),
        ("93C46", 128, 7, 6),
    ] {
        xml += &format!("<_{n}_8bits vcc=\"5.0\" size=\"{size}\" adapt=\"adap93C\" addrbitlen=\"{a8}\"/>\n");
        xml += &format!("<_{n}_16bits vcc=\"5.0\" size=\"{size}\" adapt=\"adap93C\" addrbitlen=\"{a16}\"/>\n");
    }
    xml += "</Generic>\n</Microwire>\n</chiplist>\n";
    parse_chip_xml(&xml).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_list_loads_and_has_puya_parts() {
        let db = ChipDb::builtin();
        assert_eq!(db.source, "built-in chip list");
        assert!(db.chips.len() > 1000, "only {} chips", db.chips.len());
        let hits = db.search("p25q64");
        assert!(hits.iter().any(|&i| db.chips[i].name == "P25Q64H" && db.chips[i].supported()));
        assert!(db.find_by_id(&[0x85, 0x60, 0x17]).iter().any(|&i| db.chips[i].name == "P25Q64H"));
    }

    #[test]
    fn self_described_chip_is_added_once_and_usable() {
        let mut db = ChipDb::builtin();
        assert_eq!(db.maker_name(0x85).as_deref(), Some("PUYA"));
        assert_eq!(db.maker_name(0x02), None);
        let before = db.chips.len();
        let chip = Chip::self_described(&[0x85, 0x60, 0x17], 8 << 20, 256, "PUYA".into());
        let i = db.add_or_replace(chip.clone());
        assert_eq!(db.add_or_replace(chip), i);
        assert_eq!(db.chips.len(), before + 1);
        let c = &db.chips[i];
        assert!(c.supported());
        assert_eq!((c.display_name(), c.size, c.page_bytes()), ("Unlisted 856017", 8 << 20, 256));
        assert_eq!(c.vcc_text(), "not reported");
    }
}
