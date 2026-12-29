//! Run the same command prompt primitives with in-memory redirected I/O.
use opencode_tui::cli::prompt::{Keys, Kind, Output};
use ratatui::text::Line;

#[test]
fn command_notices_notes_and_cancellation_are_readable_without_a_terminal() {
    let mut bytes = Vec::new();
    let notices = [
        (Kind::Start, "Setup"),
        (Kind::Info, "Provider"),
        (Kind::Step, "Model"),
        (Kind::Success, "Connected"),
        (Kind::Warning, "Optional"),
        (Kind::Error, "Unavailable"),
    ];
    {
        let mut out = Output::plain(&mut bytes, 30);
        for (kind, label) in notices {
            out.message(kind, label).unwrap();
        }
        out.note("Title longer than body", "A").unwrap();
        out.note("Context", "First line\nSecond line").unwrap();
        out.message(Kind::End, "Done").unwrap();
        out.message(Kind::Cancelled, "Cancelled").unwrap();
    }
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains(['\x1b', '\r']));
    for (_, label) in notices {
        assert_eq!(text.matches(label).count(), 1);
    }
    assert!(
        text.contains("Title longer than body")
            && text.contains("First line")
            && text.contains("Second line")
    );
    assert!(text.ends_with("└ Done\n■ Cancelled\n"));
}

#[test]
fn note_wraps_wide_headings_and_multiline_text_within_the_same_columns() {
    let mut bytes = Vec::new();
    Output::plain(&mut bytes, 12)
        .note("測試測試測試測試", "e\u{301}\n\nlong_unbroken_value")
        .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("e\u{301}"));
    assert_eq!(text.matches("測試").count(), 4);
    for row in text.lines() {
        assert_eq!(Line::raw(row).width(), 12, "{row:?}");
    }
}

#[test]
fn piped_progress_is_printed_once_and_a_new_task_has_its_own_final_line() {
    let mut bytes = Vec::new();
    {
        let mut out = Output::plain(&mut bytes, 50);
        for _ in 0..10 {
            out.tick("Preparing").unwrap();
        }
        out.message(Kind::Success, "Ready").unwrap();
        out.tick("Waiting").unwrap();
        out.message(Kind::Cancelled, "Canceled").unwrap();
    }
    assert_eq!(
        String::from_utf8(bytes).unwrap(),
        "Preparing\n✓ Ready\nWaiting\n■ Canceled\n"
    );
}

#[test]
fn scripted_text_applies_edits_validation_and_keeps_the_next_field_separate() {
    let mut keys = Keys::scripted("\rno\rAd\x7fda\r界B\x1b[D文\r");
    let mut bytes = Vec::new();
    let mut out = Output::plain(&mut bytes, 60);
    let name = out
        .text(&mut keys, "Your name", |value| {
            (value.len() < 3).then_some("Three letters please")
        })
        .unwrap();
    assert_eq!(name, "Ada");
    assert_eq!(out.text(&mut keys, "Next", |_| None).unwrap(), "界文B");
    drop(out);
    let text = String::from_utf8(bytes).unwrap();
    assert_eq!(text.matches("Your name").count(), 3);
    assert!(text.contains("Three letters please") && text.contains("required"));
    assert!(!text.contains(['\x1b', '\r']));
}

#[test]
fn scripted_password_retries_and_edits_without_revealing_input_or_length() {
    let mut keys = Keys::scripted("\rnotprinted\x1b[D\x1b[3D\r");
    let mut bytes = Vec::new();
    let mut out = Output::plain(&mut bytes, 60);
    let cancelled = out.password(&mut keys, "Private").unwrap_err();
    assert_eq!(cancelled.kind(), std::io::ErrorKind::Interrupted);
    let mut keys = Keys::scripted("\rky\x1b[De\r");
    let answer = out.password(&mut keys, "Private").unwrap();
    assert_eq!(answer.as_str(), "key");
    drop(out);
    let text = String::from_utf8(bytes).unwrap();
    assert_eq!(text.matches("required").count(), 2);
    assert_eq!(text.matches("Private").count(), 4);
    assert!(!text.contains("notprinted") && !text.contains("key") && !text.contains(['•', '*']));
}

