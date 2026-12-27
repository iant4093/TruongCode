//! Direct, quiet Kitty graphics. Send only re-sampled RGB, in bounded APCs.
//! No shared memory, filenames, image metadata, device probes or replies.
use super::Tile;
use opencode_core::image::encode_base64;
use std::io::{self, Write};

pub(super) fn delete(out: &mut impl Write, id: u32) -> io::Result<()> {
    write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

fn pixels(tile: &Tile) -> (u32, u32, String) {
    let crop = tile.crop;
    let (width, height) = (u32::from(crop.width), u32::from(crop.height));
    // Bound one transfer even for Actual pixels and unusually large
    // terminals. Prompt tiles never upload a viewer-size bitmap.
    let limit = if tile.viewer { 480 } else { 96 };
    let longest = width.max(height).max(limit);
    let w = (width * limit).div_ceil(longest);
    let h = (height * limit).div_ceil(longest);
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        let sy = u32::from(crop.y) + ((2 * y + 1) * height) / (2 * h);
        for x in 0..w {
            let sx = u32::from(crop.x) + ((2 * x + 1) * width) / (2 * w);
            let [r, g, b, a] = tile.image.pixels.get_pixel(sx, sy).0;
            let alpha = u16::from(a);
            for (value, base) in [r, g, b].into_iter().zip(tile.background) {
                rgb.push(
                    ((u16::from(value) * alpha + u16::from(base) * (255 - alpha) + 127) / 255)
                        as u8,
                );
            }
        }
    }
    (w, h, encode_base64(&rgb))
}

pub(super) fn place(out: &mut impl Write, id: u32, tile: &Tile) -> io::Result<()> {
    let area = tile.area;
    let (width, height, data) = pixels(tile);
    // Keep the insertion point chosen by Ratatui, even for a hidden cursor.
    write!(out, "\x1b7\x1b[{};{}H", area.y + 1, area.x + 1)?;
    let result = (|| -> io::Result<()> {
        let mut parts = data.as_bytes().chunks(4096).peekable();
        let mut first = true;
        while let Some(chunk) = parts.next() {
            if first {
                first = false;
                write!(
                    out,
                    "\x1b_Ga=T,f=24,t=d,s={width},v={height},i={id},c={},r={},C=1,z=1,",
                    area.width, area.height
                )?;
            } else {
                out.write_all(b"\x1b_G")?;
            }
            write!(out, "q=2,m={};", u8::from(parts.peek().is_some()))?;
            out.write_all(chunk)?;
            out.write_all(b"\x1b\\")?;
        }
        Ok(())
    })();
    if result.is_err() {
        // Terminate a possible partial APC before terminal guard cleanup.
        let _ = out.write_all(b"\x1b\\");
    }
    result.and(out.write_all(b"\x1b8"))
}
