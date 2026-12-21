//! Pictures to tiles and back: the host sends the 64-pixel tiles that
//! changed since the last picture, flat ones as a colour and the others as
//! JPEG; the viewer pastes them on its canvas.

use crate::proto::{MAX_SIDE, Tile, TileData};
use jpeg_encoder::{ColorType, Encoder as Jpeg};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

/// Side of a tile.
pub const TILE: u32 = 64;

/// A picture of the screen: BGRA rows without padding (the order capture
/// APIs give).
#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Frame({}x{})", self.width, self.height)
    }
}

impl Frame {
    /// `None` when the sizes do not match the pixels or are out of range.
    #[must_use]
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Option<Self> {
        let ok = width > 0
            && height > 0
            && width <= MAX_SIDE
            && height <= MAX_SIDE
            && bgra.len() == width as usize * height as usize * 4;
        ok.then_some(Self {
            width,
            height,
            bgra,
        })
    }

    /// From rows `stride` bytes apart (capture APIs pad rows).
    #[must_use]
    pub fn from_strided(width: u32, height: u32, stride: usize, data: &[u8]) -> Option<Self> {
        let row = width as usize * 4;
        if stride < row || data.len() < stride * (height as usize).saturating_sub(1) + row {
            return None;
        }
        let mut bgra = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            bgra.extend_from_slice(&data[y * stride..y * stride + row]);
        }
        Self::new(width, height, bgra)
    }

    fn row(&self, y: u32, x: u32, w: u32) -> &[u8] {
        let start = (y as usize * self.width as usize + x as usize) * 4;
        &self.bgra[start..start + w as usize * 4]
    }
}

/// Makes tiles of what changed.
#[derive(Debug)]
pub struct Encoder {
    last: Option<Frame>,
    quality: u8,
}

impl Encoder {
    #[must_use]
    pub fn new(quality: u8) -> Self {
        Self {
            last: None,
            quality: quality.clamp(10, 95),
        }
    }

    pub fn set_quality(&mut self, quality: u8) {
        self.quality = quality.clamp(10, 95);
    }

    /// Send everything with the next picture.
    pub fn reset(&mut self) {
        self.last = None;
    }

    /// The tiles of `frame` that differ from the last picture: all of them
    /// the first time and after a change of size.
    pub fn encode(&mut self, frame: Frame) -> Vec<Tile> {
        let last = self
            .last
            .take()
            .filter(|l| l.width == frame.width && l.height == frame.height);
        let mut tiles = Vec::new();
        for ty in (0..frame.height).step_by(TILE as usize) {
            for tx in (0..frame.width).step_by(TILE as usize) {
                let w = TILE.min(frame.width - tx);
                let h = TILE.min(frame.height - ty);
                let same = last
                    .as_ref()
                    .is_some_and(|l| (ty..ty + h).all(|y| l.row(y, tx, w) == frame.row(y, tx, w)));
                if !same {
                    tiles.push(self.tile(&frame, tx, ty, w, h));
                }
            }
        }
        self.last = Some(frame);
        tiles
    }

    fn tile(&self, frame: &Frame, x: u32, y: u32, w: u32, h: u32) -> Tile {
        let first: [u8; 4] = frame.row(y, x, 1).try_into().unwrap_or([0; 4]);
        let flat = (y..y + h).all(|r| frame.row(r, x, w).chunks_exact(4).all(|p| p == first));
        let data = if flat {
            TileData::Solid([first[2], first[1], first[0], 255])
        } else {
            let mut pixels = Vec::with_capacity(w as usize * h as usize * 4);
            for r in y..y + h {
                pixels.extend_from_slice(frame.row(r, x, w));
            }
            let mut out = Vec::new();
            let encoded = Jpeg::new(&mut out, self.quality).encode(
                &pixels,
                // Tiles are at most 64 pixels a side.
                u16::try_from(w).unwrap_or(u16::MAX),
                u16::try_from(h).unwrap_or(u16::MAX),
                ColorType::Bgra,
            );
            match encoded {
                Ok(()) => TileData::Jpeg(out),
                Err(e) => {
                    log::warn!("cannot encode a tile: {e}");
                    TileData::Solid([first[2], first[1], first[0], 255])
                }
            }
        };
        Tile {
            x: u16::try_from(x).unwrap_or(u16::MAX),
            y: u16::try_from(y).unwrap_or(u16::MAX),
            width: u16::try_from(w).unwrap_or(1),
            height: u16::try_from(h).unwrap_or(1),
            data,
        }
    }
}

/// The viewer's picture of the remote screen, RGBA.
#[derive(Clone, PartialEq, Eq)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Canvas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Canvas({}x{})", self.width, self.height)
    }
}

impl Canvas {
    /// A black canvas.
    #[must_use]
    pub fn new(width: u32, height: u32) -> Self {
        let mut rgba = vec![0; width as usize * height as usize * 4];
        for p in rgba.chunks_exact_mut(4) {
            p[3] = 255;
        }
        Self {
            width,
            height,
            rgba,
        }
    }

    /// Paste the tiles. A tile outside the canvas or a broken JPEG is an
    /// error; the tiles before it stay pasted.
    ///
    /// # Errors
    /// What was wrong with the tile.
    pub fn apply(&mut self, tiles: &[Tile]) -> Result<(), String> {
        for t in tiles {
            self.paste(&decode(t, self.width, self.height)?);
        }
        Ok(())
    }