#[test]
fn dropped_script_and_interrupt_never_submit_a_partial_edit() {
    for sequence in ["draft", "draft\n", "draft\x03", "draft\x1b", "draft\x04"] {
        let mut bytes = Vec::new();
        let error = Output::plain(&mut bytes, 60)
            .text(&mut Keys::scripted(sequence), "Name", |_| None)
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
        assert!(String::from_utf8(bytes).unwrap().contains("Cancelled"));
    }
    let value = "x".repeat(8193) + "\r";
    let mut keys = Keys::scripted(&value);
    assert_eq!(
        Output::plain(Vec::new(), 60)
            .password(&mut keys, "Private")
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidInput
    );
}

#[test]
fn scripted_select_accepts_movement_and_keeps_its_log_free_of_terminal_sequences() {
    let mut bytes = Vec::new();
    let mut keys = Keys::scripted("jj\r\x1b[B\r\x1b[A\r");
    {
        let mut out = Output::plain(&mut bytes, 32);
        let items = ["One", "Two", "Three"];
        assert_eq!(out.select(&mut keys, "Number", &items).unwrap(), 2);
        assert_eq!(out.select(&mut keys, "Number", &items).unwrap(), 1);
        assert_eq!(out.select(&mut keys, "Number", &items).unwrap(), 2);
    }
    assert!(!bytes.contains(&27));
}

#[test]
fn scripted_autocomplete_returns_original_indices_or_an_explicit_empty_result() {
    let items = ["Other", "Item 2", "Item 12", "Item 20", "Item 21"];
    let mut bytes = Vec::new();
    let mut keys = Keys::scripted("item 2\x1b[B\rZzz\rIte\x7f\x1b[B\r\x1b");
    let mut out = Output::plain(&mut bytes, 60);
    assert_eq!(
        out.autocomplete(&mut keys, "Search", &items).unwrap(),
        Some(3)
    );
    assert_eq!(out.autocomplete(&mut keys, "Search", &items).unwrap(), None);
    assert_eq!(
        out.autocomplete(&mut keys, "Search", &items).unwrap(),
        Some(2)
    );
    assert_eq!(
        out.autocomplete(&mut keys, "Search", &items)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::Interrupted
    );
    drop(out);
    assert!(String::from_utf8(bytes).unwrap().contains("No matches"));
}

#[test]
fn scripted_multi_selection_validation_and_boolean_data_do_not_consume_following_keys() {
    let mut keys = Keys::scripted("aa\r j j\r\x1b[Cl\ry");
    let mut bytes = Vec::new();
    let mut out = Output::plain(&mut bytes, 60);
    assert_eq!(
        out.multiselect(&mut keys, "Select", &["One", "Two", "Three"], &[2])
            .unwrap(),
        vec![0, 1]
    );
    assert!(!out.boolean(&mut keys, "First", false).unwrap());
    assert!(out.boolean(&mut keys, "Second", false).unwrap());
    drop(out);
    assert!(String::from_utf8(bytes)
        .unwrap()
        .contains("Please select at least one"));
}

#[test]
fn invalid_choice_metadata_is_refused_before_reading_any_input() {
    let mut keys = Keys::scripted("\r");
    let mut out = Output::plain(Vec::new(), 14);
    for choices in [
        vec![""],
        vec![],
        vec!["\x1b[2J"],
        vec!["one\ntwo"],
        vec!["row"; 4097],
    ] {
        assert!(out.select(&mut keys, "Choose", &choices).is_err());
    }
    assert!(out
        .multiselect(&mut keys, "Choose", &["One"], &[1])
        .is_err());
    assert_eq!(out.select(&mut keys, "Choose", &["Safe"]).unwrap(), 0);
}
