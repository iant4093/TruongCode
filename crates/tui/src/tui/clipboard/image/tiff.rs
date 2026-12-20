//! Clipboard TIFF fallback for native macOS bitmaps. Only read a single
//! uncompressed, interleaved 8-bit RGB(A) image. Do not hand untrusted TIFF
//! directories, compressed data or linked profiles to an allocating codec.
use super::{dimensions, Result, INVALID, MAX_BITMAP, MAX_SIDE, TOO_LARGE};
use image::{DynamicImage, RgbImage, RgbaImage};

struct Directory<'a> {
    bytes: &'a [u8],
    little: bool,
    start: usize,
    count: usize,
}

impl<'a> Directory<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        if bytes.len() > MAX_BITMAP {
            return Err(TOO_LARGE);
        }
        let little = match bytes.get(..4) {
            Some(b"II*\0") => true,
            Some(b"MM\0*") => false,
            _ => return Err(INVALID),
        };
        let mut dir = Self {
            bytes,
            little,
            start: 0,
            count: 0,
        };
        let offset = dir.long(4)? as usize;
        dir.count = dir.short(offset)? as usize;
        if offset < 8 || dir.count > 256 {
            return Err(INVALID);
        }
        dir.start = offset + 2;
        if dir.long(dir.start + dir.count * 12)? != 0 {
            return Err(INVALID);
        }
        Ok(dir)
    }

    fn field<const N: usize>(&self, at: usize) -> Result<[u8; N]> {
        self.bytes
            .get(at..)
            .and_then(|tail| tail.first_chunk::<N>())
            .copied()
            .ok_or(INVALID)
    }

    fn short(&self, at: usize) -> Result<u16> {
        let field = self.field(at)?;
        Ok(if self.little {
            u16::from_le_bytes(field)
        } else {
            u16::from_be_bytes(field)
        })
    }

    fn long(&self, at: usize) -> Result<u32> {
        let field = self.field(at)?;
        Ok(if self.little {
            u32::from_le_bytes(field)
        } else {
            u32::from_be_bytes(field)
        })
    }

    /// Read only the expected count of SHORT or LONG values for this tag.
    /// Tiny fields occupy the directory entry itself, larger arrays use
    /// absolute offsets. Never allocate based on a clipboard count.
    fn values(&self, tag: u16, expected: usize) -> Result<Option<Vec<u32>>> {
        let mut found = None;
        for index in 0..self.count {
            let entry = self.start + index * 12;
            if self.short(entry)? != tag {
                continue;
            }
            if found.is_some()
                || expected > MAX_SIDE as usize
                || self.long(entry + 4)? as usize != expected
            {
                return Err(INVALID);
            }
            let width = match self.short(entry + 2)? {
                3 => 2,
                4 => 4,
                _ => return Err(INVALID),
            };
            let at = if width * expected <= 4 {
                entry + 8
            } else {
                self.long(entry + 8)? as usize
            };
            if self
                .bytes
                .get(at..)
                .is_none_or(|tail| tail.len() < expected * width)
            {
                return Err(INVALID);
            }
            let mut values = Vec::with_capacity(expected);
            for i in 0..expected {
                let position = at + i * width;
                values.push(if width == 2 {
                    u32::from(self.short(position)?)
                } else {
                    self.long(position)?
                });
            }
            found = Some(values);
        }
        Ok(found)
    }

    fn number(&self, tag: u16, fallback: u32) -> Result<u32> {
        Ok(self.values(tag, 1)?.map_or(fallback, |fields| fields[0]))
    }
}

pub(super) fn decode(input: &[u8]) -> Result<DynamicImage> {
    let dir = Directory::parse(input)?;
    let width = dir.number(256, 0)?;
    let height = dir.number(257, 0)?;
    dimensions(width, height)?;
    let channels = dir.number(277, 1)? as usize;
    if !matches!(channels, 3 | 4)
        || dir.number(259, 1)? != 1 // compression
        || dir.number(262, 0)? != 2 // RGB
        || dir.number(274, 1)? != 1 // top-left
        || dir.number(284, 1)? != 1 // contiguous
        || dir.values(258, channels)?.is_none_or(|bits| bits.iter().any(|&v| v != 8))
        || dir.values(339, channels)?.is_some_and(|formats| formats.iter().any(|&v| v != 1))
    {
        return Err(INVALID);
    }
    let alpha = dir.number(338, 0)?;
    if !matches!((channels, alpha), (3, 0) | (4, 1 | 2)) {
        return Err(INVALID);
    }
    let rows = dir.number(278, height)?.min(height);
    if rows == 0 {
        return Err(INVALID);
    }
    let strips = height.div_ceil(rows) as usize;
    let offsets = dir.values(273, strips)?.ok_or(INVALID)?;
    let lengths = dir.values(279, strips)?.ok_or(INVALID)?;
    let mut pixels = Vec::new();
    let mut left = height;
    for (offset, length) in offsets.into_iter().zip(lengths) {
        let count = rows.min(left);
        left -= count;
        let expected = width as usize * count as usize * channels;
        if length as usize != expected {
            return Err(INVALID);
        }
        let strip = input
            .get(offset as usize..)
            .and_then(|tail| tail.get(..expected))
            .ok_or(INVALID)?;
        pixels.extend_from_slice(strip);
    }
    if channels == 3 {
        return RgbImage::from_raw(width, height, pixels)
            .map(DynamicImage::ImageRgb8)
            .ok_or(INVALID);
    }
    if alpha == 1 {
        // TIFF associated alpha uses premultiplied channels, PNG does not.
        for pixel in pixels.chunks_exact_mut(4) {
            let a = u32::from(pixel[3]);
            for color in &mut pixel[..3] {
                *color = if a == 0 {
                    0
                } else {
                    ((u32::from(*color) * 255 + a / 2) / a).min(255) as u8
                };
            }
        }
    }
    RgbaImage::from_raw(width, height, pixels)
        .map(DynamicImage::ImageRgba8)
        .ok_or(INVALID)
}
