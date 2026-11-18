//! Pixel size and DPI of a PNG or JPEG, read from its header. The docx
//! build sizes figures from these the way python-docx did: DPI from the
//! file's own metadata, 72 when it has none.

pub struct ImageInfo {
    pub px_w: u32,
    pub px_h: u32,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub ext: &'static str,
}

const DEFAULT_DPI: u32 = 72;

pub fn info(bytes: &[u8]) -> Result<ImageInfo, String> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        jpeg(bytes)
    } else {
        Err("not a PNG or JPEG".into())
    }
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn be16(b: &[u8]) -> u32 {
    u16::from_be_bytes([b[0], b[1]]) as u32
}

fn png(b: &[u8]) -> Result<ImageInfo, String> {
    let (mut w, mut h, mut dx, mut dy) = (0, 0, DEFAULT_DPI, DEFAULT_DPI);
    let mut pos = 8;
    while pos + 8 <= b.len() {
        let len = be32(&b[pos..]) as usize;
        let kind = &b[pos + 4..pos + 8];
        let data = b.get(pos + 8..pos + 8 + len).ok_or("truncated PNG")?;
        match kind {
            b"IHDR" => {
                w = be32(data);
                h = be32(&data[4..]);
            }
            // pixels per meter when the unit byte is 1
            b"pHYs" if data[8] == 1 => {
                let to_dpi = |ppm: u32| {
                    if ppm == 0 {
                        DEFAULT_DPI
                    } else {
                        (ppm as f64 * 0.0254).round_ties_even() as u32
                    }
                };
                dx = to_dpi(be32(data));
                dy = to_dpi(be32(&data[4..]));
            }
            b"IDAT" | b"IEND" => break,
            _ => {}
        }
        pos += 12 + len;
    }
    if w == 0 || h == 0 {
        return Err("PNG has no IHDR".into());
    }
    Ok(ImageInfo {
        px_w: w,
        px_h: h,
        dpi_x: dx,
        dpi_y: dy,
        ext: "png",
    })
}

fn jpeg(b: &[u8]) -> Result<ImageInfo, String> {
    let (mut w, mut h, mut dx, mut dy) = (0, 0, DEFAULT_DPI, DEFAULT_DPI);
    let mut pos = 2;
    while pos + 4 <= b.len() {
        if b[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let marker = b[pos + 1];
        let len = be16(&b[pos + 2..]) as usize;
        let seg = b.get(pos + 4..pos + 2 + len).ok_or("truncated JPEG")?;
        match marker {
            0xE0 if seg.starts_with(b"JFIF\0") => {
                let (units, x, y) = (seg[7], be16(&seg[8..]), be16(&seg[10..]));
                let conv = |d: u32| match units {
                    1 if d > 0 => d,
                    2 if d > 0 => (d as f64 * 2.54).round_ties_even() as u32,
                    _ => DEFAULT_DPI,
                };
                dx = conv(x);
                dy = conv(y);
            }
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                h = be16(&seg[1..]);
                w = be16(&seg[3..]);
                break;
            }
            _ => {}
        }
        pos += 2 + len;
    }
    if w == 0 || h == 0 {
        return Err("JPEG has no frame header".into());
    }
    Ok(ImageInfo {
        px_w: w,
        px_h: h,
        dpi_x: dx,
        dpi_y: dy,
        ext: "jpg",
    })
}
