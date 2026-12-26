use super::*;

// Original tiny silent four-frame AVC fixture with two red and two blue
// frames and B-frame reordering. No external codec is required for tests.
pub(in crate::tui) const CLIP: &str = concat!(
    "AAAAIGZ0eXBpc29tAAACAGlzb21pc28yYXZjMW1wNDEAAAMsbW9vdgAAAGxtdmhkAAAAAAAAAAAAAAAAAAAD6AAAA+",
    "gAAQAAAQAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAgAAAnt0cmFrAAAAXHRraGQAAAADAAAAAAAAAAAAAAABAAAAAAAAA+gAAAAAAAAAAAAAAAAAAA",
    "AAAAEAAAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAABAAAAAACAAAAAQAAAAAAAkZWR0cwAAABxlbHN0AAAAAAAA",
    "AAEAAAPoAAAgAAABAAAAAAHzbWRpYQAAACBtZGhkAAAAAAAAAAAAAAAAAABAAAAAQABVxAAAAAAALWhkbHIAAAAAAA",
    "AAAHZpZGUAAAAAAAAAAAAAAABWaWRlb0hhbmRsZXIAAAABnm1pbmYAAAAUdm1oZAAAAAEAAAAAAAAAAAAAACRkaW5m",
    "AAAAHGRyZWYAAAAAAAAAAQAAAAx1cmwgAAAAAQAAAV5zdGJsAAAAvnN0c2QAAAAAAAAAAQAAAK5hdmMxAAAAAAAAAA",
    "EAAAAAAAAAAAAAAAAAAAAAACAAEABIAAAASAAAAAAAAAABDExhdmMgbGlieDI2NAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "GP//AAAANGF2Y0MBZAAK/+EAF2dkAAqs2UuwEQAAAwABAAADAAgPEiWWAQAGaOvjyyLA/fj4AAAAABBwYXNwAAAAAQ",
    "AAAAEAAAAUYnRydAAAAAAAAAKgAAAAAAAAABhzdHRzAAAAAAAAAAEAAAAEAAAQAAAAABRzdHNzAAAAAAAAAAEAAAAB",
    "AAAAGGN0dHMAAAAAAAAAAQAAAAQAACAAAAAAHHN0c2MAAAAAAAAAAQAAAAEAAAAEAAAAAQAAACRzdHN6AAAAAAAAAA",
    "AAAAAEAAAAGwAAAAwAAAAcAAAAEQAAABRzdGNvAAAAAAAAAAEAAANcAAAAPXVkdGEAAAA1bWV0YQAAAAAAAAAhaGRs",
    "cgAAAAAAAAAAbWRpcmFwcGwAAAAAAAAAAAAAAAAIaWxzdAAAAAhmcmVlAAAAXG1kYXQAAAAXZYiEABH//ufj/AprKx",
    "HEv01QKM3ptd8AAAAIQZohbEEP/rgAAAAYQYiQgE///urj/MstsBc2CqWqI419blfBAAAADUGaY0nhDyZTAgh//rg=",
);

#[test]
fn selected_avc_plays_in_display_order_with_real_durations() {
    let clip = decode("video/mp4", CLIP, || true).unwrap();
    assert_eq!(clip.loops, Some(1));
    assert_eq!(clip.frames.len(), 4);
    for (i, (image, time)) in clip.frames.iter().enumerate() {
        assert_eq!(image.original, (32, 16));
        assert_eq!(*time, Duration::from_millis(250));
        for p in image.pixels.pixels() {
            let [r, g, b, a] = p.0;
            assert_eq!(a, 255);
            assert!(g < 35);
            assert!(
                if i < 2 {
                    r > 210 && b < 45
                } else {
                    b > 210 && r < 45
                },
                "frame {i} {p:?}"
            );
        }
    }
}

#[test]
fn requires_admitted_media_and_a_live_selection() {
    assert!(decode("audio/mp4", CLIP, || true).is_err());
    assert!(decode("video/mp4", &CLIP[8..], || true).is_err());
    assert!(decode("video/mp4", CLIP, || false).is_err());
    let count = std::cell::Cell::new(0);
    assert!(decode("video/mp4", CLIP, || {
        count.set(count.get() + 1);
        count.get() < 3
    })
    .is_err());
    assert_eq!(count.get(), 3);
}