    /// Paste decoded pixels (they were checked to fit).
    pub fn paste(&mut self, p: &Patch) {
        let row = p.width as usize * 4;
        for i in 0..p.height as usize {
            let start = ((p.y as usize + i) * self.width as usize + p.x as usize) * 4;
            self.rgba[start..start + row].copy_from_slice(&p.rgba[i * row..(i + 1) * row]);
        }
    }
}

/// A tile's pixels, RGBA, ready to paste.
#[derive(Clone, PartialEq, Eq)]
pub struct Patch {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Patch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Patch({},{} {}x{})",
            self.x, self.y, self.width, self.height
        )
    }
}

/// A tile's pixels, checked to fit a screen of `width` x `height`.
///
/// # Errors
/// The tile is outside the screen or its JPEG is broken.
pub fn decode(t: &Tile, width: u32, height: u32) -> Result<Patch, String> {
    let (x, y, w, h) = (
        u32::from(t.x),
        u32::from(t.y),
        u32::from(t.width),
        u32::from(t.height),
    );
    if x + w > width || y + h > height {
        return Err(format!("tile at {x},{y} is outside the screen"));
    }
    let rgba = match &t.data {
        TileData::Solid(c) => c.repeat(w as usize * h as usize),
        TileData::Jpeg(bytes) => {
            let options = DecoderOptions::default()
                .jpeg_set_out_colorspace(ColorSpace::RGBA)
                .set_max_width(usize::from(crate::proto::MAX_TILE))
                .set_max_height(usize::from(crate::proto::MAX_TILE));
            let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
            let pixels = decoder.decode().map_err(|e| format!("bad tile: {e:?}"))?;
            let info = decoder.info().ok_or("bad tile: no size")?;
            if info.width != t.width
                || info.height != t.height
                || pixels.len() != w as usize * h as usize * 4
            {
                return Err("bad tile: wrong size".into());
            }
            pixels
        }
    };
    Ok(Patch {
        x,
        y,
        width: w,
        height: h,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test picture: a gradient with a square that moves with `step`.
    fn picture(width: u32, height: u32, step: u32) -> Frame {
        let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height {
            for x in 0..width {
                let in_square = (step * 10..step * 10 + 20).contains(&x) && (5..25).contains(&y);
                let v = if in_square { 255 } else { 0 };
                bgra.extend_from_slice(&[(x % 256) as u8, (y % 256) as u8, v, 255]);
            }
        }
        Frame::new(width, height, bgra).unwrap()
    }

    #[test]
    fn first_picture_is_whole_then_only_what_changed() {
        let mut enc = Encoder::new(80);
        let all = enc.encode(picture(200, 100, 0));
        assert_eq!(all.len(), 4 * 2, "200x100 is 4 x 2 tiles");
        assert!(
            enc.encode(picture(200, 100, 0)).is_empty(),
            "nothing changed"
        );
        // The square moved within the first tile row, columns 0 and 1.
        let moved = enc.encode(picture(200, 100, 5));
        let spots: Vec<(u16, u16)> = moved.iter().map(|t| (t.x, t.y)).collect();
        assert_eq!(spots, vec![(0, 0), (64, 0)]);
        // A new size sends everything again; the edge tiles are smaller.
        let resized = enc.encode(picture(70, 70, 5));
        assert_eq!(resized.len(), 4);
        assert!(resized.iter().any(|t| t.width == 6 && t.height == 6));
    }

    #[test]
    fn flat_tiles_are_one_colour_and_the_canvas_gets_close_to_the_picture() {
        let mut bgra = vec![0u8; 128 * 64 * 4];
        for p in bgra.chunks_exact_mut(4) {
            p.copy_from_slice(&[30, 20, 10, 255]); // B G R A
        }
        let flat = Frame::new(128, 64, bgra).unwrap();
        let tiles = Encoder::new(80).encode(flat);
        assert!(
            tiles
                .iter()
                .all(|t| t.data == TileData::Solid([10, 20, 30, 255]))
        );

        let pic = picture(150, 90, 3);
        let tiles = Encoder::new(90).encode(pic.clone());
        let mut canvas = Canvas::new(150, 90);
        canvas.apply(&tiles).unwrap();
        // JPEG is lossy: compare loosely, channel by channel (RGBA vs BGRA).
        let mut worst = 0;
        for (c, f) in canvas.rgba.chunks_exact(4).zip(pic.bgra.chunks_exact(4)) {
            for (a, b) in [(c[0], f[2]), (c[1], f[1]), (c[2], f[0])] {
                worst = worst.max(a.abs_diff(b));
            }
            assert_eq!(c[3], 255);
        }
        assert!(worst < 60, "worst channel error {worst}");
    }

    #[test]
    fn bad_tiles_are_refused() {
        let mut canvas = Canvas::new(64, 64);
        let outside = Tile {
            x: 32,
            y: 0,
            width: 64,
            height: 64,
            data: TileData::Solid([0; 4]),
        };
        assert!(canvas.apply(&[outside]).is_err());
        let broken = Tile {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
            data: TileData::Jpeg(vec![1, 2, 3]),
        };
        assert!(canvas.apply(&[broken]).is_err());
    }

    #[test]
    fn strided_rows_lose_their_padding() {
        let data = [1, 2, 3, 4, 9, 9, 5, 6, 7, 8, 9, 9];
        let f = Frame::from_strided(1, 2, 6, &data).unwrap();
        assert_eq!(f.bgra, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(Frame::from_strided(2, 2, 6, &data).is_none());
        assert!(Frame::new(2, 2, vec![0; 3]).is_none());
    }
}
