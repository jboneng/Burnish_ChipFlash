//! Loading and saving buffer files: raw binary and Intel HEX.

use std::path::Path;

pub fn is_hex_path(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("hex") | Some("ihx"))
}

pub fn load(path: &Path) -> Result<Vec<u8>, String> {
    let data = std::fs::read(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    if is_hex_path(path) || data.first() == Some(&b':') && data.iter().take(64).all(|b| b.is_ascii()) {
        parse_intel_hex(&String::from_utf8_lossy(&data))
    } else {
        Ok(data)
    }
}

pub fn save(path: &Path, data: &[u8]) -> Result<(), String> {
    let bytes = if is_hex_path(path) { to_intel_hex(data).into_bytes() } else { data.to_vec() };
    std::fs::write(path, bytes).map_err(|e| format!("Cannot save {}: {e}", path.display()))
}

pub fn parse_intel_hex(text: &str) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::new();
    let mut base: u32 = 0;
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let rest = line.strip_prefix(':').ok_or(format!("Line {}: not an Intel HEX record", n + 1))?;
        if rest.len() % 2 != 0 || rest.len() < 10 {
            return Err(format!("Line {}: bad record length", n + 1));
        }
        let bytes: Vec<u8> = (0..rest.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&rest[i..i + 2], 16))
            .collect::<Result<_, _>>()
            .map_err(|_| format!("Line {}: bad hex digit", n + 1))?;
        let sum = bytes.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        if sum != 0 {
            return Err(format!("Line {}: checksum error", n + 1));
        }
        let len = bytes[0] as usize;
        if bytes.len() != len + 5 {
            return Err(format!("Line {}: length does not match", n + 1));
        }
        let addr = u16::from_be_bytes([bytes[1], bytes[2]]) as u32;
        let payload = &bytes[4..4 + len];
        match bytes[3] {
            0 => {
                let start = (base + addr) as usize;
                if start + len > 64 << 20 {
                    return Err("HEX file addresses beyond 64 MB".into());
                }
                if out.len() < start + len {
                    out.resize(start + len, 0xFF);
                }
                out[start..start + len].copy_from_slice(payload);
            }
            1 => break,
            2 if len == 2 => base = (u16::from_be_bytes([payload[0], payload[1]]) as u32) << 4,
            4 if len == 2 => base = (u16::from_be_bytes([payload[0], payload[1]]) as u32) << 16,
            _ => {}
        }
    }
    Ok(out)
}

pub fn to_intel_hex(data: &[u8]) -> String {
    fn record(kind: u8, addr: u16, payload: &[u8]) -> String {
        let mut bytes = vec![payload.len() as u8, (addr >> 8) as u8, addr as u8, kind];
        bytes.extend_from_slice(payload);
        let sum = bytes.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        bytes.push(sum.wrapping_neg());
        let mut s = String::from(":");
        for b in bytes {
            s += &format!("{b:02X}");
        }
        s += "\r\n";
        s
    }
    let mut out = String::new();
    let mut upper = 0u32;
    for (i, chunk) in data.chunks(16).enumerate() {
        let addr = (i * 16) as u32;
        if addr >> 16 != upper {
            upper = addr >> 16;
            out += &record(4, 0, &(upper as u16).to_be_bytes());
        }
        out += &record(0, addr as u16, chunk);
    }
    out += &record(1, 0, &[]);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn hex_round_trip() {
        let data: Vec<u8> = (0..70000u32).map(|i| i as u8).collect();
        let text = super::to_intel_hex(&data);
        assert_eq!(super::parse_intel_hex(&text).unwrap(), data);
    }
}
