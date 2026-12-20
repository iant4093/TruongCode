use super::*;
use image::{Rgba, RgbaImage};
use opencode_core::{agent::UserAttachment, image::decode_base64};

fn encode(format: ImageFormat) -> Vec<u8> {
    let image = RgbaImage::from_pixel(3, 2, Rgba([23, 245, 46, 255]));
    let mut result = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image)
        .into_rgb8()
        .write_to(&mut result, format)
        .unwrap();
    result.into_inner()
}

fn staged(source: Source) -> RgbaImage {
    let staged = prepare(source, MAX_MESSAGE_IMAGE_BYTES).unwrap();
    let UserAttachment::Image(file) = staged.attachment() else {
        panic!("expected a PNG")
    };
    assert_eq!(file.media_type, "image/png");
    assert_eq!(file.name.as_deref(), Some("clipboard.png"));
    let bytes = decode_base64(&file.data).unwrap();
    assert!(!bytes.windows(7).any(|chunk| chunk == b"private"));
    image::load_from_memory(&bytes).unwrap().into_rgba8()
}

#[test]
fn reencodes_png_and_jpeg_without_native_padding_or_metadata() {
    let mut png = encode(ImageFormat::Png);
    png.extend_from_slice(b"private text/html file:///other");
    let pixels = staged(Source::Png(png));
    assert_eq!(pixels.dimensions(), (3, 2));
    assert_eq!(pixels.get_pixel(0, 0).0, [23, 245, 46, 255]);
    let jpeg = staged(Source::Jpeg(encode(ImageFormat::Jpeg)));
    assert_eq!(jpeg.dimensions(), (3, 2));
    assert_eq!(jpeg.get_pixel(0, 0).0[3], 255);
}

#[test]
fn rejects_dimension_overflow_truncated_streams_and_paste_budget_excess() {
    assert_eq!(dimensions(4096, 4096), Ok(()));
    for (w, h) in [
        (0, 1),
        (1, 0),
        (8193, 1),
        (1, 8193),
        (8192, 2049),
        (u32::MAX, u32::MAX),
    ] {
        assert!(dimensions(w, h).is_err());
    }
    let png = encode(ImageFormat::Png);
    for prefix in 0..png.len() {
        assert!(prepare(Source::Png(png[..prefix].to_vec()), 4096).is_err());
    }
    assert_eq!(prepare(Source::Png(png.clone()), 16).err(), Some(TOO_LARGE));
    assert!(prepare(Source::Jpeg(png), 4096).is_err());
    let mut jpeg = encode(ImageFormat::Jpeg);
    jpeg.pop();
    assert!(prepare(Source::Jpeg(jpeg), 4096).is_err());
    assert!(prepare(Source::Png(b"file:///private".to_vec()), 4096).is_err());
    let mut malformed = vec![0u8; 8];
    malformed.extend_from_slice(&u32::MAX.to_be_bytes());
    malformed.extend_from_slice(b"\0\0\0\0IEND\xaeB\x60\x82");
    assert!(!png_complete(&malformed));
    assert_eq!(
        prepare(Source::Png(vec![0; MAX_MESSAGE_IMAGE_BYTES + 1]), 4096).err(),
        Some(TOO_LARGE)
    );
}

fn dib_fixture(header: usize, bpp: u16, signed_height: i32) -> Vec<u8> {
    let mut bytes = vec![0; header];
    bytes[0..4].copy_from_slice(&(header as u32).to_le_bytes());
    bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
    bytes[8..12].copy_from_slice(&signed_height.to_le_bytes());
    bytes[12..14].copy_from_slice(&1u16.to_le_bytes());
    bytes[14..16].copy_from_slice(&bpp.to_le_bytes());
    bytes.extend_from_slice(&[30, 20, 10, 0, 60, 50, 40, 150]);
    bytes
}

#[test]
fn windows_dibs_respect_padding_top_down_bottom_up_and_alpha_masks() {
    for bpp in [24, 32] {
        let image = staged(Source::Dib(dib_fixture(40, bpp, 2)));
        assert_eq!(image.get_pixel(0, 0).0, [40, 50, 60, 255]);
        assert_eq!(image.get_pixel(0, 1).0, [10, 20, 30, 255]);
    }
    let mut dib = dib_fixture(124, 32, -2);
    dib[16..20].copy_from_slice(&3u32.to_le_bytes());
    for (offset, mask) in [
        (40, 0xff0000u32),
        (44, 0xff00),
        (48, 0xff),
        (52, 0xff000000),
    ] {
        dib[offset..offset + 4].copy_from_slice(&mask.to_le_bytes());
    }
    let pixels = staged(Source::Dib(dib.clone()));
    assert_eq!(pixels.get_pixel(0, 0).0, [10, 20, 30, 0]);
    assert_eq!(pixels.get_pixel(0, 1).0, [40, 50, 60, 150]);
    dib[48] = 0x0f;
    assert!(dib::decode(&dib).is_err());
}

