//! Downsample directly from a planar progressive 8-bit frame. At most
//! sixteen source samples per output pixel, without a full-size RGB copy.
use super::Thumbnail;
use image::{Rgba, RgbaImage};
use rust_h264::{decoder::Frame, nal::SpsInfo};

pub(super) fn thumbnail(frame: &Frame, info: &SpsInfo) -> Option<Thumbnail> {
    let (w, h) = (frame.width, frame.height);
    let original = (w, h);
    if original != (info.width, info.height)
        || w == 0
        || h == 0
        || frame.bit_depth != 8
        || frame.chroma_width() * 2 != w
        || frame.chroma_height() * 2 != h
    {
        return None;
    }
    let area = w.checked_mul(h)? as usize;
    if frame.y.len() != area || frame.u.len() != area / 4 || frame.v.len() != area / 4 {
        return None;
    }
    let (width, height) = if w <= 96 && h <= 64 {
        (w, h)
    } else if u64::from(w) * 64 >= u64::from(h) * 96 {
        (96, (h * 96 / w).max(1))
    } else {
        ((w * 64 / h).max(1), 64)
    };
    let hd = info.matrix == 1 || (info.matrix == 2 && h >= 720);
    let convert = Matrix::new(hd, info.full_range);
    let pixels = RgbaImage::from_fn(width, height, |x, y| {
        let (mut luma, mut u, mut v) = (0, 0, 0);
        let mut n = 0;
        for sy in taps(y, h, height) {
            for sx in taps(x, w, width) {
                let i = (sy * w + sx) as usize;
                let uv = ((sy / 2) * (w / 2) + sx / 2) as usize;
                luma += i32::from(frame.y[i]);
                u += i32::from(frame.u[uv]);
                v += i32::from(frame.v[uv]);
                n += 1;
            }
        }
        convert.rgb(luma / n, u / n, v / n)
    });
    Some(Thumbnail {
        original,
        pixels,
        animation: None,
        still: None,
    })
}

fn taps(i: u32, extent: u32, count: u32) -> impl Iterator<Item = u32> {
    let start = i * extent / count;
    let size = (i + 1) * extent / count - start;
    let n = size.min(4);
    (0..n).map(move |t| start + (2 * t + 1) * size / (2 * n))
}

// ITU-R BT.601 and BT.709 inverse transforms, scaled by 256.
struct Matrix {
    offset: i32,
    gain: i32,
    chroma: [i32; 4],
}

impl Matrix {
    fn new(hd: bool, full: bool) -> Self {
        Self {
            offset: if full { 0 } else { 16 },
            gain: if full { 256 } else { 298 },
            chroma: match (hd, full) {
                (false, false) => [409, 100, 208, 516],
                (true, false) => [459, 55, 136, 541],
                (false, true) => [359, 88, 183, 454],
                (true, true) => [403, 48, 120, 475],
            },
        }
    }

    fn rgb(&self, y: i32, u: i32, v: i32) -> Rgba<u8> {
        let [rv, gu, gv, bu] = self.chroma;
        let luma = (y - self.offset) * self.gain + 128;
        let (u, v) = (u - 128, v - 128);
        let channel = |chroma: i32| ((luma + chroma) >> 8i32).clamp(0, 255) as u8;
        Rgba([
            channel(rv * v),
            channel(-gu * u - gv * v),
            channel(bu * u),
            255,
        ])
    }
}

#[test]
fn color_ranges_and_sampling_stay_within_the_source() {
    for hd in [true, false] {
        for full in [true, false] {
            let matrix = Matrix::new(hd, full);
            assert_eq!(
                matrix.rgb(if full { 0 } else { 16 }, 128, 128),
                Rgba([0, 0, 0, 255])
            );
            assert_eq!(
                matrix.rgb(if full { 255 } else { 235 }, 128, 128),
                Rgba([255, 255, 255, 255])
            );
        }
    }
    for (extent, count) in [(2048, 96), (1080, 64), (100, 96), (8, 8), (12, 1)] {
        for i in 0..count {
            let samples: Vec<_> = taps(i, extent, count).collect();
            assert!((1..=4).contains(&samples.len()));
            assert!(samples
                .iter()
                .all(|&n| (i * extent / count..(i + 1) * extent / count).contains(&n)));
        }
    }
}
