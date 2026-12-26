use super::*;
use crate::{encode_base64, InputMedia, MessagePart};
use serde_json::json;

fn wave() -> Vec<u8> {
    b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0".to_vec()
}

#[test]
fn canonical_base64_and_metadata_round_trip_without_new_legacy_fields() {
    let clip = encode_base64(&wave());
    let part = MessagePart::recording("audio/wav", &clip, None);
    assert_eq!(part.kind(), "recording");
    let value = json!(part);
    assert_eq!(
        value,
        json!({"type":"recording","media_type":"audio/wav","data":clip})
    );
    assert_eq!(serde_json::from_value::<MessagePart>(value).unwrap(), part);
    assert_eq!(json!(InputMedia::default()), json!({}));
    assert_eq!(validate_recording_payload("audio/wav", &clip), Ok(46));
    for bad in [
        "",
        "UklGRg=+",
        "data:audio/wav;base64,UklGRg==",
        "UklGRg== ",
        "UklGRh==",
    ] {
        assert!(validate_recording_payload("audio/wav", bad).is_err());
    }
    assert!(
        validate_recording_payload("audio/wav", &"A".repeat(MAX_ENCODED_RECORDING_LEN + 1))
            .is_err()
    );
    assert_eq!(
        sanitize_recording_name("audio/wav", Some("C:\\temp\\a\u{202e}\n.wav")),
        "a.wav"
    );
    assert_eq!(
        sanitize_recording_name("video/mp4", Some("../..")),
        "video.mp4"
    );
    for hint in [
        "data:audio/wav;base64,secret",
        "https://site/private.wav",
        "clip.wav?token=hidden",
        "voice:stream",
        "C:\\dir\\clip.wav:stream",
    ] {
        assert_eq!(
            sanitize_recording_name("audio/wav", Some(hint)),
            "audio.wav"
        );
    }
    assert_eq!(recording_mime_for_file("WaV", &wave()), Ok("audio/wav"));
    assert!(recording_mime_for_file("mp3", &wave()).is_err());
}

#[test]
fn direct_routes_are_exact_and_absence_is_not_consent() {
    assert!(!InputMedia::default().permits_recording("audio/wav"));
    let endpoint = "https://api.openai.com/v1/responses";
    let model = "gpt-6.3-astra";
    let input = direct_recording_input("openai", endpoint, model).unwrap();
    assert!(input.permits("audio/mp4"));
    assert!(!input.permits("video/mp4"));
    assert!(!input.permits("audio/flac"));
    assert!(!input.permits("audio/mpeg;charset=bad"));
    for (id, url, key) in [
        ("openai", endpoint, "gpt-6.3-astra-fast"),
        ("gateway", endpoint, model),
        (
            "openai",
            "https://api.openai.com.example/v1/responses",
            model,
        ),
        (
            "openai",
            "https://api.openai.com/v1/chat/completions",
            model,
        ),
        (
            "google",
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "other",
        ),
    ] {
        assert_eq!(direct_recording_input(id, url, key), None);
    }
}

fn atom(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let size = u32::try_from(content.len() + 8).unwrap();
    [&size.to_be_bytes()[..], name, content].concat()
}
fn track(handler: &[u8; 4]) -> Vec<u8> {
    atom(
        b"trak",
        &atom(b"mdia", &atom(b"hdlr", &[&[0; 8][..], handler].concat())),
    )
}

#[test]
fn m4v_requires_mpeg_video_tracks_samples_and_a_matching_brand() {
    let file = |brands: &[u8], tracks: &[u8], samples: &[u8]| {
        [
            atom(b"ftyp", brands),
            atom(b"moov", tracks),
            atom(b"mdat", samples),
        ]
        .concat()
    };
    let video = track(b"vide");
    let generic = file(b"isom\0\0\0\0mp42", &video, b"frames");
    let apple = file(
        b"M4V \0\0\0\0isom",
        &[track(b"soun"), video.clone()].concat(),
        b"frames",
    );
    for extension in ["m4v", "M4V", "M4v"] {
        assert_eq!(recording_mime_for_extension(extension), Some("video/mp4"));
        for bytes in [&generic, &apple] {
            assert_eq!(recording_mime_for_file(extension, bytes), Ok("video/mp4"));
        }
    }
    assert_eq!(recording_kind("video/x-m4v"), None);
    assert_eq!(
        sanitize_recording_name("video/mp4", Some(r"C:\clips\Demo.M4V")),
        "Demo.M4V"
    );
    assert_eq!(sanitize_recording_name("video/mp4", None), "video.mp4");
    for bytes in [
        file(b"M4V \0\0\0\0", &track(b"soun"), b"audio"),
        file(b"qt  \0\0\0\0isom", &video, b"frames"),
        file(b"M4A \0\0\0\0isom", &video, b"frames"),
        file(b"heic\0\0\0\0", &video, b"frames"),
        file(b"isom\0\0\0\0qt  ", &video, b"frames"),
        file(b"isom\0\0\0\0x", &video, b"frames"),
        file(b"isom\0\0\0\0", &video, b""),
        wave(),
    ] {
        assert_eq!(
            recording_mime_for_file("m4v", &bytes),
            Err(RecordingError::Invalid)
        );
    }
    for prefix in 0..apple.len() {
        assert!(recording_mime_for_file("m4v", &apple[..prefix]).is_err());
    }
}

