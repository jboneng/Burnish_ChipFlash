//! Bus console: a small command language for talking to SPI and I2C devices
//! directly, plus helpers for showing the replies.
//!
//! ```text
//! spi 9F read 3                 one chip-select frame: send 9F, read 3 bytes
//! i2c 50 write 00 10 read 16    write two bytes to device 0x50, then read 16
//! scan                          look for I2C devices at every address
//! regs 68                       read all registers of the I2C device at 0x68
//! size 50                       work out the size of an unmarked I2C memory
//! hidden                        read an SPI flash chip's IDs and hidden areas
//! delay 20                      wait 20 ms
//! # text after a hash is ignored
//! ```

/// Most bytes one SPI frame may send or read.
pub const SPI_MAX_SEND: usize = 4096;
pub const SPI_MAX_READ: usize = 65536;
/// Most bytes one I2C command may write or read.
pub const I2C_MAX_WRITE: usize = 256;
pub const I2C_MAX_READ: usize = 4096;
/// Most bytes that can be written before a read within one I2C transaction.
pub const I2C_MAX_WRITE_BEFORE_READ: usize = 16;
pub const DELAY_MAX_MS: u64 = 10_000;
/// First and last address an I2C scan tries; the rest are reserved.
pub const SCAN_FIRST: u8 = 0x08;
pub const SCAN_LAST: u8 = 0x77;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// One chip-select frame: send `tx`, then clock in `read` bytes.
    Spi { tx: Vec<u8>, read: usize },
    /// Address a device, write `write`, then read `read` bytes.
    I2c { addr: u8, write: Vec<u8>, read: usize },
    Scan,
    /// Read `count` registers of an I2C device, starting at register 0.
    Regs { addr: u8, count: usize },
    /// Work out the size of the I2C memory at `addr` by reading it.
    Size { addr: u8 },
    /// Read the IDs, parameter table and security registers of an SPI flash chip.
    Hidden,
    Delay(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// The command as typed, for the transcript.
    pub text: String,
    pub op: Op,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Command,
    Reply,
    Note,
    Error,
}

/// One line of the console transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    pub text: String,
}

impl Line {
    pub fn new(kind: LineKind, text: impl Into<String>) -> Line {
        Line { kind, text: text.into() }
    }
}

pub const HELP: &[&str] = &[
    "spi <bytes> [read N]                 one chip-select frame: send the bytes, then read N more",
    "i2c <addr> [write <bytes>] [read N]  address a device (7-bit address in hex), write, then read",
    "scan                                 look for I2C devices at every address",
    "regs <addr> [N]                      read the first N registers of an I2C device (256 unless given)",
    "                                     and list what changed since they were last read",
    "size [addr]                          work out the size of an unmarked I2C memory by reading it (50 unless given)",
    "hidden                               read an SPI flash chip's IDs, parameter table and security registers",
    "delay <ms>                           wait before the next command",
    "Bytes are hex: 9F, 0x9F or run together as 9F0000. N is decimal, or hex with 0x.",
    "Text after # is ignored. The up and down arrows recall earlier commands.",
];

fn parse_count(token: &str, what: &str, max: usize) -> Result<usize, String> {
    let value = match token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")) {
        Some(hex) => usize::from_str_radix(hex, 16).ok(),
        None => token.parse().ok(),
    };
    match value {
        Some(n) if n <= max => Ok(n),
        Some(_) => Err(format!("{what} can be at most {max}.")),
        None => Err(format!("\"{token}\" is not a number.")),
    }
}

/// Hex bytes from one token: `9F`, `0x9F`, `f`, or several run together (`9F0000`).
fn parse_bytes(token: &str) -> Result<Vec<u8>, String> {
    let digits = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")).unwrap_or(token);
    let bad = || format!("\"{token}\" is not a hex byte.");
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    if digits.len() <= 2 {
        return Ok(vec![u8::from_str_radix(digits, 16).map_err(|_| bad())?]);
    }
    if digits.len() % 2 != 0 {
        return Err(format!("\"{token}\" has an odd number of hex digits."));
    }
    (0..digits.len()).step_by(2).map(|i| u8::from_str_radix(&digits[i..i + 2], 16).map_err(|_| bad())).collect()
}

