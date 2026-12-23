use super::*;

#[test]
fn object_sizes_charge_each_path_at_exactly_the_reversible_boundary() {
    let ids = ["a", "a", "b"];
    check_sizes(&ids, b"a blob 33554432\na blob 33554432\nb blob 0\n").unwrap();
    let error = check_sizes(&ids, b"a blob 33554432\na blob 33554432\nb blob 1\n").unwrap_err();
    assert!(turn_undo_too_large(&error));
    assert!(turn_undo_too_large(&history_error(
        HistoryError::UndoTooLarge
    )));
    assert!(turn_undo_too_large(&super::super::review_limit()));
    assert!(!turn_undo_too_large(&history_error(
        HistoryError::StalePlan
    )));
    assert!(!turn_undo_too_large(&SnapshotError::Git(error.to_string())));
}

#[test]
fn object_size_protocol_fails_closed_on_missing_malformed_or_reordered_results() {
    for response in [
        "a missing\n",
        "a blob 7\nb blob 9\n",
        "a tree 0\n",
        "b blob 1\n",
        "a blob 1 extra\n",
        "a blob +1\n",
        "a blob 18446744073709551616\n",
        "a blob\n",
        "",
    ] {
        let error = check_sizes(&["a"], response.as_bytes()).unwrap_err();
        assert!(!turn_undo_too_large(&error));
    }
}
