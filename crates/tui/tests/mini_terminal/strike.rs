use super::*;

// vt100 doesn't track strike. Read the attribute at the two visible
// words from the backend's own SGR commands, ignoring color parameters.
fn strike_attributes(stream: &str, word: &str) -> Vec<bool> {
    let mut active = false;
    let mut applied = Vec::new();
    for sequence in stream.split("\x1b[").skip(1) {
        let Some(end) = sequence.find(|c: char| ('@'..='~').contains(&c)) else {
            continue;
        };
        if sequence.as_bytes()[end] == b'm' {
            match &sequence[..end] {
                "9" => active = true,
                "" | "0" | "29" => active = false,
                _ => {}
            }
        }
        applied.extend(sequence[end + 1..].matches(word).map(|_| active));
    }
    applied
}

#[test]
fn strikethrough_replay_preserves_both_visible_spans_but_find_only_searches_answers() {
    for args in [
        &["tui", "--color=always"][..],
        &["mini", "--color=always"],
        &["tui", "--no-color"],
        &["mini", "--mono"],
    ] {
        let root = tempfile::tempdir().unwrap();
        let cmd = Pty::fixture_command(
            root.path(),
            "http://127.0.0.1:1",
            args,
            None,
            None,
            None,
            None,
        );
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let chat = db.list_sessions().unwrap().pop().unwrap();
        db.append_message(&Message::new(
            chat.id,
            Role::Assistant,
            vec![
                opencode_core::MessagePart::reasoning(
                    "Thinking a ~~gone~~ thought.",
                    Some("PRIVATE_SIGNATURE".into()),
                ),
                opencode_core::MessagePart::text("Answer a ~~gone~~ b."),
            ],
            chat.created_at + 4,
        ))
        .unwrap();
        let before = db.load_messages(chat.id).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.check(
            &mut term,
            &["Thinking a gone thought.", "Answer a gone b."],
            &["~~", "PRIVATE_SIGNATURE"],
        );
        let raw = String::from_utf8_lossy(&term.bytes);
        let struck = strike_attributes(&raw, "gone");
        assert!(
            struck.len() >= 2 && struck.iter().all(|v| *v),
            "{args:?} {struck:?}"
        );
        for plain in ["Thinking", "thought.", "Answer"] {
            let normal = strike_attributes(&raw, plain);
            assert!(
                !normal.is_empty() && normal.iter().all(|v| !*v),
                "{args:?} {plain} {normal:?}"
            );
        }
        assert!(!raw.contains("PRIVATE_SIGNATURE"));
        term.send(b"STRIKE_DRAFT");
        screen.wait(&mut term, &["STRIKE_DRAFT"]);
        term.send(b"\x06");
        screen.wait(&mut term, &["Find"]);
        term.send(b"gone");
        screen.check(&mut term, &["1/1", "Answer a gone b."], &["1/2"]);
        term.send(b"\x1b");
        // The transcript stays visible behind Find. Do not send Ctrl+C
        // until Escape has restored this exact editable draft.
        screen.check(
            &mut term,
            &[
                "STRIKE_DRAFT",
                "Thinking a gone thought.",
                "Answer a gone b.",
            ],
            &["1/1"],
        );
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("gone") && !primary.contains("PRIVATE_SIGNATURE"));
        assert!(!primary.contains("STRIKE_DRAFT"));
        assert_eq!(db.load_messages(chat.id).unwrap(), before);
    }
}
