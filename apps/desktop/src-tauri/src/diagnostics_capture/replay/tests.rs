use super::*;
use crate::diagnostics_capture::tests::sample;
use serde_json::{json, Value};
use std::fs;

fn data(frames: usize) -> Value {
    let rows = (0..frames)
        .map(|i| json!({"offsetMs":250*i,"capture":sample()}))
        .collect::<Vec<_>>();
    json!({"format":"truongcode.replay.v1","frames":rows})
}

#[test]
fn replays_round_trip_the_longest_supported_recording_in_a_new_local_file() {
    let mut source = data(FRAMES);
    for row in source["frames"].as_array_mut().unwrap() {
        row["capture"]["version"] = json!("65535.65535.65535");
        for key in [
            "running",
            "warnings",
            "agents",
            "lsp_errors",
            "lsp_warnings",
        ] {
            row["capture"][key] = json!(u16::MAX);
        }
        row["capture"]["activity"] = json!("cancelling");
    }
    source["frames"][FRAMES - 1]["offsetMs"] = json!(WINDOW_MS - 1);
    let replay = decode(source.to_string().as_bytes()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("review.TCREPLAY");
    write(&path, &replay).unwrap();
    let saved = fs::read(&path).unwrap();
    assert!(saved.len() as u64 <= LIMIT);
    assert_eq!(serde_json::to_value(read(&path).unwrap()).unwrap(), source);
    let short = decode(data(1).to_string().as_bytes()).unwrap();
    assert_eq!(write(&path, &short), Err(SAVE));
    assert_eq!(fs::read(&path).unwrap(), saved);
    assert!(super::super::read_capture(&path).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    }
}

#[test]
fn replay_refuses_unrecognized_or_duplicate_metadata_and_noncanonical_nested_snapshots() {
    let mut cases = vec![json!([]), sample(), data(0), data(FRAMES + 1)];
    for (where_, bad) in [
        ("/format", json!("truongcode.diagnostics.v1")),
        ("/frames", json!([[]])),
        ("/frames/0/offsetMs", json!(1)),
        ("/frames/1/offsetMs", json!(0)),
        ("/frames/1/offsetMs", json!(0.5)),
        ("/frames/2/offsetMs", json!(249)),
        ("/frames/2/offsetMs", json!(WINDOW_MS)),
        ("/frames/2/capture/runtime", json!("preview")),
        ("/frames/1/capture/platform", json!({"mac":null})),
        ("/frames/2/capture/version", json!("01.02.03")),
        ("/frames/2/capture/models", json!(65536)),
        ("/frames/1/capture/fast", json!(0)),
        ("/frames/1/capture/layout", json!("PRIVATE")),
    ] {
        let mut bad_row = data(3);
        *bad_row.pointer_mut(where_).unwrap() = bad;
        cases.push(bad_row);
    }
    for (where_, key) in [
        ("", "retries"),
        ("/frames/0", "wallClock"),
        ("/frames/1/capture", "prompt"),
    ] {
        let mut bad_row = data(2);
        bad_row.pointer_mut(where_).unwrap()[key] = json!("PRIVATE");
        cases.push(bad_row);
    }
    let mut tuple = data(1);
    tuple["frames"][0] = json!([0, sample()]);
    cases.push(tuple);
    for item in cases {
        assert_eq!(
            decode(item.to_string().as_bytes()).err(),
            Some(INVALID_REPLAY),
            "{item}"
        );
    }
    let canonical = data(1).to_string();
    for field in [
        r#""offsetMs":0"#,
        r#""fast":false"#,
        r#""format":"truongcode.replay.v1""#,
    ] {
        let duplicate = canonical.replacen(field, &format!("{field},{field}"), 1);
        assert_ne!(duplicate, canonical);
        assert_eq!(decode(duplicate.as_bytes()).err(), Some(INVALID_REPLAY));
    }
}

#[test]
fn replay_rejects_wrong_file_kinds_and_input_above_the_byte_limit() {
    let dir = tempfile::tempdir().unwrap();
    let canonical = data(1).to_string();
    let single = decode(canonical.as_bytes()).unwrap();
    for path in [
        dir.path().join("status.tcdiag"),
        dir.path().join("file.json"),
        Path::new("relative.tcreplay").to_path_buf(),
    ] {
        assert_eq!(write(&path, &single), Err(SAVE));
        assert_eq!(read(&path).err(), Some(INVALID_REPLAY));
    }
    let path = dir.path().join("large.tcreplay");
    let mut bytes = canonical.into_bytes();
    bytes.resize(LIMIT as usize + 1, b' ');
    assert_eq!(decode(&bytes).err(), Some(INVALID_REPLAY));
    fs::write(&path, bytes).unwrap();
    assert_eq!(read(&path).err(), Some(INVALID_REPLAY));
    let folder = dir.path().join("dir.tcreplay");
    fs::create_dir(&folder).unwrap();
    assert_eq!(read(&folder).err(), Some(INVALID_REPLAY));
    #[cfg(unix)]
    {
        let original = dir.path().join("one.tcreplay");
        write(&original, &single).unwrap();
        let alias = dir.path().join("link.tcreplay");
        std::os::unix::fs::symlink(&original, &alias).unwrap();
        assert_eq!(read(&alias).err(), Some(INVALID_REPLAY));
        assert_eq!(write(&alias, &single), Err(SAVE));
    }
}