#[test]
fn require_one_picture_and_checked_lengths_without_new_parameter_sets() {
    assert_eq!(check_packet(&[2, 0x65, 0x80], 1, true), Ok(1));
    assert_eq!(
        check_packet(&[2, 0x41, 0x80, 2, 0x41, 0x40], 1, false),
        Ok(2)
    );
    for bytes in [
        &[2, 0x41, 0x80][..],
        &[2, 0x65, 0x40],
        &[2, 0x65],
        &[0],
        &[2, 0x65, 0x80, 2, 0x65, 0x80],
        &[2, 0x67, 0x80, 2, 0x65, 0x80],
        &[2, 0xe5, 0x80],
    ] {
        assert!(check_packet(bytes, 1, true).is_err());
    }
    assert_eq!(check_packet(&[1, 0x09].repeat(129), 1, false), Err(LIMIT));
    assert_eq!(check_packet(&[0; 4], 5, false), Err(LIMIT));
}

#[test]
fn quicktime_brand_and_table_limits_are_checked_before_decode() {
    let mut mov = decode_base64(CLIP).unwrap();
    mov[8..12].copy_from_slice(b"qt  ");
    let qt = opencode_core::encode_base64(&mov);
    assert_eq!(
        decode("video/quicktime", &qt, || true)
            .unwrap()
            .frames
            .len(),
        4
    );
    assert!(decode("video/mp4", &qt, || true).is_err());
    assert!(inspect_movie(&mov[..mov.len() - 1]).is_err());
    let mut tagged = mov.clone();
    let size = 1024u32 * 1024;
    tagged.extend_from_slice(&size.to_be_bytes());
    tagged.extend_from_slice(b"free");
    tagged.resize(mov.len() + size as usize, 0);
    assert_eq!(inspect_movie(&tagged), Err(LIMIT));
    assert!(inspect_movie(b"\0\0\0\x01moov\xff\xff\xff\xff\xff\xff\xff\xff").is_err());
    assert!(inspect_movie(b"\0\0\0\x07mdat").is_err());
    assert!(inspect_movie(&[mov.as_slice(), b"\0\0\0\x08moof"].concat()).is_err());
}

