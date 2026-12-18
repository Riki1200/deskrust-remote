//! Images on the clipboard.
//!
//! On the wire a bitmap is a DIB, as Windows' `CF_DIB`: a
//! `BITMAPINFOHEADER` (with its colour masks or palette, if any) followed by
//! the pixels, without the 14-byte BMP file header (C++
//! `XWindowsClipboardBMPConverter`, `OSXClipboardBMPConverter`). X11 apps
//! and macOS speak PNG or BMP files, so these convert both ways.

use std::io::Cursor;

/// Largest image accepted, in pixels (about 64 megapixels).
const MAX_PIXELS: u64 = 64 << 20;
const FILE_HEADER: usize = 14;
const INFO_HEADER: u32 = 40;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Where the pixels start in a DIB: after the header, the colour masks of
/// `BI_BITFIELDS` and the palette (C++ `dibPixelOffset`).
fn pixel_offset(dib: &[u8]) -> Option<u32> {
    let size = le32(dib, 0)?;
    if !(12..=dib.len() as u32).contains(&size) {
        return None;
    }
    let mut offset = size;
    if size >= INFO_HEADER {
        let bits = le16(dib, 14)?;
        let compression = le32(dib, 16)?;
        if size == INFO_HEADER {
            offset += match compression {
                BI_BITFIELDS => 12,
                BI_ALPHABITFIELDS => 16,
                _ => 0,
            };
        }
        if (1..=8).contains(&bits) {
            let used = le32(dib, 32)?;
            let colors = if used != 0 { used } else { 1 << bits };
            offset += colors * 4;
        }
    }
    Some(offset)
}

/// A BMP file for a DIB: the DIB with the file header in front.
#[must_use]
pub fn bmp_file_from_dib(dib: &[u8]) -> Option<Vec<u8>> {
    let offset = pixel_offset(dib)?;
    let mut out = Vec::with_capacity(FILE_HEADER + dib.len());
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&u32::try_from(FILE_HEADER + dib.len()).ok()?.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(FILE_HEADER as u32 + offset).to_le_bytes());
    out.extend_from_slice(dib);
    Some(out)
}

/// The DIB inside a BMP file.
#[must_use]
pub fn dib_from_bmp_file(bmp: &[u8]) -> Option<Vec<u8>> {
    if bmp.len() <= FILE_HEADER + INFO_HEADER as usize || &bmp[..2] != b"BM" {
        return None;
    }
    let dib = &bmp[FILE_HEADER..];
    pixel_offset(dib)?;
    Some(dib.to_vec())
}

/// A 32-bit, bottom-up, `BI_RGB` DIB of RGBA pixels.
#[must_use]
pub fn dib_from_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 || pixels > MAX_PIXELS || rgba.len() as u64 != pixels * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(INFO_HEADER as usize + rgba.len());
    out.extend_from_slice(&INFO_HEADER.to_le_bytes());
    out.extend_from_slice(&i32::try_from(width).ok()?.to_le_bytes());
    out.extend_from_slice(&i32::try_from(height).ok()?.to_le_bytes()); // positive: bottom-up
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&BI_RGB.to_le_bytes());
    out.extend_from_slice(&u32::try_from(rgba.len()).ok()?.to_le_bytes());
    out.extend_from_slice(&[0; 16]); // resolution, colours used, important
    let row = width as usize * 4;
    for y in (0..height as usize).rev() {
        for px in rgba[y * row..(y + 1) * row].chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    Some(out)
}