#[test]
fn m4v_preview_does_not_expand_the_attachment_budget() {
    let mut bytes = [
        atom(b"ftyp", b"M4V \0\0\0\0"),
        atom(b"moov", &track(b"vide")),
        b"\0\0\0\0mdat".to_vec(),
    ]
    .concat();
    bytes.resize(MAX_RECORDING_BYTES, 1);
    assert_eq!(recording_mime_for_file("m4v", &bytes), Ok("video/mp4"));
    bytes.push(1);
    assert_eq!(
        recording_mime_for_file("m4v", &bytes),
        Err(RecordingError::TooLarge)
    );
    bytes.resize(32 * 1024 * 1024, 1);
    assert!(is_mp4_video(&bytes));
    bytes.push(1);
    assert!(!is_mp4_video(&bytes));
}

#[test]
fn mp4_and_webm_track_headers_distinguish_audio_video_and_spoofed_files() {
    let file = |brand: &[u8; 4], tracks: &[u8]| {
        [
            atom(b"ftyp", &[&brand[..], &[0; 4]].concat()),
            atom(b"moov", tracks),
            atom(b"mdat", b"sample"),
        ]
        .concat()
    };
    let audio = file(b"M4A ", &track(b"soun"));
    let video = file(b"isom", &[track(b"soun"), track(b"vide")].concat());
    assert_eq!(recording_mime_for_file("m4a", &audio), Ok("audio/mp4"));
    assert_eq!(recording_mime_for_file("mp4", &video), Ok("video/mp4"));
    assert_eq!(
        recording_mime_for_file("mov", &file(b"qt  ", &track(b"vide"))),
        Ok("video/quicktime")
    );
    assert!(recording_mime_for_file("m4a", &video).is_err());
    assert!(recording_mime_for_file("mp4", &audio).is_err());
    let mut webm = b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm\x18\x53\x80\x67\xff\x16\x54\xae\x6b\x85\xae\x83\x83\x81\x02\x1f\x43\xb6\x75\x81\x00".to_vec();
    assert_eq!(recording_mime_for_file("webm", &webm), Ok("audio/webm"));
    assert!(validate_recording_bytes("video/webm", &webm).is_err());
    webm[26] = 1;
    assert_eq!(recording_mime_for_file("webm", &webm), Ok("video/webm"));
    assert!(recording_mime_for_file("weba", &webm).is_err());
    for bytes in [&video, &audio, &webm] {
        for prefix in 0..bytes.len() {
            assert!(container::iso(&bytes[..prefix]).is_none());
            assert!(container::webm(&bytes[..prefix]).is_none());
        }
    }
}

#[test]
fn truncated_headers_and_non_audio_ogg_are_not_recordings() {
    for (ext, data) in [
        ("wav", b"RIFF1234WAVE".as_slice()),
        ("flac", b"fLaC"),
        ("ogg", b"OggS"),
        ("mp3", b"ID3"),
        ("mp4", b"\0\0\0\x01ftyp"),
        ("webm", b"\x1aE\xdf\xa3\xff"),
    ] {
        assert!(recording_mime_for_file(ext, data).is_err());
    }
    let mut ogg = b"OggS\0\x02".to_vec();
    ogg.extend([0; 20]);
    ogg.extend_from_slice(b"\x01\x08OpusHead");
    assert!(validate_recording_bytes("audio/ogg", &ogg).is_ok());
    ogg.extend_from_within(..);
    let last = ogg.len() - 8;
    ogg[last..].copy_from_slice(b"\x80theora!");
    assert!(validate_recording_bytes("audio/ogg", &ogg).is_err());
    assert!(
        validate_recording_bytes("audio/mpeg", b"ID3\x04\0\0\0\0\0\0\xff\xfb\x90\x64data").is_ok()
    );
}

#[test]
fn tool_recording_limit_applies_before_and_after_decoding() {
    let input = RecordingInput::AudioVideo;
    let mut bytes = wave();
    let data = encode_base64(&bytes);
    assert_eq!(
        tool_recording_size(input, "audio/wav", &data),
        Some(bytes.len())
    );
    assert_eq!(tool_recording_size(input, "video/webm", &data), None);
    assert_eq!(
        tool_recording_size(input, "audio/wav; name=private", &data),
        None
    );
    assert_eq!(
        tool_recording_size(input, "audio/wav", &format!("data:audio/wav;base64,{data}")),
        None
    );
    bytes.resize(MAX_TOOL_RECORDING_BYTES, 0);
    let exact = encode_base64(&bytes);
    assert_eq!(
        tool_recording_size(input, "audio/wav", &exact),
        Some(MAX_TOOL_RECORDING_BYTES)
    );
    bytes.push(0);
    let over = encode_base64(&bytes);
    assert_eq!(over.len(), exact.len());
    assert_eq!(tool_recording_size(input, "audio/wav", &over), None);
    assert_eq!(
        tool_recording_size(input, "audio/wav", &format!("{over}AAAA")),
        None
    );
}
