//! Showing raw bytes as a picture: the way to find pictures that are stored
//! without any file format around them.

/// How bytes are turned into pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Mono1,
    Grey8,
    Rgb565Le,
    Rgb565Be,
    Rgb888,
    Bgr888,
    Rgba8888,
    Bgra8888,
    /// Each half of a byte picks a colour from a list of 16, high half first.
    Index4,
    /// Each byte picks a colour from a list of 256.
    Index8,
}

impl Format {
    pub const ALL: [Format; 10] =
        [Format::Mono1, Format::Grey8, Format::Rgb565Le, Format::Rgb565Be, Format::Rgb888, Format::Bgr888, Format::Rgba8888, Format::Bgra8888, Format::Index4, Format::Index8];
    /// The formats a list of colours can be stored in.
    pub const COLOURS: [Format; 6] = [Format::Rgb565Le, Format::Rgb565Be, Format::Rgb888, Format::Bgr888, Format::Rgba8888, Format::Bgra8888];

    /// How many colours pictures in this format pick from, when they pick from a list.
    pub fn palette_size(self) -> Option<usize> {
        match self {
            Format::Index4 => Some(16),
            Format::Index8 => Some(256),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Mono1 => "1 bit, black and white",
            Format::Grey8 => "8 bit, grey",
            Format::Rgb565Le => "16 bit colour (RGB565), low byte first",
            Format::Rgb565Be => "16 bit colour (RGB565), high byte first",
            Format::Rgb888 => "24 bit colour, red first",
            Format::Bgr888 => "24 bit colour, blue first",
            Format::Rgba8888 => "32 bit colour, red first",
            Format::Bgra8888 => "32 bit colour, blue first",
            Format::Index4 => "4 bit, colours from a palette",
            Format::Index8 => "8 bit, colours from a palette",
        }
    }

    /// Short name used on the command line.
    pub fn key(self) -> &'static str {
        match self {
            Format::Mono1 => "mono",
            Format::Grey8 => "grey",
            Format::Rgb565Le => "rgb565",
            Format::Rgb565Be => "rgb565be",
            Format::Rgb888 => "rgb",
            Format::Bgr888 => "bgr",
            Format::Rgba8888 => "rgba",
            Format::Bgra8888 => "bgra",
            Format::Index4 => "index4",
            Format::Index8 => "index8",
        }
    }

    /// Bytes one row of `width` pixels takes.
    pub fn row_bytes(self, width: usize) -> usize {
        match self {
            Format::Mono1 => width.div_ceil(8),
            Format::Index4 => width.div_ceil(2),
            Format::Grey8 | Format::Index8 => width,
            Format::Rgb565Le | Format::Rgb565Be => width * 2,
            Format::Rgb888 | Format::Bgr888 => width * 3,
            Format::Rgba8888 | Format::Bgra8888 => width * 4,
        }
    }
}

/// Draw up to `max_rows` rows of `width` pixels from the start of `d`.
/// Returns red, green, blue, alpha bytes and the number of rows drawn;
/// a last row that is cut short is filled with a mid grey.
pub fn render(d: &[u8], width: usize, max_rows: usize, format: Format) -> (Vec<u8>, usize) {
    render_with(d, width, max_rows, format, None)
}

/// Read a list of `count` colours stored in `format` at the start of `d`.
/// `None` when `d` is too short or `format` is not a colour format.
pub fn palette(d: &[u8], format: Format, count: usize) -> Option<Vec<[u8; 3]>> {
    if !Format::COLOURS.contains(&format) || d.len() < format.row_bytes(count) {
        return None;
    }
    Some(render(d, count, 1, format).0.chunks(4).map(|c| [c[0], c[1], c[2]]).collect())
}