/// The RGBA pixels of a 24- or 32-bit DIB (`BI_RGB`, or `BI_BITFIELDS` with
/// the usual masks), top-down or bottom-up. Other kinds give `None`.
#[must_use]
pub fn rgba_from_dib(dib: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if le32(dib, 0)? < INFO_HEADER {
        return None;
    }
    let width = i32::from_le_bytes(dib.get(4..8)?.try_into().ok()?);
    let raw_height = i32::from_le_bytes(dib.get(8..12)?.try_into().ok()?);
    let bits = le16(dib, 14)?;
    let compression = le32(dib, 16)?;
    if width <= 0 || raw_height == 0 || !matches!(compression, BI_RGB | BI_BITFIELDS) {
        return None;
    }
    let (w, h) = (width as u32, raw_height.unsigned_abs());
    if u64::from(w) * u64::from(h) > MAX_PIXELS || !matches!(bits, 24 | 32) {
        return None;
    }
    let bytes_pp = usize::from(bits / 8);
    let stride = (w as usize * bytes_pp).div_ceil(4) * 4;
    let start = pixel_offset(dib)? as usize;
    let pixels = dib.get(start..start + stride * h as usize)?;
    // 32-bit BI_RGB keeps alpha in the 4th byte, but many writers leave it
    // zero: then the image is opaque.
    let alpha_used = bits == 32 && pixels.chunks_exact(4).any(|p| p[3] != 0);
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h as usize {
        let src_row = if raw_height > 0 {
            h as usize - 1 - y
        } else {
            y
        };
        let row = &pixels[src_row * stride..src_row * stride + w as usize * bytes_pp];
        for px in row.chunks_exact(bytes_pp) {
            let a = if alpha_used { px[3] } else { 255 };
            out.extend_from_slice(&[px[2], px[1], px[0], a]);
        }
    }
    Some((w, h, out))
}

/// A PNG of a DIB.
#[must_use]
pub fn png_from_dib(dib: &[u8]) -> Option<Vec<u8>> {
    let (w, h, rgba) = rgba_from_dib(dib)?;
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().ok()?;
    writer.write_image_data(&rgba).ok()?;
    writer.finish().ok()?;
    Some(out)
}

/// A DIB of a PNG.
#[must_use]
pub fn dib_from_png(data: &[u8]) -> Option<Vec<u8>> {
    let mut dec = png::Decoder::new(Cursor::new(data));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().ok()?;
    let (w, h) = {
        let info = reader.info();
        (info.width, info.height)
    };
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buf).ok()?;
    let buf = &buf[..frame.buffer_size()];
    let rgba: Vec<u8> = match frame.color_type {
        png::ColorType::Rgba => buf.to_vec(),
        png::ColorType::Rgb => buf
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None, // EXPAND turns palettes into RGB
    };
    dib_from_rgba(w, h, &rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (u32, u32, Vec<u8>) {
        // 3x2: red, green, blue / white, half-transparent black, clear
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, //
            255, 255, 255, 255, 0, 0, 0, 128, 0, 0, 0, 0,
        ];
        (3, 2, rgba)
    }

    #[test]
    fn dib_round_trip() {
        let (w, h, rgba) = sample();
        let dib = dib_from_rgba(w, h, &rgba).unwrap();
        assert_eq!(le32(&dib, 0), Some(40));
        assert_eq!(dib.len(), 40 + 3 * 2 * 4);
        assert_eq!(rgba_from_dib(&dib), Some((w, h, rgba)));
    }

    #[test]
    fn png_round_trip() {
        let (w, h, rgba) = sample();
        let dib = dib_from_rgba(w, h, &rgba).unwrap();
        let png = png_from_dib(&dib).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let back = dib_from_png(&png).unwrap();
        assert_eq!(rgba_from_dib(&back), Some((w, h, rgba)));
    }

    #[test]
    fn bmp_file_round_trip() {
        let (w, h, rgba) = sample();
        let dib = dib_from_rgba(w, h, &rgba).unwrap();
        let bmp = bmp_file_from_dib(&dib).unwrap();
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(le32(&bmp, 2), Some((14 + dib.len()) as u32));
        assert_eq!(le32(&bmp, 10), Some(54), "pixels right after the headers");
        assert_eq!(dib_from_bmp_file(&bmp), Some(dib));
    }

    #[test]
    fn top_down_24_bit_with_padding() {
        // 1x2, 24 bpp, top-down: each row is 3 bytes + 1 of padding.
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&(-2i32).to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&24u16.to_le_bytes());
        dib.extend_from_slice(&[0; 24]);
        dib.extend_from_slice(&[0, 0, 255, 0]); // red (BGR), padding
        dib.extend_from_slice(&[255, 0, 0, 0]); // blue
        assert_eq!(
            rgba_from_dib(&dib),
            Some((1, 2, vec![255, 0, 0, 255, 0, 0, 255, 255]))
        );
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(rgba_from_dib(&[1, 2, 3]), None);
        assert_eq!(dib_from_png(b"not a png"), None);
        assert_eq!(dib_from_bmp_file(b"BMtoo short"), None);
        assert_eq!(dib_from_rgba(0, 0, &[]), None);
        assert_eq!(dib_from_rgba(2, 2, &[0; 3]), None);
    }
}
