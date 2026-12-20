//! Serial Flash Discoverable Parameters (JEDEC JESD216): many SPI flash chips
//! carry a small table describing their own size and page size. Reading it
//! lets the program work with chips that are missing from the chip list.

/// What a chip says about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    /// Capacity in bytes.
    pub size: u64,
    /// Bytes accepted by one page program command.
    pub page: u32,
    /// False when the table is too old to state the page size and the usual
    /// 256 bytes was assumed.
    pub page_reported: bool,
}

/// SPI command that reads the parameter area: opcode, 3 address bytes, 1 dummy byte.
pub fn read_command(addr: u32) -> [u8; 5] {
    [0x5A, (addr >> 16) as u8, (addr >> 8) as u8, addr as u8, 0x00]
}

/// Read and decode the basic parameter table. `read(addr, len)` fetches bytes
/// from the parameter area. `Ok(None)` means the chip has no usable table.
pub fn read_parameters<E>(mut read: impl FnMut(u32, usize) -> Result<Vec<u8>, E>) -> Result<Option<Info>, E> {
    let head = read(0, 8)?;
    if head.len() < 8 || &head[..4] != b"SFDP" {
        return Ok(None);
    }
    let count = (head[6] as usize + 1).min(16);
    let headers = read(8, count * 8)?;
    // The basic table has ID 0; when several revisions are present the last one is the newest.
    let mut basic: Option<(u32, usize)> = None;
    for h in headers.chunks_exact(8) {
        if h[0] == 0x00 && (h[7] == 0xFF || h[7] == 0x00) {
            let pointer = u32::from(h[4]) | u32::from(h[5]) << 8 | u32::from(h[6]) << 16;
            basic = Some((pointer, h[3] as usize));
        }
    }
    let Some((pointer, dwords)) = basic else { return Ok(None) };
    if dwords < 2 {
        return Ok(None);
    }
    let table = read(pointer, dwords.min(32) * 4)?;
    Ok(decode_basic_table(&table))
}

/// Decode the basic flash parameter table (little-endian 32-bit words).
pub fn decode_basic_table(table: &[u8]) -> Option<Info> {
    let dword = |n: usize| -> Option<u32> {
        let b = table.get((n - 1) * 4..n * 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let density = dword(2)?;
    let bits: u64 = if density & 0x8000_0000 == 0 {
        u64::from(density) + 1
    } else {
        let power = density & 0x7FFF_FFFF;
        if power > 40 {
            return None;
        }
        1u64 << power
    };
    let size = bits / 8;
    // An erased or missing table reads as all ones; a real chip is a whole
    // number of bytes between 4 KB and 2 GB.
    if bits % 8 != 0 || !(4096..=1 << 31).contains(&size) {
        return None;
    }
    let (page, page_reported) = match dword(11) {
        Some(d) => (1u32 << ((d >> 4) & 0xF), true),
        None => (256, false),
    };
    Some(Info { size, page, page_reported })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A parameter area as a 64 Mbit chip would present it.
    fn sample_area(table_dwords: usize) -> Vec<u8> {
        let mut area = vec![0xFFu8; 0x100];
        area[..8].copy_from_slice(&[b'S', b'F', b'D', b'P', 0x06, 0x01, 0x00, 0xFF]);
        area[8..16].copy_from_slice(&[0x00, 0x06, 0x01, table_dwords as u8, 0x30, 0x00, 0x00, 0xFF]);
        let mut dwords = vec![0xFFFF_FFFFu32; table_dwords];
        dwords[0] = 0xFFF1_20E5;
        dwords[1] = 0x03FF_FFFF; // 64 Mbit - 1
        if table_dwords >= 11 {
            dwords[10] = 0x0000_0080 | 0x0000_0001; // page size 2^8
        }
        for (i, d) in dwords.iter().enumerate() {
            area[0x30 + i * 4..0x34 + i * 4].copy_from_slice(&d.to_le_bytes());
        }
        area
    }

    fn reader(area: Vec<u8>) -> impl FnMut(u32, usize) -> Result<Vec<u8>, ()> {
        move |addr, len| Ok((0..len).map(|i| area.get(addr as usize + i).copied().unwrap_or(0xFF)).collect())
    }

    #[test]
    fn reads_size_and_page_size() {
        let info = read_parameters(reader(sample_area(16))).unwrap().unwrap();
        assert_eq!(info, Info { size: 8 << 20, page: 256, page_reported: true });
    }

    #[test]
    fn old_short_table_assumes_page_size() {
        let info = read_parameters(reader(sample_area(9))).unwrap().unwrap();
        assert_eq!(info, Info { size: 8 << 20, page: 256, page_reported: false });
    }

    #[test]
    fn large_chips_use_power_of_two_density() {
        let mut table = vec![0xFFu8; 8];
        table[4..8].copy_from_slice(&(0x8000_0000u32 | 32).to_le_bytes()); // 2^32 bits
        assert_eq!(decode_basic_table(&table).unwrap().size, 512 << 20);
    }

    #[test]
    fn chips_without_a_table_are_ignored() {
        assert_eq!(read_parameters(reader(vec![0xFF; 0x100])).unwrap(), None);
        assert_eq!(read_parameters(reader(vec![0x00; 0x100])).unwrap(), None);
        // signature present but the table itself is blank
        let mut area = sample_area(16);
        area[0x30..0x70].fill(0xFF);
        assert_eq!(read_parameters(reader(area)).unwrap(), None);
    }

    #[test]
    fn command_carries_address_and_dummy_byte() {
        assert_eq!(read_command(0x012345), [0x5A, 0x01, 0x23, 0x45, 0x00]);
    }
}
