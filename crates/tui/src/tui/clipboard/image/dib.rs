//! Strict packed Windows DIBs. Read little-endian fields from bytes so
//! clipboard alignment, color tables and untrusted offsets cannot affect us.
use super::{dimensions, Result, INVALID, MAX_BITMAP, TOO_LARGE};
use image::{DynamicImage, RgbaImage};

pub(super) fn decode(input: &[u8]) -> Result<DynamicImage> {
    if input.len() > MAX_BITMAP {
        return Err(TOO_LARGE);
    }
    let word = |offset: usize| -> Result<u16> {
        let bytes = input.get(offset..offset + 2).ok_or(INVALID)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    };
    let dword = |offset: usize| -> Result<u32> {
        let bytes = input.get(offset..offset + 4).ok_or(INVALID)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };
    let header = dword(0)? as usize;
    if !matches!(header, 40 | 108 | 124)
        || input.len() < header
        || word(12)? != 1
        || dword(32)? != 0
        || (header == 124 && (dword(112)? != 0 || dword(116)? != 0))
    {
        return Err(INVALID);
    }
    let width = dword(4)?;
    let signed_height = dword(8)? as i32;
    let height = signed_height.unsigned_abs();
    dimensions(width, height)?;
    let bpp = word(14)?;
    let (offset, alpha) = match (dword(16)?, bpp) {
        // BI_RGB: 32-bit pixel byte 4 is reserved and often zero.
        (0, 24 | 32) => (header, false),
        // BI_BITFIELDS: only ordinary byte-aligned BGR(A) is accepted.
        // BITMAPINFOHEADER stores three DWORD masks after the header.
        (3, 32) if dword(40)? == 0xff0000 && dword(44)? == 0xff00 && dword(48)? == 0xff => {
            if header == 40 {
                (52, false)
            } else {
                match dword(52)? {
                    0 => (header, false),
                    0xff000000 => (header, true),
                    _ => return Err(INVALID),
                }
            }
        }
        _ => return Err(INVALID),
    };
    // dimensions() bounds every row, product and offset even for 32-bit usize.
    let pixel_bytes = usize::from(bpp / 8);
    let row_len = width as usize * pixel_bytes;
    let stride = row_len.next_multiple_of(4);
    let size = stride * height as usize;
    let declared = dword(20)? as usize;
    if declared != 0 && declared != size {
        return Err(INVALID);
    }
    let rows = input.get(offset..offset + size).ok_or(INVALID)?;
    let mut image = RgbaImage::new(width, height);
    for (y, row) in image.rows_mut().enumerate() {
        let source_y = if signed_height < 0 {
            y
        } else {
            height as usize - 1 - y
        };
        let start = source_y * stride;
        for (out, src) in row.zip(rows[start..start + row_len].chunks_exact(pixel_bytes)) {
            out.0 = [src[2], src[1], src[0], if alpha { src[3] } else { 255 }];
        }
    }
    Ok(DynamicImage::ImageRgba8(image))
}
