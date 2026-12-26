use super::*;
use image::{codecs::gif::GifEncoder, Delay, Frame, Rgba, RgbaImage};
use opencode_core::image::encode_base64;

fn frame(value: u8, delay: u32) -> Frame {
    Frame::from_parts(
        RgbaImage::from_pixel(8, 6, Rgba([value, 0, 0, 255])),
        0,
        0,
        Delay::from_numer_denom_ms(delay, 1),
    )
}

fn gif(count: u8) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        for i in 0..count {
            encoder.encode_frame(frame(i, 80)).unwrap();
        }
    }
    bytes
}

#[test]
fn gif_identifies_real_motion_and_requires_the_exact_admitted_source() {
    let single = gif(1);
    assert!(identity("image/gif", &single).is_none());
    let bytes = gif(3);
    let data = encode_base64(&bytes);
    let id = super::super::decode("image/gif", &data)
        .unwrap()
        .animation
        .unwrap();
    let clip = decode("image/gif", &data, id, || true).unwrap();
    assert_eq!(clip.frames.len(), 3);
    for (index, (preview, duration)) in clip.frames.iter().enumerate() {
        assert_eq!(preview.original, (8, 6));
        assert_eq!(preview.pixels.get_pixel(0, 0)[0], index as u8);
        assert_eq!(*duration, Duration::from_millis(80));
    }
    assert!(decode("image/gif", &encode_base64(&gif(4)), id, || true).is_err());
    assert!(decode("image/png", &data, id, || true).is_err());
    assert!(decode("image/gif", &data, id, || false).is_err());
    for length in 0..bytes.len() {
        let _ = identity("image/gif", &bytes[..length]);
    }
}

#[test]
fn animation_rejects_overflow_unbounded_work_and_discarded_requests() {
    let calls = std::cell::Cell::new(0);
    let frames = || {
        Frames::new(Box::new(std::iter::from_fn(|| {
            calls.set(calls.get() + 1);
            Some(Ok(frame(3, 0)))
        })))
    };
    assert!(collect((u32::MAX, 6), frames(), || true, None).is_err());
    assert_eq!(calls.get(), 0);
    assert!(collect((8, 6), frames(), || calls.get() < 2, None).is_err());
    assert_eq!(calls.get(), 2);
    calls.set(0);
    assert!(matches!(
        collect((8, 6), frames(), || true, None),
        Err(LIMITED)
    ));
    assert!(calls.get() <= MAX_FRAMES + 1);
    let long = Frames::new(Box::new(
        [Ok(frame(1, 180_000)), Ok(frame(2, 1))].into_iter(),
    ));
    assert!(matches!(collect((8, 6), long, || true, None), Err(LIMITED)));
    let short = Frames::new(Box::new([Ok(frame(1, 0)), Ok(frame(2, 1))].into_iter()));
    let clip = collect((8, 6), short, || true, None).unwrap();
    assert_eq!(clip.frames[0].1, Duration::from_millis(100));
    assert_eq!(clip.frames[1].1, Duration::from_millis(40));
    let tiny = Frames::new(Box::new(std::iter::once(Ok(frame(1, 1)))));
    assert!(collect((100, 100), tiny, || true, None).is_err());
    assert!(identity("image/png", b"\x89PNG\r\n\x1a\n\xff\xff\xff\xfftest").is_none());
}

// Two 2×1, opaque red-channel test frames, held for 80 and 160 ms.
fn animated_webp() -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, name: &[u8], data: &[u8]) {
        out.extend(name);
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        if !data.len().is_multiple_of(2) {
            out.push(0);
        }
    }
    let mut bytes = b"RIFF\0\0\0\0WEBP".to_vec();
    chunk(&mut bytes, b"VP8X", &[2, 0, 0, 0, 1, 0, 0, 0, 0, 0]);
    chunk(&mut bytes, b"ANIM", &[0, 0, 0, 0, 3, 0]);
    for (value, delay) in [(25, 80), (200, 160)] {
        let still = RgbaImage::from_pixel(2, 1, Rgba([value, 0, 0, 255]));
        let mut output = Cursor::new(Vec::<u8>::new());
        still
            .write_to(&mut output, image::ImageFormat::WebP)
            .unwrap();
        let mut frame = vec![0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, delay, 0, 0, 2];
        frame.extend(&output.get_ref()[12..]);
        chunk(&mut bytes, b"ANMF", &frame);
    }
    let size = bytes.len() as u32 - 8;
    bytes[4..8].copy_from_slice(&size.to_le_bytes());
    bytes
}

#[test]
fn apng_and_webp_decode_distinct_frames_and_honor_their_timing() {
    // Equivalent APNG with one IDAT, one fdAT, no profile, 8-bit RGBA.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAACGFjVEwAAAACAAAAAPONk3AAAAAaZmNUTAAAAAAAAAACAAAAAQAAAAAAAAAAAAgAZAAAtnAyIgAAAA5JREFUeJxjkGRg+A/CAAcvAjGRtWXzAAAAGmZjVEwAAAABAAAAAgAAAAEAAAAAAAAAAAAQAGQAAH2TBLUAAAASZmRBVAAAAAJ4nGM4wcDwH4QBD2MDj4G4DIoAAAAASUVORK5CYII=";
    for (mime, data) in [
        ("image/png", png.to_string()),
        ("image/webp", encode_base64(&animated_webp())),
    ] {
        let still = super::super::decode(mime, &data).unwrap();
        let clip = decode(mime, &data, still.animation.unwrap(), || true).unwrap();
        assert_eq!(clip.frames.len(), 2);
        assert_eq!(
            clip.loops,
            if mime == "image/webp" { Some(3) } else { None }
        );
        for ((thumb, delay), (red, ms)) in clip.frames.iter().zip([(25, 80), (200, 160)]) {
            assert_eq!(thumb.original, (2, 1));
            assert_eq!(thumb.pixels.get_pixel(0, 0)[0], red);
            assert_eq!(*delay, Duration::from_millis(ms));
        }
    }
}
