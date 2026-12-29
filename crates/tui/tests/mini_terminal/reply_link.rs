use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completed_reply_requires_a_fresh_choice_of_an_open_chat_in_full_and_private_mini() {
    check_reply_choice(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inline_session_links_need_the_same_private_review_in_both_layouts() {
    check_reply_choice(true).await;
}

async fn check_reply_choice(inline: bool) {
    check_reply_set(inline, Other::None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn distinct_chat_references_require_private_review_of_the_clicked_paragraph() {
    check_reply_set(true, Other::Paragraph).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_single_open_destination_keeps_the_other_literal_in_private_review() {
    check_reply_set(true, Other::Sentence).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_live_destinations_in_one_sentence_stay_in_the_private_reply_picker() {
    check_reply_set(true, Other::Both).await;
}

enum Other {
    None,
    Paragraph,
    Sentence,
    Both,
}

async fn check_reply_set(inline: bool, location: Other) {
    let distinct = !matches!(location, Other::None);
    for mode in ["mini", "tui"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let placeholder = "http://127.0.0.1:1";
        let (mut cmd, target) =
            Pty::session_fixture(root, placeholder, &[mode], None, None, None, None);
        let marker = if inline && mode == "mini" {
            target.to_string()
        } else {
            format!("@session:{target}")
        };
        let shown = format!("Review {marker}, please.");
        let mut reply = if inline {
            format!("Review `{marker}`, please.")
        } else {
            shown.clone()
        };
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(target).unwrap();
        let local = canonicalize_workspace(&paths.workspace_root).unwrap();
        let sibling = matches!(location, Other::Both).then(|| {
            let row = db
                .create_session(
                    &NewSession::new(normalize_path(&local), "fixture").with_title("OTHER_DEST"),
                )
                .unwrap();
            db.append_message(&Message::text(
                row.id,
                Role::Assistant,
                "NEVER_INCLUDE_SIBLING_HISTORY",
                row.created_at,
            ))
            .unwrap();
            (row.id, db.load_messages(row.id).unwrap())
        });
        let other = sibling.as_ref().map_or_else(
            || format!("@session:{}", uuid::Uuid::new_v4()),
            |(id, _)| id.to_string(),
        );
        let mut review = String::from("Review @private_title, please.");
        match location {
            Other::None => {}
            Other::Paragraph => reply = format!("東京 {other}.\n\n{reply}"),
            Other::Both => {
                reply.push_str(&format!(" Or `{other}`."));
                review.push_str(" Or @OTHER_DEST.");
            }
            Other::Sentence => {
                let tail = format!(" Or {other}.");
                reply.push_str(&tail);
                review.push_str(&tail);
            }
        }
        let path = root.join("reply.jsonl");
        let turn = approval_cassette("read", serde_json::Value::Null)
            .lines()
            .nth(1)
            .unwrap()
            // The response JSON is itself encoded within the cassette.
            .replace("All done", &reply.replace('\n', r"\\n"));
        fs::write(&path, format!("{turn}\n")).unwrap();
        let server = MockCassetteServer::start(path).await;
        let models = root.join("models.toml");
        let catalog = fs::read_to_string(&models)
            .unwrap()
            .replace(placeholder, server.base_url());
        fs::write(&models, catalog).unwrap();
        let source = db
            .create_session(
                &NewSession::new(normalize_path(&local), "fixture").with_title("ANSWER_SOURCE"),
            )
            .unwrap();
        db.append_message(&Message::text(
            source.id,
            Role::User,
            "STARTING_MESSAGE",
            source.created_at,
        ))
        .unwrap();

        cmd.args(["-s", &target.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY", "fixture"]);
        if sibling.is_some() {
            term.send(if mode == "mini" { b"\x12" } else { b"\x0c" });
            screen.wait(&mut term, &["sessions ·"]);
            term.send(b"\x1b[200~OTHER_DEST\x1b[201~");
            screen.wait(&mut term, &["OTHER_DEST"]);
            term.send(b"\r");
            screen.check(
                &mut term,
                &["NEVER_INCLUDE_SIBLING_HISTORY", "ready"],
                &["RECENT_REPLY"],
            );
        }
        term.send(if mode == "mini" { b"\x12" } else { b"\x0c" });
        screen.wait(&mut term, &["sessions ·"]);
        term.send(b"\x1b[200~ANSWER_SOURCE\x1b[201~");
        screen.wait(&mut term, &["ANSWER_SOURCE"]);
        term.send(b"\r");
        screen.check(&mut term, &["STARTING_MESSAGE", "ready"], &["RECENT_REPLY"]);
        term.send(b"Which open chat should I review?\r");
        let complete = if mode == "mini" {
            "Done ·"
        } else {
            "Turn complete"
        };
        screen.wait(&mut term, &[&shown, "ready", complete]);
        if distinct {
            assert!(screen.parser.screen().contents().contains(&other));
        }
        if inline {
            assert!(!screen.parser.screen().contents().contains(&reply));
        }
        term.send(b"\x1b[200~private unsent edit\x1b[201~");
        screen.wait(&mut term, &["private unsent edit", &marker]);
        if distinct {
            term.send(b"\x1bl");
            screen.check(
                &mut term,
                &["Linked chats", "@private_title", &review, "Enter open"],
                &["RECENT_REPLY"],
            );
            if sibling.is_some() {
                screen.check(
                    &mut term,
                    &["› @private_title", &review],
                    &["NEVER_INCLUDE_SIBLING_HISTORY"],
                );
                term.send(b"\x1b[B");
                screen.check(
                    &mut term,
                    &["› @OTHER_DEST", &review],
                    &["NEVER_INCLUDE_SIBLING_HISTORY", "RECENT_REPLY"],
                );
            }
            term.send(b"\x1b");
            screen.check(
                &mut term,
                &["private unsent edit", &marker],
                &["Linked chats", "RECENT_REPLY"],
            );
        }
        let (x, y) = tool_control(&mut term, 37, 118, &marker);
        term.send(format!("\x1b[<35;{x};{y}M").as_bytes());
        term.wait("@private_title");
        term.wait("Click to review");
        let start = term.mark;
        term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m\r").as_bytes());
        term.wait("Enter opens mentioned chat");
        term.wait("\x1b[?25l");
        term.resize(36, 119);
        term.wait("Enter opens mentioned chat");
        term.wait("\x1b[?25l");
        assert!(!String::from_utf8_lossy(&term.bytes[start..term.mark]).contains("RECENT_REPLY"));
        term.send(b"\r");
        term.wait_for_draft_frame("RECENT_REPLY");
        term.shutdown();
        assert_eq!(server.request_count(), 1);
        assert_eq!(db.load_messages(target).unwrap(), before);
        if let Some((id, messages)) = sibling {
            assert_eq!(db.load_messages(id).unwrap(), messages);
        }
        let rows = db.load_messages(source.id).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(
            rows.last().unwrap().parts[0],
            opencode_core::MessagePart::text(&reply)
        );
        let all = String::from_utf8_lossy(&term.bytes);
        assert!(!all.contains("\x1b]52;") && !all.contains("Copied to clipboard"));
        let public = Pty::primary(&term.bytes);
        for text in [
            "ANSWER_SOURCE",
            "private unsent edit",
            &other,
            &marker,
            &reply,
            "Enter opens mentioned chat",
            "@private_title",
            "@OTHER_DEST",
            "NEVER_INCLUDE_SIBLING_HISTORY",
            &review,
            "Click to review",
            "RECENT_REPLY",
        ] {
            assert!(!public.contains(text));
        }
        server.shutdown().await;
    }
}