#[test]
fn windows_dibs_reject_unsafe_headers_before_allocating() {
    let dib = dib_fixture(124, 32, 2);
    for prefix in 0..dib.len() {
        assert!(dib::decode(&dib[..prefix]).is_err());
    }
    for (offset, value) in [
        (0, 0u32),
        (4, u32::MAX),
        (8, i32::MIN as u32),
        (12, 0),
        (16, 5),
        (20, 128),
        (32, 2),
        (112, 4),
        (116, 4),
    ] {
        let mut bad = dib.clone();
        bad[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert!(dib::decode(&bad).is_err());
    }
}

fn tiff_fixture(little: bool) -> Vec<u8> {
    let short = |n: u16| {
        if little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        }
    };
    let long = |n: u32| {
        if little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        }
    };
    let mut data = if little {
        b"II".to_vec()
    } else {
        b"MM".to_vec()
    };
    data.extend(short(42));
    data.extend(long(8));
    let entries = [
        (256, 4, 1, 1),
        (257, 4, 1, 2),
        (258, 3, 4, 0),
        (259, 3, 1, 1),
        (262, 3, 1, 2),
        (273, 4, 2, 8),
        (277, 3, 1, 4),
        (278, 4, 1, 1),
        (279, 4, 2, 16),
        (338, 3, 1, 1),
    ];
    data.extend(short(entries.len() as u16));
    let end = 14 + entries.len() as u32 * 12;
    for (tag, kind, count, value) in entries {
        data.extend(short(tag));
        data.extend(short(kind));
        data.extend(long(count));
        if count > 1 {
            data.extend(long(end + value));
        } else if kind == 3 {
            data.extend(short(value as u16));
            data.extend([0u8; 2]);
        } else {
            data.extend(long(value));
        }
    }
    data.extend(long(0));
    for _ in 0..4 {
        data.extend(short(8));
    }
    for x in [end + 24, end + 28, 4, 4] {
        data.extend(long(x));
    }
    data.extend([128, 64, 0, 128, 1, 3, 4, 255]);
    data
}

#[test]
fn mac_tiff_checks_byte_order_strips_alpha_and_every_offset() {
    for little in [false, true] {
        let data = tiff_fixture(little);
        let image = staged(Source::Tiff(data.clone()));
        assert_eq!(image.get_pixel(0, 0).0, [255, 128, 0, 128]);
        assert_eq!(image.get_pixel(0, 1).0, [1, 3, 4, 255]);
        for prefix in 0..data.len() {
            assert!(tiff::decode(&data[..prefix]).is_err());
        }
        for offset in [
            4,
            8,
            10 + 8,
            10 + 2 * 12 + 4,
            10 + 3 * 12 + 8,
            10 + 5 * 12 + 8,
            10 + 10 * 12,
            data.len() - 24,
        ] {
            let mut corrupt = data.clone();
            corrupt[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(tiff::decode(&corrupt).is_err(), "offset {offset}");
        }
    }
}

#[tokio::test]
async fn mock_worker_limits_concurrency_and_releases_slot_on_completion() {
    static SLOTS: Semaphore = Semaphore::const_new(1);
    let (began, started) = oneshot::channel();
    let (done, wait) = std::sync::mpsc::channel();
    let timeout = Duration::from_secs(10);
    let first = tokio::spawn(read_with(&SLOTS, timeout, 4096, move |_| {
        let _ = began.send(());
        wait.recv_timeout(timeout).unwrap();
        Ok(Source::Png(encode(ImageFormat::Png)))
    }));
    tokio::time::timeout(timeout, started)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        read_with(&SLOTS, timeout, 4096, |_| panic!("second read"))
            .await
            .err(),
        Some(BUSY)
    );
    first.abort();
    assert!(first.await.is_err());
    assert_eq!(SLOTS.available_permits(), 0);
    done.send(()).unwrap();
    drop(
        tokio::time::timeout(timeout, SLOTS.acquire())
            .await
            .unwrap()
            .unwrap(),
    );
    assert!(read_with(&SLOTS, timeout, 4096, |_| Ok(Source::Png(encode(
        ImageFormat::Png
    ))))
    .await
    .is_ok());
    assert_eq!(
        read_with(&SLOTS, Duration::ZERO, 4096, |_| panic!("expired read"))
            .await
            .err(),
        Some(TIMEOUT_MESSAGE)
    );
}
