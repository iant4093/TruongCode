use super::{
    parse_name_status, parse_numstat, read_capped, worktree_status, GitRecords, ReviewFileStatus,
    SnapshotError, MAX_REVIEW_GIT_LIST_BYTES,
};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

#[test]
fn cuts_never_turn_partial_paths_or_rename_destinations_into_entries() {
    let first = "M\0prefix\0";
    for (record, path, old, kind) in [
        (
            "A\0prefix 设计\t \0",
            "prefix 设计\t ",
            None,
            ReviewFileStatus::Added,
        ),
        (
            "R097\0old file\0prefix 💡\0",
            "prefix 💡",
            Some("old file"),
            ReviewFileStatus::Renamed,
        ),
        (
            "C100\0src\tone\0copy\0",
            "copy",
            Some("src\tone"),
            ReviewFileStatus::Added,
        ),
    ] {
        let data = [first, record].concat();
        for end in 0..data.len() {
            let raw = &data.as_bytes()[..end];
            let (rows, omitted) = parse_name_status(raw, true).expect("capped status");
            assert!(omitted);
            assert_eq!(rows.len(), usize::from(end >= first.len()), "cut at {end}");
            if let Some(row) = rows.first() {
                assert_eq!(row.path, "prefix");
                assert_eq!(row.status, ReviewFileStatus::Modified);
            }
            if end != 0 && end != first.len() {
                assert!(matches!(
                    parse_name_status(raw, false),
                    Err(SnapshotError::Git(_))
                ));
            }
        }
        let (rows, omitted) = parse_name_status(data.as_bytes(), false).expect("complete status");
        assert!(!omitted);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].path, path);
        assert_eq!(rows[1].old_path.as_deref(), old);
        assert_eq!(rows[1].status, kind);
    }
}

#[test]
fn incomplete_stats_never_overwrite_an_existing_path() {
    let first = "1\t2\tprefix\0";
    for tail in [
        "9\t8\tprefix 💡\t \0",
        "9\t8\t\0source\tfile\0prefix 💡\t \0",
    ] {
        let data = [first, tail].concat();
        for end in first.len()..data.len() {
            let raw = &data.as_bytes()[..end];
            let (stats, omitted) = parse_numstat(raw, true).expect("capped stats");
            assert!(omitted);
            assert_eq!(stats.len(), 1, "cut at {end}");
            assert_eq!(stats["prefix"].additions, 1);
            assert_eq!(stats["prefix"].deletions, 2);
            if end != first.len() {
                assert!(matches!(
                    parse_numstat(raw, false),
                    Err(SnapshotError::Git(_))
                ));
            }
        }
        let (stats, omitted) = parse_numstat(data.as_bytes(), false).expect("complete stats");
        assert!(!omitted);
        assert_eq!(stats.len(), 2);
        assert_eq!(stats["prefix 💡\t "].additions, 9);
        assert_eq!(stats["prefix 💡\t "].deletions, 8);
    }
}

#[test]
fn malformed_complete_fields_fail_even_when_the_stream_was_cut() {
    for capped in [false, true] {
        for raw in [
            &b"M\0\0A\0next\0"[..],
            b"\0M\0next\0",
            b"R082\0old\0\0",
            b"C080\0\0new\0",
            b"R101\0old\0new\0",
            b"Abad\0next\0",
            b"R0ab\0old\0new\0",
        ] {
            assert!(matches!(
                parse_name_status(raw, capped),
                Err(SnapshotError::Git(_))
            ));
        }
        for raw in [
            &b"1\t1\t\0\0new\0"[..],
            b"1\t1\t\0old\0\0",
            b"1\t2\0",
            b"1\t-\tfile\0",
            b"-\t1\tfile\0",
            b"\t0\tfile\0",
            b"+3\t0\tfile\0",
            b"18446744073709551616\t1\tfile\0",
        ] {
            assert!(matches!(
                parse_numstat(raw, capped),
                Err(SnapshotError::Git(_))
            ));
        }
    }
}

#[test]
fn invalid_encoding_omits_whole_records_without_lossy_aliases_or_losing_later_rows() {
    let (rows, omitted) = parse_name_status(
        b"R100\0bad\xff\0valid\0A\0bad\xff\0C100\0valid\0bad\xff\0T\0other\0",
        false,
    )
    .expect("invalid byte paths");
    assert!(omitted);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].path, "other");
    let (stats, omitted) = parse_numstat(
        b"1\t2\t\0bad\xff\0valid\x001\t2\tbad\xff\0-\t-\tother\0",
        false,
    )
    .expect("invalid byte stats");
    assert!(omitted);
    assert_eq!(stats.len(), 1);
    assert!(stats["other"].binary);
}

#[test]
fn porcelain_uses_only_terminated_records_and_preserves_leading_whitespace() {
    let data = "??   spaced\tfile\0 M 设计\0";
    let first = "??   spaced\tfile\0".len();
    for end in 0..data.len() {
        let mut input = GitRecords::new(&data.as_bytes()[..end], true);
        if end >= first {
            let (code, name) = worktree_status(input.next_token().expect("token").expect("first"))
                .expect("status");
            assert_eq!(code, b"??");
            assert_eq!(name, b"  spaced\tfile");
        }
        assert!(input.next_token().expect("cut").is_none());
        assert!(input.omitted);
    }
    for record in [
        "?? ",
        "XX file",
        "A\t\tfile",
        "M Xfile",
        "R  name",
        "   name",
    ] {
        assert!(matches!(
            worktree_status(record.as_bytes()),
            Err(SnapshotError::Git(_))
        ));
    }
    for record in [
        " A name", "A  name", "T  name", "UD name", "MM name", "?? name",
    ] {
        assert!(worktree_status(record.as_bytes()).is_ok());
    }
}

#[test]
fn large_output_cap_drops_only_the_unfinished_record() {
    let first = b"M\0keep\0";
    let mut data = [first.as_slice(), b"R100\0old\0"].concat();
    data.resize(MAX_REVIEW_GIT_LIST_BYTES, b'x');
    data.extend_from_slice(b"tail\0");
    let (raw, capped) = read_capped(
        data.as_slice(),
        MAX_REVIEW_GIT_LIST_BYTES,
        Arc::new(AtomicBool::new(false)),
    );
    assert!(capped);
    let (rows, omitted) = parse_name_status(&raw, capped).expect("large capped rename");
    assert!(omitted);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].path, "keep");
}