/// Bytes up to the `read` keyword, and the read count after it.
fn bytes_then_read(tokens: &[&str], max_read: usize) -> Result<(Vec<u8>, usize), String> {
    let mut bytes = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i].to_ascii_lowercase();
        match t.as_str() {
            "write" | "w" if bytes.is_empty() => {}
            "read" | "r" => {
                let count = tokens.get(i + 1).ok_or("\"read\" needs a number of bytes after it.")?;
                if i + 2 < tokens.len() {
                    return Err(format!("Nothing can follow the read count, but \"{}\" does.", tokens[i + 2]));
                }
                return Ok((bytes, parse_count(count, "The number of bytes to read", max_read)?));
            }
            _ => bytes.extend(parse_bytes(tokens[i])?),
        }
        i += 1;
    }
    Ok((bytes, 0))
}

fn i2c_address(token: &str) -> Result<u8, String> {
    match parse_bytes(token)?.as_slice() {
        [a] if *a <= 0x7F => Ok(*a),
        _ => Err(format!("\"{token}\" is not a 7-bit I2C address (00 to 7F).")),
    }
}

/// Parse one line. `Ok(None)` is a blank line or a comment.
pub fn parse_line(line: &str) -> Result<Option<Command>, String> {
    let text = line.split('#').next().unwrap_or("").trim();
    let tokens: Vec<&str> = text.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).collect();
    let Some(first) = tokens.first() else { return Ok(None) };
    let op = match first.to_ascii_lowercase().as_str() {
        "spi" => {
            let (tx, read) = bytes_then_read(&tokens[1..], SPI_MAX_READ)?;
            if tx.is_empty() {
                return Err("spi needs at least one byte to send, for example: spi 9F read 3".into());
            }
            if tx.len() > SPI_MAX_SEND {
                return Err(format!("At most {SPI_MAX_SEND} bytes can be sent in one spi command."));
            }
            Op::Spi { tx, read }
        }
        "i2c" => {
            let addr = tokens.get(1).ok_or("i2c needs a device address, for example: i2c 50 read 8")?;
            let addr = i2c_address(addr)?;
            let (write, read) = bytes_then_read(&tokens[2..], I2C_MAX_READ)?;
            if write.len() > I2C_MAX_WRITE {
                return Err(format!("At most {I2C_MAX_WRITE} bytes can be written in one i2c command."));
            }
            if read > 0 && write.len() > I2C_MAX_WRITE_BEFORE_READ {
                return Err(format!("At most {I2C_MAX_WRITE_BEFORE_READ} bytes can be written before a read. Use a separate i2c command for the write."));
            }
            Op::I2c { addr, write, read }
        }
        "regs" => {
            let addr = tokens.get(1).ok_or("regs needs a device address, for example: regs 68")?;
            let addr = i2c_address(addr)?;
            let count = match tokens.as_slice() {
                [_, _] => 256,
                [_, _, n] => match parse_count(n, "The number of registers", 256)? {
                    0 => return Err("regs needs at least one register to read.".into()),
                    n => n,
                },
                _ => return Err("regs takes an address and a number of registers, for example: regs 68 32".into()),
            };
            Op::Regs { addr, count }
        }
        "size" => match tokens.as_slice() {
            [_] => Op::Size { addr: 0x50 },
            [_, addr] => Op::Size { addr: i2c_address(addr)? },
            _ => return Err("size takes only a device address, for example: size 50".into()),
        },
        "hidden" if tokens.len() == 1 => Op::Hidden,
        "hidden" => return Err("hidden takes nothing after it.".into()),
        "scan" if tokens.len() == 1 => Op::Scan,
        "scan" => return Err("scan takes nothing after it.".into()),
        "delay" => match tokens.as_slice() {
            [_, ms] => Op::Delay(parse_count(ms, "A delay", DELAY_MAX_MS as usize)? as u64),
            _ => return Err("delay needs a time in milliseconds, for example: delay 20".into()),
        },
        other => return Err(format!("\"{other}\" is not a command. Commands are spi, i2c, scan, regs, size, hidden and delay; type help for details.")),
    };
    Ok(Some(Command { text: text.to_string(), op }))
}