/// Like `render`, with the colours that the palette formats pick from.
/// Without a palette, or for a number past its end, shades of grey are used.
pub fn render_with(d: &[u8], width: usize, max_rows: usize, format: Format, palette: Option<&[[u8; 3]]>) -> (Vec<u8>, usize) {
    let pick = |index: u8, grey: u8| palette.and_then(|p| p.get(index as usize)).copied().unwrap_or([grey; 3]);
    let row = format.row_bytes(width);
    if width == 0 || row == 0 {
        return (Vec::new(), 0);
    }
    let rows = d.len().div_ceil(row).min(max_rows);
    let mut out = Vec::with_capacity(rows * width * 4);
    let five = |v: u16| (u32::from(v) * 255 / 31) as u8;
    let six = |v: u16| (u32::from(v) * 255 / 63) as u8;
    for y in 0..rows {
        let line = &d[y * row..d.len().min((y + 1) * row)];
        for x in 0..width {
            let at = |n: usize, size: usize| line.get(x * size..x * size + size).map(|p| p[n]);
            let rgb = match format {
                Format::Mono1 => line.get(x / 8).map(|b| if b >> (7 - x % 8) & 1 == 1 { [255; 3] } else { [0; 3] }),
                Format::Grey8 => at(0, 1).map(|v| [v; 3]),
                Format::Index8 => at(0, 1).map(|v| pick(v, v)),
                Format::Index4 => line.get(x / 2).map(|b| if x % 2 == 0 { b >> 4 } else { b & 15 }).map(|v| pick(v, v * 17)),
                Format::Rgb565Le | Format::Rgb565Be => line.get(x * 2..x * 2 + 2).map(|p| {
                    let v = if format == Format::Rgb565Le { u16::from_le_bytes([p[0], p[1]]) } else { u16::from_be_bytes([p[0], p[1]]) };
                    [five(v >> 11), six(v >> 5 & 63), five(v & 31)]
                }),
                Format::Rgb888 => line.get(x * 3..x * 3 + 3).map(|p| [p[0], p[1], p[2]]),
                Format::Bgr888 => line.get(x * 3..x * 3 + 3).map(|p| [p[2], p[1], p[0]]),
                Format::Rgba8888 => line.get(x * 4..x * 4 + 4).map(|p| [p[0], p[1], p[2]]),
                Format::Bgra8888 => line.get(x * 4..x * 4 + 4).map(|p| [p[2], p[1], p[0]]),
            }
            .unwrap_or([96; 3]);
            out.extend([rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    (out, rows)
}

/// The most likely picture width for data in this format: in a picture each
/// row resembles the one above it, so the right width is the one where
/// bytes differ least from the byte one row earlier.
pub fn guess_width(d: &[u8], format: Format) -> Option<usize> {
    let d = &d[..d.len().min(1 << 18)];
    let widths: Vec<usize> = match format {
        Format::Mono1 => (16..=1024).step_by(8).collect(),
        Format::Index4 => (8..=1024).step_by(2).collect(),
        _ => (8..=1024).collect(),
    };
    let score = |width: usize| {
        let lag = format.row_bytes(width);
        if d.len() < lag * 4 {
            return None;
        }
        let step = ((d.len() - lag) / 20_000).max(1);
        let (mut sum, mut n) = (0u64, 0u64);
        for i in (0..d.len() - lag).step_by(step) {
            sum += u64::from(d[i].abs_diff(d[i + lag]));
            n += 1;
        }
        Some(sum as f32 / n as f32)
    };
    let scores: Vec<(usize, f32)> = widths.iter().filter_map(|&w| score(w).map(|s| (w, s))).collect();
    let mut sorted: Vec<f32> = scores.iter().map(|s| s.1).collect();
    sorted.sort_by(f32::total_cmp);
    let (best, usual) = (*sorted.first()?, sorted[sorted.len() / 2]);
    // rows must resemble each other clearly more than unrelated bytes do
    if best > usual * 0.6 {
        return None;
    }
    // a multiple of the true width fits as well, so take the smallest good one
    scores.iter().find(|s| s.1 <= best * 1.15 + 0.01).map(|s| s.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up picture: smooth shading that changes slowly from row to row.
    fn picture(width: usize, height: usize) -> Vec<(u8, u8, u8)> {
        (0..width * height)
            .map(|i| {
                let (x, y) = (i % width, i / width);
                (((x * 7 + y) % 256) as u8, ((x * x / 9 + y * 2) % 256) as u8, ((x * 3) ^ (y / 4)) as u8)
            })
            .collect()
    }

    #[test]
    fn each_format_is_drawn() {
        assert_eq!(render(&[0b1010_0000], 4, 9, Format::Mono1), (vec![255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255], 1));
        assert_eq!(render(&[7, 9], 1, 9, Format::Grey8), (vec![7, 7, 7, 255, 9, 9, 9, 255], 2));
        assert_eq!(render(&[0x00, 0xF8, 0xE0, 0x07], 2, 9, Format::Rgb565Le).0, vec![255, 0, 0, 255, 0, 255, 0, 255]);
        assert_eq!(render(&[0xF8, 0x00, 0x00, 0x1F], 2, 9, Format::Rgb565Be).0, vec![255, 0, 0, 255, 0, 0, 255, 255]);
        assert_eq!(render(&[1, 2, 3], 1, 9, Format::Rgb888).0, vec![1, 2, 3, 255]);
        assert_eq!(render(&[1, 2, 3], 1, 9, Format::Bgr888).0, vec![3, 2, 1, 255]);
        assert_eq!(render(&[1, 2, 3, 0], 1, 9, Format::Rgba8888).0, vec![1, 2, 3, 255]);
        assert_eq!(render(&[1, 2, 3, 0], 1, 9, Format::Bgra8888).0, vec![3, 2, 1, 255]);
        // palette formats: the colours come from a list, or are shades of grey without one
        let colours = palette(&[0x00, 0xF8, 0xE0, 0x07, 0x1F, 0x00], Format::Rgb565Le, 3).unwrap();
        assert_eq!(colours, [[255, 0, 0], [0, 255, 0], [0, 0, 255]]);
        assert_eq!(render_with(&[2, 0, 1], 3, 9, Format::Index8, Some(&colours)).0, vec![0, 0, 255, 255, 255, 0, 0, 255, 0, 255, 0, 255]);
        assert_eq!(render_with(&[0x12, 0x0F], 3, 9, Format::Index4, Some(&colours)), (vec![0, 255, 0, 255, 0, 0, 255, 255, 255, 0, 0, 255], 1));
        assert_eq!(render(&[0x0F], 2, 9, Format::Index4).0, vec![0, 0, 0, 255, 255, 255, 255, 255]);
        assert_eq!(render(&[9], 1, 9, Format::Index8).0, vec![9, 9, 9, 255]);
        assert_eq!(palette(&[1, 2, 3], Format::Rgb888, 2), None);
        assert_eq!(palette(&[1, 2, 3], Format::Grey8, 1), None);
        // a row that is cut short is padded, and the row limit holds
        assert_eq!(render(&[5, 6, 7], 2, 9, Format::Grey8), (vec![5, 5, 5, 255, 6, 6, 6, 255, 7, 7, 7, 255, 96, 96, 96, 255], 2));
        assert_eq!(render(&[0; 100], 2, 3, Format::Grey8).1, 3);
        assert_eq!(render(&[1, 2], 0, 3, Format::Grey8).1, 0);
    }

    #[test]
    fn the_width_of_a_raw_picture_is_found() {
        let p = picture(150, 90);
        let grey: Vec<u8> = p.iter().map(|c| c.0).collect();
        assert_eq!(guess_width(&grey, Format::Grey8), Some(150));
        let rgb: Vec<u8> = p.iter().flat_map(|c| [c.0, c.1, c.2]).collect();
        assert_eq!(guess_width(&rgb, Format::Rgb888), Some(150));
        let packed: Vec<u8> = p.iter().flat_map(|c| ((u16::from(c.0) >> 3) << 11 | (u16::from(c.1) >> 2) << 5 | u16::from(c.2) >> 3).to_le_bytes()).collect();
        assert_eq!(guess_width(&packed, Format::Rgb565Le), Some(150));
        // random bytes have no width
        let mut seed = 5u32;
        let noise: Vec<u8> = (0..60_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        assert_eq!(guess_width(&noise, Format::Grey8), None);
        assert_eq!(guess_width(&[], Format::Grey8), None);
    }
}