// The same two solid colors with an original 32 kHz mono track of digital
// silence. Neither the demuxer nor this test opens an output device.
pub(in crate::tui) const SILENT: &str = concat!(
    "AAAAIGZ0eXBpc29tAAACAGlzb21pc28yYXZjMW1wNDEAAAWZbW9vdgAAAGxtdmhkAAAAAAAAAAAAAAAAAAB9AAAAfQ",
    "AAAQAAAQAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAAAAAAAAA",
    "AAAAAAAAAAAAAAAAAwAAAo90cmFrAAAAXHRraGQAAAADAAAAAAAAAAAAAAABAAAAAAAAfQAAAAAAAAAAAAAAAAAAAA",
    "AAAAEAAAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAABAAAAAACAAAAAQAAAAAAAkZWR0cwAAABxlbHN0AAAAAAAA",
    "AAEAAH0AAAAgAAABAAAAAAIHbWRpYQAAACBtZGhkAAAAAAAAAAAAAAAAAABAAAAAQABVxAAAAAAALWhkbHIAAAAAAA",
    "AAAHZpZGUAAAAAAAAAAAAAAABWaWRlb0hhbmRsZXIAAAABsm1pbmYAAAAUdm1oZAAAAAEAAAAAAAAAAAAAACRkaW5m",
    "AAAAHGRyZWYAAAAAAAAAAQAAAAx1cmwgAAAAAQAAAXJzdGJsAAAAvnN0c2QAAAAAAAAAAQAAAK5hdmMxAAAAAAAAAA",
    "EAAAAAAAAAAAAAAAAAAAAAACAAEABIAAAASAAAAAAAAAABDExhdmMgbGlieDI2NAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    "GP//AAAANGF2Y0MBZAAK/+EAF2dkAAqs2UuwEQAAAwABAAADAAgPEiWWAQAGaOvjyyLA/fj4AAAAABBwYXNwAAAAAQ",
    "AAAAEAAAAUYnRydAAAAAAAAAKgAAAAAAAAABhzdHRzAAAAAAAAAAEAAAAEAAAQAAAAABRzdHNzAAAAAAAAAAEAAAAB",
    "AAAAGGN0dHMAAAAAAAAAAQAAAAQAACAAAAAAKHN0c2MAAAAAAAAAAgAAAAEAAAACAAAAAQAAAAIAAAABAAAAAQAAAC",
    "RzdHN6AAAAAAAAAAAAAAAEAAAAGwAAAAwAAAAcAAAAEQAAABxzdGNvAAAAAAAAAAMAAAXJAAAF9AAABjAAAAJZdHJh",
    "awAAAFx0a2hkAAAAAwAAAAAAAAAAAAAAAgAAAAAAAH0AAAAAAAAAAAAAAAABAQAAAAABAAAAAAAAAAAAAAAAAAAAAQ",
    "AAAAAAAAAAAAAAAAAAQAAAAAAAAAAAAAAAAAAAJGVkdHMAAAAcZWxzdAAAAAAAAAABAAB9AAAABAAAAQAAAAAB0W1k",
    "aWEAAAAgbWRoZAAAAAAAAAAAAAAAAAAAfQAAAIEAVcQAAAAAAC1oZGxyAAAAAAAAAABzb3VuAAAAAAAAAAAAAAAAU2",
    "91bmRIYW5kbGVyAAAAAXxtaW5mAAAAEHNtaGQAAAAAAAAAAAAAACRkaW5mAAAAHGRyZWYAAAAAAAAAAQAAAAx1cmwg",
    "AAAAAQAAAUBzdGJsAAAAfnN0c2QAAAAAAAAAAQAAAG5tcDRhAAAAAAAAAAEAAAAAAAAAAAABABAAAAAAfQAAAAAAAD",
    "Zlc2RzAAAAAAOAgIAlAAIABICAgBdAFQAAAAAAfQAAAAP/BYCAgAUSiFblAAaAgIABAgAAABRidHJ0AAAAAAAAfQAA",
    "AAP/AAAAIHN0dHMAAAAAAAAAAgAAACAAAAQAAAAAAQAAAQAAAAA0c3RzYwAAAAAAAAADAAAAAQAAAAEAAAABAAAAAg",
    "AAAAgAAAABAAAAAwAAABgAAAABAAAAFHN0c3oAAAAAAAAABAAAACEAAAAcc3RjbwAAAAAAAAADAAAF8AAABhAAAAZB",
    "AAAAGnNncGQBAAAAcm9sbAAAAAIAAAAB//8AAAAcc2JncAAAAAByb2xsAAAAAQAAACEAAAABAAAAPXVkdGEAAAA1bW",
    "V0YQAAAAAAAAAhaGRscgAAAAAAAAAAbWRpcmFwcGwAAAAAAAAAAAAAAAAIaWxzdAAAAAhmcmVlAAAA4G1kYXQAAAAX",
    "ZYiEABH//ufj/AprKxHEv01QKM3ptd8AAAAIQZohbEEP/rgBGCAHAAAAGEGIkIBP//7q4/zLLbAXNgqlqiONfW5XwQ",
    "EYIAcBGCAHARggBwEYIAcBGCAHARggBwEYIAcBGCAHAAAADUGaY0nhDyZTAgh//rgBGCAHARggBwEYIAcBGCAHARgg",
    "BwEYIAcBGCAHARggBwEYIAcBGCAHARggBwEYIAcBGCAHARggBwEYIAcBGCAHARggBwEYIAcBGCAHARggBwEYIAcBGC",
    "AHARggBwEYIAc=",
);

#[test]
fn aac_track_is_optional_and_bounded_to_the_presentation() {
    let clip = decode("video/mp4", SILENT, || true).unwrap();
    assert_eq!(clip.frames.len(), 4);
    let audio = clip.audio.as_ref().unwrap();
    assert_eq!(audio.rate, 32000);
    assert_eq!(audio.frames.len(), 32000);
    assert!(audio.frames.iter().all(|pair| *pair == [0, 0]));
    assert!(decode("video/mp4", CLIP, || true).unwrap().audio.is_none());
}
