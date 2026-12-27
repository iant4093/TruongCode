use super::*;
use image::{Rgba, RgbaImage};
use opencode_core::image::decode_base64;

fn tile(pixels: RgbaImage) -> Tile {
    let (w, h) = pixels.dimensions();
    Tile {
        image: Arc::new(Thumbnail {
            original: (w, h),
            pixels,
            still: Some(blake3::hash(b"image")),
            animation: None,
        }),
        size: Size::new(100, 30),
        area: Rect::new(3, 7, 48, 14),
        crop: Rect::new(0, 0, w as u16, h as u16),
        viewer: true,
        background: [15, 20, 25],
    }
}

fn chunks(out: &[u8]) -> Vec<u8> {
    let stream = std::str::from_utf8(out).unwrap();
    let mut chunks = stream.split("\x1b_G").skip(1).peekable();
    let mut data = String::new();
    while let Some(chunk) = chunks.next() {
        let (packet, _) = chunk.split_once("\x1b\\").unwrap();
        let (header, payload) = packet.split_once(';').unwrap();
        assert!(header.ends_with(if chunks.peek().is_some() {
            "q=2,m=1"
        } else {
            "q=2,m=0"
        }));
        if !data.is_empty() {
            assert!(header.starts_with("q=2,"));
        }
        assert!(payload.len() <= 4096);
        if chunks.peek().is_some() {
            assert_eq!(payload.len(), 4096);
        }
        data.push_str(payload);
    }
    decode_base64(&data).unwrap()
}

#[test]
fn uploads_only_the_visible_rgb_and_blends_transparency_without_revealing_hidden_color() {
    let mut image = RgbaImage::from_pixel(5, 4, Rgba([1, 2, 3, 255]));
    image.put_pixel(1, 2, Rgba([240, 30, 20, 255]));
    image.put_pixel(2, 2, Rgba([127, 182, 66, 0]));
    image.put_pixel(3, 2, Rgba([115, 120, 125, 128]));
    let mut t = tile(image);
    t.crop = Rect::new(1, 2, 3, 1);
    let mut out = Vec::new();
    wire::place(&mut out, 17, &t).unwrap();
    assert!(out
        .starts_with(b"\x1b7\x1b[8;4H\x1b_Ga=T,f=24,t=d,s=3,v=1,i=17,c=48,r=14,C=1,z=1,q=2,m=0;"));
    assert!(out.ends_with(b"\x1b\\\x1b8"));
    assert_eq!(chunks(&out), [240, 30, 20, 15, 20, 25, 65, 70, 75]);
}

#[test]
fn viewer_stream_and_thumbnail_stay_bounded_for_a_large_staged_image() {
    let mut t = tile(RgbaImage::from_pixel(1600, 1200, Rgba([37, 41, 43, 255])));
    for (viewer, width, height) in [(true, 480, 360), (false, 96, 72)] {
        t.viewer = viewer;
        let mut out = Vec::new();
        wire::place(&mut out, 3, &t).unwrap();
        let data = chunks(&out);
        assert_eq!(data.len(), width * height * 3);
        assert!(data.chunks_exact(3).all(|px| px == [37, 41, 43]));
        assert!(out.len() < 1024 * 1024);
    }
}

#[test]
fn redraw_is_quiet_and_each_owned_placement_expires_on_resize_clear_or_handoff() {
    let owned: Slots = Default::default();
    let mut screen = Screen::default();
    let mut t = tile(RgbaImage::new(5, 4));
    let mut out = Vec::new();
    let update = |screen: &mut Screen, out: &mut Vec<u8>, t: &Tile| {
        screen.update(out, std::slice::from_ref(t), &owned).unwrap();
    };
    update(&mut screen, &mut out, &t);
    let first = owned[0].load(Ordering::Relaxed);
    assert_ne!(first, 0);
    out.clear();
    update(&mut screen, &mut out, &t);
    assert!(out.is_empty());
    t.size.width += 1;
    update(&mut screen, &mut out, &t);
    assert!(out.starts_with(format!("\x1b_Ga=d,d=I,i={first},q=2\x1b\\").as_bytes()));
    out.clear();
    let second = owned[0].load(Ordering::Relaxed);
    clear(&mut out, &owned).unwrap();
    clear(&mut out, &owned).unwrap();
    assert_eq!(
        out,
        format!("\x1b_Ga=d,d=I,i={second},q=2\x1b\\").as_bytes()
    );
    out.clear();
    update(&mut screen, &mut out, &t);
    assert!(out.starts_with(b"\x1b7"));
    out.clear();
    drop(t);
    screen.update(&mut out, &[], &owned).unwrap();
    assert!(out.starts_with(b"\x1b_Ga=d,d=I,i="));
    assert_eq!(owned[0].load(Ordering::Relaxed), 0);
}

#[test]
fn short_write_closes_apc_and_keeps_only_the_failed_transfer_id_for_cleanup() {
    #[derive(Default)]
    struct ShortWrite(Vec<u8>, bool);
    impl Write for ShortWrite {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > 16 && !self.1 && bytes.iter().all(u8::is_ascii_alphanumeric) {
                self.1 = true;
                return Err(io::Error::other("simulated PTY failure"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let owned: Slots = Default::default();
    let mut screen = Screen::default();
    let t = tile(RgbaImage::from_pixel(48, 36, Rgba([0, 0, 0, 255])));
    let mut out = ShortWrite::default();
    assert!(screen.update(&mut out, &[t], &owned).is_err());
    assert!(out.0.ends_with(b"\x1b\\\x1b8"));
    let id = owned[0].load(Ordering::Relaxed);
    assert_ne!(id, 0);
    out.0.clear();
    clear(&mut out, &owned).unwrap();
    assert_eq!(out.0, format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\").as_bytes());
}
