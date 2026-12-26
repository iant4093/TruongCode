use super::activation::{at, page};

#[test]
fn skill_file_pages_round_trip_scalar_line_and_byte_boundaries() {
    for width in [16_383, 16_384, 16_385] {
        for tail in ["\n🌊next\nend", "🌊\nnext", "a\n\n\nz"] {
            let text = format!("{}{tail}", "a".repeat(width));
            let first = page(&text, 5);
            assert!(text.is_char_boundary(first.len()));
            let (line, col) = super::activation::continuation(first, 1, 1);
            if first.ends_with('\n') {
                assert_eq!((line, col), (2, 1));
            } else {
                assert_eq!((line, col), (1, 1 + first.chars().count()));
            }
            assert_eq!(format!("{first}{}", at(&text, line, col).unwrap()), text);
        }
    }
    let lines = "🌊\n🚀ab\nxyz\n";
    assert_eq!(page(lines, 1), "🌊\n");
    assert_eq!(at(lines, 2, 2), Some("ab\nxyz\n"));
    assert_eq!(at(lines, 1, 3), None);
    assert_eq!(at(lines, usize::MAX, 1), None);
    assert_eq!(at(lines, 1, usize::MAX), None);
}

#[test]
fn remote_args_reject_positional_unknown_and_mixed_history_shapes() {
    use super::{json, parse, Load, Read};
    for args in [
        json!({"id":"docs:test","path":"extra"}),
        json!(["server"]),
        json!({"id":"x","files":"yes"}),
    ] {
        assert!(parse::<Load>(args).is_err());
    }
    for args in [
        json!({"path":"skill://x","query":"test"}),
        json!(["skill://x"]),
        json!({"path":"x","offset":-2}),
    ] {
        assert!(parse::<Read>(args).is_err());
    }
}