/// Parse a whole script. An error names the line it is on.
pub fn parse_script(script: &str) -> Result<Vec<Command>, String> {
    let mut out = Vec::new();
    for (n, line) in script.lines().enumerate() {
        match parse_line(line) {
            Ok(Some(c)) => out.push(c),
            Ok(None) => {}
            Err(e) => return Err(format!("Line {}: {e}", n + 1)),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- showing replies

fn ascii(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }).collect()
}

/// Reply bytes as transcript lines: one line when short, an offset column when long.
pub fn hex_lines(bytes: &[u8]) -> Vec<String> {
    let row = |chunk: &[u8]| format!("{:<47}  |{}|", chunk.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "), ascii(chunk));
    if bytes.len() <= 16 {
        return vec![row(bytes)];
    }
    bytes.chunks(16).enumerate().map(|(i, chunk)| format!("{:04X}  {}", i * 16, row(chunk))).collect()
}

/// What changed between two readings of a device's registers.
pub fn register_changes(before: &[u8], now: &[u8]) -> Vec<Line> {
    let changed: Vec<usize> = (0..before.len().min(now.len())).filter(|&i| before[i] != now[i]).collect();
    if changed.is_empty() {
        return vec![Line::new(LineKind::Note, "  Nothing changed since these registers were last read.")];
    }
    let mut lines = vec![Line::new(LineKind::Note, format!("  {} changed since the last reading (register: before -> now):", if changed.len() == 1 { "1 register".to_string() } else { format!("{} registers", changed.len()) }))];
    for row in changed.chunks(6).take(24) {
        lines.push(Line::new(LineKind::Reply, format!("  {}", row.iter().map(|&i| format!("{i:02X}: {:02X} -> {:02X}", before[i], now[i])).collect::<Vec<_>>().join("    "))));
    }
    if changed.len() > 6 * 24 {
        lines.push(Line::new(LineKind::Note, "  ...and more."));
    }
    lines
}

/// The result of an I2C scan as an address grid, sixteen addresses per row.
pub fn scan_grid(found: &[u8]) -> Vec<String> {
    let mut lines = vec![format!("    {}", (0..16).map(|c| format!(" {c:X} ")).collect::<String>())];
    for row in 0..8u8 {
        let cells: String = (0..16u8)
            .map(|col| {
                let addr = row * 16 + col;
                if !(SCAN_FIRST..=SCAN_LAST).contains(&addr) {
                    "   ".to_string()
                } else if found.contains(&addr) {
                    format!(" {addr:02X}")
                } else {
                    " --".to_string()
                }
            })
            .collect();
        lines.push(format!("{:02X}: {}", row * 16, cells.trim_end()));
    }
    lines
}

/// What is commonly found at an I2C address. A guess: many parts share addresses.
pub fn address_hint(addr: u8) -> &'static str {
    match addr {
        0x18 | 0x19 => "temperature sensor (MCP9808) or accelerometer (LIS3DH)",
        0x1D => "accelerometer (ADXL345, MMA8452) or temperature sensor (MCP9808)",
        0x1E => "compass (HMC5883L) or temperature sensor (MCP9808)",
        0x1A..=0x1F => "temperature sensor (MCP9808)",
        0x23 => "I/O expander (PCF8574, MCP23017) or light sensor (BH1750)",
        0x20..=0x27 => "I/O expander (PCF8574, MCP23017)",
        0x29 => "distance or light sensor (VL53L0X, TSL2591)",
        0x36 => "fuel gauge (MAX17048), angle sensor (AS5600), or SPD write-protect control on a memory module",
        0x30..=0x37 => "SPD write-protect control on a memory module",
        0x38 => "I/O expander (PCF8574A), humidity sensor (AHT20) or touch controller (FT6236)",
        0x3C | 0x3D => "OLED display (SSD1306) or I/O expander (PCF8574A)",
        0x38..=0x3F => "I/O expander (PCF8574A)",
        0x40 => "power monitor (INA219), humidity sensor (HTU21D, Si7021) or PWM driver (PCA9685)",
        0x41..=0x47 => "power monitor (INA219) or PWM driver (PCA9685)",
        0x48..=0x4F => "temperature sensor (LM75, TMP102) or converter (ADS1115, PCF8591)",
        0x51 => "EEPROM (24xx series), memory module SPD, or clock (PCF8563)",
        0x50..=0x57 => "EEPROM (24xx series), or the SPD EEPROM of a memory module",
        0x5A => "infrared thermometer (MLX90614), touch sensor (MPR121) or air sensor (CCS811)",
        0x5C => "light sensor (BH1750) or humidity sensor (AM2320)",
        0x60 => "converter (MCP4725), clock generator (Si5351) or secure element (ATECC608)",
        0x61 | 0x62 => "CO2 sensor (SCD30, SCD40) or converter (MCP4725)",
        0x68 => "clock (DS1307, DS3231, PCF8523) or motion sensor (MPU-6050)",
        0x69 => "motion sensor (MPU-6050)",
        0x6A | 0x6B => "motion sensor (LSM6DS series)",
        0x76 | 0x77 => "pressure sensor (BMP280, BME280, MS5611) or bus multiplexer (TCA9548A)",
        0x70..=0x75 => "bus multiplexer (TCA9548A) or LED driver (HT16K33)",
        _ => "",
    }
}

/// Transcript lines for a finished scan.
pub fn scan_report(found: &[u8]) -> Vec<Line> {
    let mut lines: Vec<Line> = scan_grid(found).into_iter().map(|t| Line::new(LineKind::Reply, t)).collect();
    if found.is_empty() {
        lines.push(Line::new(LineKind::Note, "No I2C device answered. Check the wiring, power and pull-up resistors."));
        return lines;
    }
    lines.push(Line::new(LineKind::Note, if found.len() == 1 { "1 device answered:".to_string() } else { format!("{} devices answered:", found.len()) }));
    for &a in found {
        let hint = address_hint(a);
        lines.push(Line::new(LineKind::Note, if hint.is_empty() { format!("  0x{a:02X}") } else { format!("  0x{a:02X}  often: {hint}") }));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(line: &str) -> Op {
        parse_line(line).unwrap().unwrap().op
    }

    #[test]
    fn spi_commands() {
        assert_eq!(op("spi 9F read 3"), Op::Spi { tx: vec![0x9F], read: 3 });
        assert_eq!(op("SPI 0x5a 00,00 0 00 R 0x10"), Op::Spi { tx: vec![0x5A, 0, 0, 0, 0], read: 16 });
        assert_eq!(op("spi 06"), Op::Spi { tx: vec![0x06], read: 0 });
        assert_eq!(op("spi write 0300 0000 read 256  # first page"), Op::Spi { tx: vec![3, 0, 0, 0], read: 256 });
        assert!(parse_line("spi").is_err());
        assert!(parse_line("spi read 3").is_err());
        assert!(parse_line("spi 9F read").is_err());
        assert!(parse_line("spi 9F read 3 4").is_err());
        assert!(parse_line("spi 9F read 65537").is_err());
        assert!(parse_line("spi 9G").is_err());
        assert!(parse_line("spi 9F0").is_err());
    }

    #[test]
    fn i2c_commands() {
        assert_eq!(op("i2c 50 write 00 10 read 16"), Op::I2c { addr: 0x50, write: vec![0, 0x10], read: 16 });
        assert_eq!(op("i2c 0x68 r 7"), Op::I2c { addr: 0x68, write: vec![], read: 7 });
        assert_eq!(op("i2c 3c 00 AE"), Op::I2c { addr: 0x3C, write: vec![0, 0xAE], read: 0 });
        assert_eq!(op("i2c 50"), Op::I2c { addr: 0x50, write: vec![], read: 0 });
        assert!(parse_line("i2c").is_err());
        assert!(parse_line("i2c 80 read 1").is_err());
        assert!(parse_line("i2c 5000 read 1").is_err());
        assert!(parse_line("i2c 50 read 4097").is_err());
        let long = format!("i2c 50 write {} read 1", "00 ".repeat(17));
        assert!(parse_line(&long).unwrap_err().contains("before a read"));
    }

    #[test]
    fn other_commands_comments_and_errors() {
        assert_eq!(op("scan"), Op::Scan);
        assert_eq!(op("  delay 20 "), Op::Delay(20));
        assert_eq!(parse_line("").unwrap(), None);
        assert_eq!(parse_line("   # just a note").unwrap(), None);
        assert!(parse_line("scan 50").is_err());
        assert!(parse_line("delay").is_err());
        assert!(parse_line("delay 10001").is_err());
        assert!(parse_line("uart 55").unwrap_err().contains("not a command"));
        assert_eq!(op("regs 68"), Op::Regs { addr: 0x68, count: 256 });
        assert_eq!(op("regs 0x1D 0x20"), Op::Regs { addr: 0x1D, count: 32 });
        assert!(parse_line("regs").is_err());
        assert!(parse_line("regs 68 0").is_err());
        assert!(parse_line("regs 68 257").is_err());
        assert_eq!(op("size"), Op::Size { addr: 0x50 });
        assert_eq!(op("size 57"), Op::Size { addr: 0x57 });
        assert!(parse_line("size 80").is_err());
        assert_eq!(op("hidden"), Op::Hidden);
        assert!(parse_line("hidden 1").is_err());
        let changes = register_changes(&[1, 2, 3, 4], &[1, 9, 3, 5]);
        assert!(changes[0].text.contains("2 registers"));
        assert_eq!(changes[1].text, "  01: 02 -> 09    03: 04 -> 05");
        assert!(register_changes(&[1, 2], &[1, 2])[0].text.contains("Nothing changed"));
        assert_eq!(parse_line("spi 9F read 3 # id").unwrap().unwrap().text, "spi 9F read 3");
    }

    #[test]
    fn scripts_report_the_failing_line() {
        let cmds = parse_script("# wake up\nspi AB\n\ndelay 1\nspi 9F read 3\n").unwrap();
        assert_eq!(cmds.len(), 3);
        assert_eq!(parse_script("spi 9F read 3\nspi zz\n").unwrap_err(), "Line 2: \"zz\" is not a hex byte.");
    }

    #[test]
    fn replies_are_formatted_as_hex_and_text() {
        assert_eq!(hex_lines(&[0x85, 0x60, 0x17]), ["85 60 17                                         |.`.|"]);
        let long = hex_lines(&(0u8..20).collect::<Vec<_>>());
        assert_eq!(long.len(), 2);
        assert!(long[0].starts_with("0000  00 01 02"));
        assert!(long[1].starts_with("0010  10 11 12 13 "));
    }

    #[test]
    fn scan_grid_marks_found_addresses_and_skips_reserved_ones() {
        let grid = scan_grid(&[0x50, 0x68]);
        assert_eq!(grid.len(), 9);
        assert_eq!(grid[1], "00:                          -- -- -- -- -- -- -- --");
        assert_eq!(grid[6], "50:  50 -- -- -- -- -- -- -- -- -- -- -- -- -- -- --");
        assert_eq!(grid[7], "60:  -- -- -- -- -- -- -- -- 68 -- -- -- -- -- -- --");
        assert_eq!(grid[8], "70:  -- -- -- -- -- -- -- --");
        let report = scan_report(&[0x50, 0x68]);
        assert!(report.iter().any(|l| l.text.starts_with("  0x68  often: clock")));
        assert!(scan_report(&[]).last().unwrap().text.starts_with("No I2C device answered"));
        assert_eq!(address_hint(0x10), "");
    }
}
