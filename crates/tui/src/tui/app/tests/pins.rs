use super::*;
use crate::tui::preference_store::StoreLock;
use opencode_storage::snapshots::workspace_hash;
use std::fs;

fn files(host: &Host) -> (PathBuf, PathBuf) {
    let name = format!(
        "tui-pins-{}.json",
        workspace_hash(&host.runtime.workspace_root)
    );
    let directory = &host.runtime.loaded.paths.data_dir;
    (
        directory.join(&name),
        directory.join(format!(".{name}.lock")),
    )
}

fn listed(host: &Host) -> Vec<Uuid> {
    let Overlay::Sessions {
        matches, sessions, ..
    } = &host.state.overlay
    else {
        panic!("session manager missing")
    };
    matches.iter().map(|&i| sessions[i].id).collect()
}

async fn pin(host: &mut Host) {
    host_key(host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
}

async fn focus(host: &mut Host, row: &SessionRecord) {
    host.open_sessions();
    host_type(host, &row.id.to_string()).await;
    assert_eq!(host.state.selected_session_record(), Some(row));
}

#[tokio::test]
async fn session_filter_grapheme_suffix_and_deletion_preserve_the_live_owner() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.view.mouse_capture = true;
        let original = host.session_id;
        let row = saved_session(&host, "Grapheme target", None);
        host.state.composer.set_text("keep this draft");
        host.open_sessions();
        let visible = fork_picker::draw(&mut host, 110, 23);
        assert!(visible.contains("Grapheme target"));
        for (cluster, trailing, wanted) in [
            ("e\u{301}", 12, "…tttttttttttt▏"),
            ("👩‍💻", 10, "…👩‍💻"),
            ("🇻🇳", 10, "…🇻🇳"),
        ] {
            // This width leaves twelve cells after the leading ellipsis.
            let value = format!("{}{cluster}{}", "z".repeat(53), "t".repeat(trailing));
            host.state.paste_session_filter(&value);
            let view = fork_picker::draw(&mut host, 34, 22);
            assert!(view.contains(wanted), "{wanted} in {view}");
            assert!(!view.contains("…\u{301}") && !view.contains("…\u{200d}"));
            assert!(host.state.tabs.picker.is_none());
            host.state.clear_session_filter();
        }
        host.state.handle_paste("Grapheme👩‍💻e\u{301}");
        for expected in ["Grapheme👩‍💻", "Grapheme"] {
            host_key_plain(&mut host, KeyCode::Backspace).await;
            assert!(matches!(&host.state.overlay,Overlay::Sessions{query,..} if query==expected));
            assert!(host.state.tabs.picker.is_none());
        }
        assert_eq!(host.state.selected_session_record(), Some(&row));
        let oversized = "👩‍💻".repeat(28);
        host.state.handle_paste(&oversized);
        assert!(host.state.session_filter_rejected());
        let visible = fork_picker::draw(&mut host, 110, 23);
        assert!(!visible.contains(&oversized));
        assert!(host.state.tabs.picker.is_none());
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, original);
        assert_eq!(host.state.composer.text(), "keep this draft");
    }
}

#[tokio::test]
async fn picker_archive_cannot_cross_into_a_new_rename_editor_or_consume_its_title() {
    use crate::tui::sessions::SessionAction;
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.composer.set_text("keep the chat draft");
        let row = saved_session(&host, "Target", None);
        focus(&mut host, &row).await;
        let previous = press_key(&mut host.state, KeyCode::F(3)).pop().unwrap();
        assert!(matches!(previous,Effect::SetSessionArchived{id,archived:true} if id==row.id));
        host_key_plain(&mut host, KeyCode::F(2)).await;
        host_type(&mut host, " being edited").await;
        host.execute_effect(previous.clone()).await;
        let db = host.runtime.repository.clone();
        assert!(db.session_archives().unwrap().is_empty());
        assert!(matches!(
            &host.state.overlay,
            Overlay::Sessions{action:SessionAction::Rename{editor,..},..}
                if editor.text()=="Target being edited"
        ));
        host_key_plain(&mut host, KeyCode::Esc).await;
        host.execute_effect(previous).await;
        assert!(db.session_archives().unwrap().is_empty());
        assert_eq!(db.get_session(row.id).unwrap(), Some(row));
        assert_eq!(host.state.composer.text(), "keep the chat draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn picker_archive_rechecks_the_current_chat_and_both_clients_decisions_on_entering_a_scope() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.composer.set_text("unsent archive draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let owner = host.session_id;
        let other = SqliteRepository::open(crate::runtime::database_path(&fixture.paths)).unwrap();
        let active = other.get_session(owner).unwrap().unwrap();
        let target = saved_session(&host, "Chosen", None);
        for row in [&active, &target] {
            focus(&mut host, row).await;
            host.execute_effect(Effect::SetSessionArchived {
                id: row.id,
                archived: true,
            })
            .await;
            assert_eq!(other.session_archives().unwrap().get(&row.id), None);
            other.set_session_archived(row.id, false).unwrap();
            host_key_plain(&mut host, KeyCode::F(3)).await;
            assert_eq!(other.session_archives().unwrap().get(&row.id), Some(&false));
            assert!(rendered_screen(&host.state).contains("Press F5"));
            host_key_plain(&mut host, KeyCode::F(5)).await;
            host_key_plain(&mut host, KeyCode::F(3)).await;
            assert_eq!(other.session_archives().unwrap().get(&row.id), Some(&true));
            assert!(host.state.session_is_archived(row.id));
            assert_eq!(host.session_id, owner);
            assert_eq!(host.state.selected_session_record(), Some(row));
            host_key_plain(&mut host, KeyCode::F(3)).await;
            assert_eq!(other.session_archives().unwrap().get(&row.id), Some(&false));
            assert!(!host.state.session_is_archived(row.id));
            assert_eq!(other.get_session(row.id).unwrap().as_ref(), Some(row));
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.composer.text(), "unsent archive draft");
            assert_eq!(host.state.composer.cursor(), cursor);
            assert!(other.load_messages(owner).unwrap().is_empty());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn picker_archive_discards_revoked_and_delayed_approvals_even_if_the_original_selection_returns(
) {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    for case in [
        "title",
        "owner replaced",
        "target replaced",
        "moved",
        "checkout",
        "other tab",
        "selection",
        "reopened",
        "filter",
        "repeat",
        "refresh",
        "interrupted",
        "wrong direction",
        "veto",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        let target = saved_session(&host, "Chosen chat", None);
        let path = crate::runtime::database_path(&fixture.paths);
        let other = SqliteRepository::open(&path).unwrap();
        focus(&mut host, &target).await;
        let pending = press_key(&mut host.state, KeyCode::F(3)).pop().unwrap();
        match case {
            "title" => {
                other.update_session_title(target.id, "Edited").unwrap();
            }
            "owner replaced" | "target replaced" => {
                let key = if case == "owner replaced" {
                    id
                } else {
                    target.id
                };
                rusqlite::Connection::open(&path)
                    .unwrap()
                    .execute(
                        "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                        [key.to_string()],
                    )
                    .unwrap();
            }
            "moved" => {
                other.move_session_to_workspace(target.id, "other").unwrap();
            }
            "checkout" => host.state.workspace_root.push("other"),
            "other tab" => host.state.session_id = Some(Uuid::new_v4()),
            "selection" => {
                host.state.clear_session_filter();
                host.state.move_overlay_selection(1);
                host.state.move_overlay_selection(-1);
                host_type(&mut host, &target.id.to_string()).await;
            }
            "reopened" => {
                host.state.close_overlay();
                focus(&mut host, &target).await;
            }
            "filter" => {
                host.state.paste_session_filter("rejected\npaste");
            }
            "repeat" => {
                let repeated = KeyEvent::new_with_kind(
                    KeyCode::F(3),
                    KeyModifiers::NONE,
                    KeyEventKind::Repeat,
                );
                assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
            }
            "refresh" => host.refresh_sessions(),
            "interrupted" => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "wrong direction" => {
                host.execute_effect(Effect::SetSessionArchived {
                    id: target.id,
                    archived: false,
                })
                .await
            }
            "veto" => host.state.cancelling = true,
            _ => unreachable!(),
        }
        let before = other.list_sessions().unwrap();
        host.execute_effect(pending.clone()).await;
        host.state.cancelling = false;
        host.state.session_id = Some(id);
        host.state.workspace_root = host.runtime.workspace_root.clone();
        host.execute_effect(pending).await;
        assert_eq!(other.list_sessions().unwrap(), before, "{case}");
        assert!(other.session_archives().unwrap().is_empty(), "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pin_profile_ordinary_picker_requires_fresh_unmodified_changes() {
    use crate::tui::sessions::SessionAction;
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let row = saved_session(&host, "chosen chat", None);
    focus(&mut host, &row).await;
    assert!(host.state.local_scope.is_none());
    let blocked = [
        (KeyEventKind::Repeat, KeyModifiers::NONE),
        (KeyEventKind::Release, KeyModifiers::NONE),
        (KeyEventKind::Press, KeyModifiers::SHIFT),
        (KeyEventKind::Press, KeyModifiers::SUPER),
    ];
    for code in [
        KeyCode::F(3),
        KeyCode::F(2),
        KeyCode::F(5),
        KeyCode::Char('r'),
    ] {
        for (kind, mut modifiers) in blocked {
            if matches!(code, KeyCode::Char(_)) {
                modifiers |= KeyModifiers::CONTROL;
            }
            let key = KeyEvent::new_with_kind(code, modifiers, kind);
            assert!(
                host.state.handle_key(key, Instant::now()).is_empty(),
                "{key:?}"
            );
            assert!(
                matches!(
                    host.state.overlay,
                    Overlay::Sessions {
                        action: SessionAction::Browse,
                        ..
                    }
                ),
                "{key:?}"
            );
            assert_eq!(host.state.selected_session_record(), Some(&row));
        }
    }
    assert!(
        matches!(press_key(&mut host.state,KeyCode::F(3)).as_slice(),
        [Effect::SetSessionArchived{id,archived:true}] if *id==row.id)
    );
    assert!(matches!(
        press_key(&mut host.state, KeyCode::F(5)).as_slice(),
        [Effect::RefreshSessions]
    ));
    host_key_plain(&mut host, KeyCode::F(2)).await;
    host_type(&mut host, " edited").await;
    for (kind, modifiers) in blocked {
        let key = KeyEvent::new_with_kind(KeyCode::Enter, modifiers, kind);
        assert!(
            host.state.handle_key(key, Instant::now()).is_empty(),
            "{key:?}"
        );
        assert!(
            matches!(
                host.state.overlay,
                Overlay::Sessions {
                    action: SessionAction::Rename { .. },
                    ..
                }
            ),
            "{key:?}"
        );
    }
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(
        host.runtime
            .repository
            .get_session(row.id)
            .unwrap()
            .unwrap()
            .title,
        "chosen chat edited"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pin_profile_follows_live_owner_filter_and_picker_mode() {
    use crate::tui::sessions::SessionAction;
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.options.mini_replay = mini.then_some(2);
        host.state.mini_replay = host.options.mini_replay;
        host.state.keymap = serde_json::from_str(
            r#"{"keybinds":{"session.pin.toggle":["f6","f4"],"settings.open":"f6"}}"#,
        )
        .unwrap();
        let owner = host.session_id;
        open_pin_key(&mut host, '9').await;
        assert!(
            matches!(host.state.transcript.last(),Some(TranscriptEntry::Notice{text,..}) if text.contains("press F6 to pin a chat") && !text.contains("Ctrl+F"))
        );
        let row = saved_session(&host, "Review", None);
        let (path, lock) = files(&host);
        host.state.composer.set_text("unsent draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        focus(&mut host, &row).await;
        let text = fork_picker::draw(&mut host, 68, 22);
        assert!(
            text.contains("F6  pin") && !text.contains("Ctrl+F"),
            "{text}"
        );
        pin(&mut host).await;
        for (kind, mods) in [
            (KeyEventKind::Press, KeyModifiers::SHIFT),
            (KeyEventKind::Press, KeyModifiers::CONTROL),
            (KeyEventKind::Press, KeyModifiers::ALT),
            (KeyEventKind::Repeat, KeyModifiers::NONE),
            (KeyEventKind::Release, KeyModifiers::NONE),
        ] {
            let key = KeyEvent::new_with_kind(KeyCode::F(6), mods, kind);
            assert!(
                host.state.handle_key(key, Instant::now()).is_empty(),
                "{key:?}"
            );
        }
        host_key_plain(&mut host, KeyCode::F(2)).await;
        host_type(&mut host, " work").await;
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Sessions{action:SessionAction::Rename{editor,..},..} if editor.text()=="Review work")
        );
        host_key_plain(&mut host, KeyCode::Esc).await;
        host_key_plain(&mut host, KeyCode::Delete).await;
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert!(matches!(
            host.state.overlay,
            Overlay::Sessions {
                action: SessionAction::ConfirmDelete { .. },
                ..
            }
        ));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(!path.exists() && !lock.exists());
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert!(host.state.session_pinned(&row));
        let text = fork_picker::draw(&mut host, 68, 22);
        assert!(
            text.contains("F6  unpin") && !text.contains("Ctrl+F"),
            "{text}"
        );
        host_key_plain(&mut host, KeyCode::F(4)).await;
        assert!(!host.state.session_pinned(&row));
        let unpinned = fs::read(&path).unwrap();
        host.state.keymap =
            serde_json::from_str(r#"{"keybinds":{"session_pin_toggle":false}}"#).unwrap();
        let text = fork_picker::draw(&mut host, 120, 24);
        assert!(
            !text.contains("Ctrl+F") && !text.contains("F6  pin"),
            "{text}"
        );
        pin(&mut host).await;
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert_eq!(host.state.selected_session_record(), Some(&row));
        assert_eq!(fs::read(&path).unwrap(), unpinned);
        host_key_plain(&mut host, KeyCode::Esc).await;
        open_pin_key(&mut host, '9').await;
        assert!(
            matches!(host.state.transcript.last(),Some(TranscriptEntry::Notice{text,..}) if text.contains("Set a pin shortcut") && !text.contains("Ctrl+F"))
        );
        assert_eq!(host.state.composer.text(), "unsent draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.session_id, owner);
        assert_eq!(
            host.runtime.repository.get_session(row.id).unwrap(),
            Some(row)
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pin_profile_exact_mention_requires_same_painted_row_and_ticket() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(r#"{"session.pin.toggle":"f7"}"#).unwrap();
    let row = saved_session(&host, "Reviewed", None);
    let (path, lock) = files(&host);
    host.open_sessions();
    host.state.handle_paste(&format!("@session:{}", row.id));
    assert!(host.state.local_scope.is_some());
    host_key_plain(&mut host, KeyCode::F(7)).await;
    assert!(!path.exists() && !lock.exists());
    let text = fork_picker::draw(&mut host, 116, 24);
    assert!(
        text.contains("Reviewed") && text.contains("F7  pin"),
        "{text}"
    );
    let mut effects = press_key(&mut host.state, KeyCode::F(7));
    assert!(matches!(effects.as_slice(), [Effect::SessionPin(_)]));
    host.state.invalidate_local_scope();
    let _ = fork_picker::draw(&mut host, 116, 24);
    host.execute_effect(effects.pop().unwrap()).await;
    assert!(!path.exists() && !lock.exists());
    let _ = fork_picker::draw(&mut host, 116, 24);
    host_key_plain(&mut host, KeyCode::F(7)).await;
    assert!(host.state.session_pinned(&row));
    let before = fs::read(&path).unwrap();
    let mut effects = press_key(&mut host.state, KeyCode::F(7));
    assert!(matches!(effects.as_slice(), [Effect::SessionPin(_)]));
    host.runtime
        .repository
        .update_session_title(row.id, "Replaced")
        .unwrap();
    host.execute_effect(effects.pop().unwrap()).await;
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pins_are_explicit_reversible_and_keep_keyboard_filter_and_draft() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let original = host.session_id;
    let first = saved_session(&host, "needle alpha", None);
    let second = saved_session(&host, "needle beta", None);
    let latest = saved_session(&host, "needle gamma", None);
    let (path, lock) = files(&host);
    host.state.composer.set_text("unsent draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    host_key(&mut host, KeyCode::Char('l'), KeyModifiers::CONTROL).await;
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(!path.exists() && !lock.exists());
    host_type(&mut host, "needle").await;
    assert_eq!(listed(&host), [latest.id, second.id, first.id]);
    host_key_plain(&mut host, KeyCode::Up).await;
    assert_eq!(host.state.selected_session_record(), Some(&first));
    assert!(rendered_screen(&host.state).contains("Ctrl+F"));
    pin(&mut host).await;
    assert_eq!(listed(&host), [first.id, latest.id, second.id]);
    assert_eq!(host.state.selected_session_record(), Some(&first));
    let screen = rendered_screen(&host.state);
    assert!(
        screen.contains("[pinned]") && screen.contains("unpin"),
        "{screen}"
    );
    host_key_plain(&mut host, KeyCode::Up).await;
    assert_eq!(host.state.selected_session_record(), Some(&second));
    pin(&mut host).await;
    assert_eq!(listed(&host), [first.id, second.id, latest.id]);
    assert_eq!(host.state.selected_session_record(), Some(&second));
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(host.state.selected_session_record(), Some(&second));
    host_type(&mut host, " gamma").await;
    assert_eq!(listed(&host), [latest.id]);
    for _ in 0..6 {
        host_key_plain(&mut host, KeyCode::Backspace).await;
    }
    assert_eq!(listed(&host), [first.id, second.id, latest.id]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.session_id, original);
    let contents = fs::read_to_string(&path).unwrap();
    assert!(!contents.contains("needle") && !contents.contains(&host.runtime.workspace_key));
    assert!(contents.contains(&first.id.to_string()) && contents.contains(&second.id.to_string()));
    drop(host);
    let mut restored = test_host(&f).await;
    restored.open_sessions();
    assert_eq!(&listed(&restored)[..2], [first.id, second.id]);
    assert_eq!(restored.state.selected_session_record(), Some(&first));
    assert!(rendered_screen(&restored.state).contains("pinned first"));
    pin(&mut restored).await;
    assert!(!restored.state.session_pinned(&first));
    assert_eq!(listed(&restored)[0], second.id);
    assert_eq!(restored.state.selected_session_record(), Some(&first));
    assert_eq!(
        restored.runtime.repository.get_session(first.id).unwrap(),
        Some(first.clone())
    );
    host_key_plain(&mut restored, KeyCode::Enter).await;
    assert_eq!(restored.session_id, first.id);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pins_ignore_children_archives_and_inline_editing_and_return_after_restore() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let a = saved_session(&host, "parent", None);
    let child = saved_session(&host, "worker", Some(a.id));
    let (path, _) = files(&host);
    focus(&mut host, &child).await;
    pin(&mut host).await;
    assert!(rendered_screen(&host.state).contains("Only top-level chats"));
    assert!(!path.exists());
    focus(&mut host, &a).await;
    pin(&mut host).await;
    let original = fs::read(&path).unwrap();
    host_key_plain(&mut host, KeyCode::F(3)).await;
    assert!(host.state.session_is_archived(a.id));
    assert!(!host.state.session_pinned(&a));
    pin(&mut host).await;
    let screen = rendered_screen(&host.state);
    assert!(
        screen.contains("Restore an archived chat") && screen.contains("[archived]"),
        "{screen}"
    );
    assert_eq!(fs::read(&path).unwrap(), original);
    host_key_plain(&mut host, KeyCode::F(3)).await;
    assert!(host.state.session_pinned(&a));
    host_key_plain(&mut host, KeyCode::F(2)).await;
    host_type(&mut host, " edited").await;
    pin(&mut host).await;
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(rendered_screen(&host.state).contains("edited"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(
        host.state.selected_session_record().unwrap().title,
        "parent edited"
    );
    assert!(host.state.session_pinned(&a));
    host_key_plain(&mut host, KeyCode::Delete).await;
    pin(&mut host).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Sessions {
            action: crate::tui::sessions::SessionAction::ConfirmDelete { .. },
            ..
        }
    ));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pins_recheck_target_and_picker_owner_before_any_write() {
    let provider = MockAnthropic::start().await;
    for stale in 0..13 {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let a = saved_session(&host, "selected", None);
        let repo = host.runtime.repository.clone();
        let (path, lock) = files(&host);
        focus(&mut host, &a).await;
        let effect = host.state.request_session_pin().pop().unwrap();
        match stale {
            0 => {
                repo.update_session_title(a.id, "renamed").unwrap();
            }
            1 => {
                repo.move_session_to_workspace(a.id, "elsewhere").unwrap();
            }
            2 => {
                repo.set_session_archived(a.id, true).unwrap();
            }
            3 => {
                assert!(repo.delete_session(a.id).unwrap());
            }
            4 => host.state.workspace_root.push("unrelated"),
            5 => host.state.session_id = Some(Uuid::new_v4()),
            6 => host.state.busy = true,
            7 => host.state.worker_parent = Some(Uuid::new_v4()),
            8 => {
                host.open_sessions();
            }
            9 => host_key_plain(&mut host, KeyCode::Esc).await,
            10 => {
                host_key_plain(&mut host, KeyCode::F(2)).await;
                host_key_plain(&mut host, KeyCode::Esc).await;
            }
            11 => {
                host.execute_effect(Effect::SessionPin(Uuid::new_v4()))
                    .await
            }
            _ => {
                host_key_plain(&mut host, KeyCode::Backspace).await;
                host_type(&mut host, &a.id.to_string()[35..]).await;
            }
        }
        host.execute_effect(effect).await;
        assert!(!path.exists() && !lock.exists(), "case {stale}");
        assert!(!host.state.session_pinned(&a));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pins_merge_independent_terminals_and_prune_deleted_rows_on_next_write() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut left = test_host(&f).await;
    let mut right = test_host(&f).await;
    let a = saved_session(&left, "alpha", None);
    let b = saved_session(&left, "beta", None);
    let (path, _) = files(&left);
    focus(&mut left, &a).await;
    focus(&mut right, &b).await;
    pin(&mut left).await;
    pin(&mut right).await;
    left.open_sessions();
    assert_eq!(&listed(&left)[..2], [a.id, b.id]);
    let before = fs::read(&path).unwrap();
    assert!(left.runtime.repository.delete_session(a.id).unwrap());
    host_key_plain(&mut left, KeyCode::F(5)).await;
    assert_eq!(listed(&left)[0], b.id);
    assert_eq!(fs::read(&path).unwrap(), before);
    pin(&mut left).await;
    let after = fs::read_to_string(&path).unwrap();
    assert!(!after.contains(&a.id.to_string()) && !after.contains(&b.id.to_string()));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn all_project_pins_ignore_stale_preferences_and_recheck_before_opening() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let owner = host.session_id;
    let row = saved_session(&host, "Checked bookmark", None);
    let (path, lock) = files(&host);
    host.open_sessions();
    host_key(&mut host, KeyCode::Char('a'), KeyModifiers::CONTROL).await;
    assert!(matches!(host.state.overlay, Overlay::Workspaces(_)));
    assert!(!path.exists() && !lock.exists());
    host.state.close_overlay();
    focus(&mut host, &row).await;
    pin(&mut host).await;
    // An explicit pin leaves an unlocked file on disk. Move that fixture
    // aside so even an accidental lock acquisition on read is detectable.
    let prior = fixture._root.path().join("prior-pin-lock");
    fs::rename(&lock, &prior).unwrap();
    let original = fs::read(&path).unwrap();
    let mut stale: serde_json::Value = serde_json::from_slice(&original).unwrap();
    stale["pins"][0]["created_at"] = (row.created_at + 1).into();
    host_key(&mut host, KeyCode::Char('a'), KeyModifiers::CONTROL).await;
    let screen = fork_picker::draw(&mut host, 106, 24);
    assert!(screen.contains("[pinned] Checked bookmark"), "{screen}");
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(!lock.exists());
    let stale = serde_json::to_vec(&stale).unwrap();
    fs::write(&path, &stale).unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, owner);
    host.state.close_overlay();
    for data in [&stale[..], b"malformed"] {
        fs::write(&path, data).unwrap();
        host.open_sessions();
        host_key(&mut host, KeyCode::Char('a'), KeyModifiers::CONTROL).await;
        let screen = fork_picker::draw(&mut host, 106, 24);
        assert!(screen.contains("Checked bookmark"), "{screen}");
        assert!(!screen.contains("[pinned]"), "{screen}");
        assert_eq!(fs::read(&path).unwrap(), data);
        assert!(!lock.exists());
        host.state.close_overlay();
    }
    assert!(prior.exists());
    fs::write(&path, &original).unwrap();
    fixture.write_global_config("[permissions]\nread = 'deny'\n");
    host.open_sessions();
    host_key(&mut host, KeyCode::Char('a'), KeyModifiers::CONTROL).await;
    assert!(!fork_picker::draw(&mut host, 106, 24).contains("[pinned]"));
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(!lock.exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pins_keep_last_good_state_on_lock_failure_and_never_replace_bad_preferences() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let a = saved_session(&host, "alpha", None);
    let (path, lock) = files(&host);
    focus(&mut host, &a).await;
    pin(&mut host).await;
    let original = fs::read(&path).unwrap();
    let guard = StoreLock::acquire(&lock).unwrap();
    pin(&mut host).await;
    assert!(rendered_screen(&host.state).contains("busy or unavailable"));
    assert!(host.state.session_pinned(&a));
    assert_eq!(fs::read(&path).unwrap(), original);
    drop(guard);
    let mut wrong: serde_json::Value = serde_json::from_slice(&original).unwrap();
    wrong["workspace"] = "other-workspace".into();
    let mut duplicate: serde_json::Value = serde_json::from_slice(&original).unwrap();
    duplicate["pins"] = serde_json::json!([duplicate["pins"][0], duplicate["pins"][0]]);
    for invalid in [
        b"not json".to_vec(),
        serde_json::to_vec(&duplicate).unwrap(),
        serde_json::to_vec(&wrong).unwrap(),
        vec![b'x'; 128 * 1024 + 1],
    ] {
        fs::write(&path, &invalid).unwrap();
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert!(!host.state.session_pinned(&a));
        assert!(rendered_screen(&host.state).contains("Session pins unavailable"));
        pin(&mut host).await;
        assert_eq!(fs::read(&path).unwrap(), invalid);
    }
    fs::write(&path, &original).unwrap();
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(host.state.session_pinned(&a));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn padded_session_id_ignores_pinned_lookalikes_and_preserves_archive_rules() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    let real = saved_session(&host, "Original", None);
    let title = saved_session(&host, &real.id.to_string(), None);
    focus(&mut host, &title).await;
    pin(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host
        .runtime
        .repository
        .set_session_archived(real.id, true)
        .is_ok());
    for query in [real.id.to_string(), format!("\u{2003}{}\u{a0}", real.id)] {
        host.open_sessions();
        host.state.handle_paste(&query);
        assert_eq!(host.state.pin_slots(), [title.id]);
        assert_eq!(listed(&host), [real.id]);
        assert!(host.state.session_is_archived(real.id));
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert_eq!(listed(&host), [real.id]);
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    host.open_sessions();
    host.state
        .handle_paste(&format!("  @session:{}  ", real.id));
    assert!(listed(&host).is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.runtime.repository.delete_session(real.id).unwrap());
    host.open_sessions();
    host.state.handle_paste(&format!(" {} ", real.id));
    assert!(listed(&host).is_empty());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, original);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pins_never_promote_an_id_like_title_after_reorder_refresh_or_delete() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let target = saved_session(&host, "target", None);
    let lookalike = saved_session(&host, &target.id.to_string(), None);
    focus(&mut host, &lookalike).await;
    pin(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.execute_effect(Effect::FindSession {
        session: host.session_id,
        id: target.id,
    })
    .await;
    assert_eq!(listed(&host), [target.id]);
    pin(&mut host).await;
    assert!(host.state.session_pinned(&target));
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(listed(&host), [target.id]);
    assert!(host.runtime.repository.delete_session(target.id).unwrap());
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(listed(&host).is_empty());
    let id = host.session_id;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, id);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pins_refuse_project_local_storage_and_a_replaced_directory() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let target = saved_session(&host, "target", None);
    let (path, lock) = files(&host);
    let user_dir = host.runtime.loaded.paths.data_dir.clone();
    let local = f.workspace.join("local");
    fs::create_dir(&local).unwrap();
    host.runtime.loaded.paths.data_dir = local.clone();
    focus(&mut host, &target).await;
    pin(&mut host).await;
    assert!(fs::read_dir(&local).unwrap().next().is_none());
    host.runtime.loaded.paths.data_dir = user_dir;
    focus(&mut host, &target).await;
    let effect = host.state.request_session_pin().pop().unwrap();
    fs::rename(&f.workspace, f.workspace.with_extension("previous")).unwrap();
    fs::create_dir(&f.workspace).unwrap();
    host.execute_effect(effect).await;
    assert!(!path.exists() && !lock.exists());
    assert!(!host.state.session_pinned(&target));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pins_refuse_links_and_stale_identity_without_touching_the_original_file() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let target = saved_session(&host, "target", None);
    let (path, lock) = files(&host);
    focus(&mut host, &target).await;
    pin(&mut host).await;
    let original = fs::read(&path).unwrap();
    let mut mismatched: serde_json::Value = serde_json::from_slice(&original).unwrap();
    mismatched["pins"][0]["created_at"] = (target.created_at + 1).into();
    let stale = serde_json::to_vec(&mismatched).unwrap();
    fs::write(&path, &stale).unwrap();
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(!host.state.session_pinned(&target));
    assert_eq!(fs::read(&path).unwrap(), stale);

    fs::write(&path, &original).unwrap();
    let outside = path.with_extension("other");
    fs::hard_link(&path, &outside).unwrap();
    host_key_plain(&mut host, KeyCode::F(5)).await;
    pin(&mut host).await;
    assert!(!host.state.session_pinned(&target));
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read(&outside).unwrap(), original);
    fs::remove_file(&path).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        host_key_plain(&mut host, KeyCode::F(5)).await;
        pin(&mut host).await;
        assert!(!host.state.session_pinned(&target));
        assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
        fs::remove_file(&path).unwrap();
    }
    fs::remove_file(&lock).unwrap();
    fs::hard_link(&outside, &lock).unwrap();
    host_key_plain(&mut host, KeyCode::F(5)).await;
    pin(&mut host).await;
    assert!(!path.exists());
    assert_eq!(fs::read(&outside).unwrap(), original);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn open_pin_key(host: &mut Host, key: char) {
    host_key(host, KeyCode::Char(key), KeyModifiers::ALT).await;
}
async fn pin_saved(host: &mut Host, row: &SessionRecord) {
    focus(host, row).await;
    pin(host).await;
    assert!(host.state.session_pinned(row));
    host_key_plain(host, KeyCode::Esc).await;
}

#[tokio::test]
async fn numbered_pins_follow_pin_order_even_when_filtered_and_do_not_replace_tab_numbers() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.options.mini_replay = mini.then_some(2);
        host.state.mini_replay = host.options.mini_replay;
        let owner = host.session_id;
        let one = saved_session(&host, "Alpha slot", None);
        let two = saved_session(&host, "Beta slot", None);
        let three = saved_session(&host, "Gamma slot", None);
        for row in [&two, &one, &three] {
            pin_saved(&mut host, row).await;
        }
        let (path, _) = files(&host);
        let pins = std::fs::read(&path).unwrap();
        host.state.composer.set_text("preserve my draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        host.open_sessions();
        assert_eq!(host.state.pin_slots(), [two.id, one.id, three.id]);
        host_type(&mut host, "Alpha slot").await;
        let view = rendered_screen(&host.state);
        assert!(
            view.contains("Alt+2") && view.contains("Alpha slot"),
            "{view}"
        );
        open_pin_key(&mut host, '1').await;
        assert_eq!(host.session_id, owner);
        assert_eq!(listed(&host), [one.id]);
        open_pin_key(&mut host, '2').await;
        assert_eq!(host.session_id, one.id);
        assert!(host.state.overlay.is_none());
        assert!(host.state.composer.is_empty());
        submit_draft(&mut host, "/sessions pin 3").await;
        assert_eq!(host.session_id, three.id);
        assert!(host.state.composer.is_empty());
        workspace_shortcut(&mut host, '1').await;
        assert_eq!(host.session_id, owner);
        assert_eq!(host.state.composer.text(), "preserve my draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        open_pin_key(&mut host, '1').await;
        assert_eq!(host.session_id, two.id);
        workspace_shortcut(&mut host, '2').await;
        assert_eq!(host.session_id, one.id);
        assert!(host.state.composer.is_empty());
        assert_eq!(std::fs::read(path).unwrap(), pins);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn pin_slots_are_bounded_and_compact_after_archive_deletion_or_move() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let chats = (0..11)
        .map(|n| saved_session(&host, &format!("named {n}"), None))
        .collect::<Vec<_>>();
    for row in &chats {
        pin_saved(&mut host, row).await;
    }
    let repo = host.runtime.repository.clone();
    let (path, _) = files(&host);
    let before = fs::read(&path).unwrap();
    host.open_sessions();
    assert_eq!(
        host.state.pin_slots(),
        chats[..9].iter().map(|s| s.id).collect::<Vec<_>>()
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    repo.set_session_archived(chats[0].id, true).unwrap();
    assert!(repo.delete_session(chats[2].id).unwrap());
    repo.move_session_to_workspace(chats[3].id, "/other")
        .unwrap();
    open_pin_key(&mut host, '1').await;
    assert_eq!(host.session_id, chats[1].id);
    open_pin_key(&mut host, '2').await;
    assert_eq!(host.session_id, chats[4].id);
    open_pin_key(&mut host, '9').await;
    assert_eq!(host.session_id, chats[4].id);
    repo.set_session_archived(chats[0].id, false).unwrap();
    open_pin_key(&mut host, '9').await;
    assert_eq!(host.session_id, chats[10].id);
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn pinned_picker_rejects_stale_slots_instead_of_visiting_a_different_chat() {
    let provider = MockAnthropic::start().await;
    for reason in [
        "archive",
        "move",
        "delete",
        "rename",
        "profile",
        "workspace",
        "repin",
        "pending",
        "other",
        "closed",
        "mode",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let owner = host.session_id;
        let first = saved_session(&host, "first pin", None);
        let second = saved_session(&host, "second pin", None);
        pin_saved(&mut host, &first).await;
        pin_saved(&mut host, &second).await;
        host.state.composer.set_text("my unsent input");
        host.open_sessions();
        let effects = host.state.handle_key(
            KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT),
            Instant::now(),
        );
        assert!(matches!(effects.as_slice(), [Effect::OpenPin { .. }]));
        let alt = tempfile::tempdir().unwrap();
        let repo = host.runtime.repository.clone();
        match reason {
            "archive" => repo.set_session_archived(first.id, true).unwrap(),
            "move" => {
                repo.move_session_to_workspace(first.id, "/other").unwrap();
            }
            "delete" => assert!(repo.delete_session(first.id).unwrap()),
            "rename" => {
                repo.update_session_title(first.id, "renamed").unwrap();
            }
            "profile" => {
                let (path, _) = files(&host);
                fs::copy(&path, alt.path().join(path.file_name().unwrap())).unwrap();
                host.runtime.loaded.paths.data_dir = alt.path().canonicalize().unwrap();
            }
            "workspace" => host.state.workspace_root = alt.path().to_owned(),
            "repin" => {
                let mut peer = test_host(&f).await;
                focus(&mut peer, &first).await;
                pin(&mut peer).await;
                assert!(!peer.state.session_pinned(&first));
            }
            "pending" => host
                .state
                .present_permission(opencode_core::PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: owner,
                    action: opencode_core::PermissionAction::Read,
                    target: "pending".into(),
                    description: None,
                }),
            "other" => host.state.session_id = Some(Uuid::new_v4()),
            "closed" => host.state.close_overlay(),
            _ => assert!(host.state.begin_session_rename()),
        }
        for effect in effects {
            host.execute_effect(effect).await;
        }
        assert_eq!(host.session_id, owner, "{reason}");
        assert_eq!(host.state.composer.text(), "my unsent input", "{reason}");
        assert_eq!(host.state.tabs.open.len(), 1, "{reason}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn invalid_pin_commands_and_modified_or_repeated_keys_remain_local() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let owner = host.session_id;
    let chat = saved_session(&host, "shortcut", None);
    pin_saved(&mut host, &chat).await;
    for line in [
        "/sessions pin",
        "/sessions pin 0",
        "/sessions pin 10",
        "/sessions pin 01",
        "/sessions PIN extra",
        "/sessions pin 1 extra",
        "/sessions pin 9",
    ] {
        submit_draft(&mut host, line).await;
        assert_eq!(host.session_id, owner, "{line}");
        assert_eq!(host.state.composer.text(), line);
        host.state.composer.clear();
        host.state.close_overlay();
    }
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let mut key = KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT);
        key.kind = kind;
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
    }
    for modifier in [
        KeyModifiers::ALT | KeyModifiers::SHIFT,
        KeyModifiers::ALT | KeyModifiers::CONTROL,
    ] {
        host_key(&mut host, KeyCode::Char('1'), modifier).await;
        assert_eq!(host.session_id, owner);
    }
    host.state.composer.clear();
    host.state.composer.set_text("kept");
    host.state.open_help();
    open_pin_key(&mut host, '1').await;
    assert!(matches!(host.state.overlay, Overlay::Help));
    host.state.close_overlay();
    host.state.user_shell = UserShell::Editing;
    open_pin_key(&mut host, '1').await;
    host.state.user_shell = UserShell::Off;
    assert_eq!(host.session_id, owner);
    assert!(host.state.composer.history().is_empty());
    host.state.composer.clear();
    type_into(&mut host.state, "/sessions pin 1");
    let actions = press_key(&mut host.state, KeyCode::Enter);
    assert!(matches!(actions.as_slice(), [Effect::OpenPin { .. }]));
    host.state.composer.set_text("newer private draft");
    for effect in actions {
        host.execute_effect(effect).await;
    }
    assert_eq!(host.session_id, owner);
    assert_eq!(host.state.composer.text(), "newer private draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pin_switch_keeps_the_same_live_job_and_requires_its_pending_question_first() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("left-pin", "question", &question_args_one()),
        text_sse("left done"),
    ])
    .await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let left = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    let right = saved_session(&host, "idle pin", None);
    pin_saved(&mut host, &left).await;
    pin_saved(&mut host, &right).await;
    let third = saved_session(&host, "another idle chat", None);
    pin_saved(&mut host, &third).await;
    submit_draft(&mut host, "ask left").await;
    let job = host.active_job.unwrap();
    let runner = host.turn_runner.clone().unwrap();
    host.state.composer.set_text("left unsent");
    open_pin_key(&mut host, '2').await;
    assert_eq!(host.session_id, right.id);
    host.state.composer.set_text("right unsent");
    super::live_turns::wait_for_tab(&mut host, left.id, true).await;
    open_pin_key(&mut host, '3').await;
    assert_eq!(host.session_id, third.id);
    assert!(host.live_tabs[&left.id].state.pending_question.is_some());
    assert!(host.state.composer.is_empty());
    open_pin_key(&mut host, '1').await;
    assert_eq!(host.session_id, left.id);
    let question = host.state.pending_question.as_ref().unwrap().question_id;
    open_pin_key(&mut host, '2').await;
    assert_eq!(host.session_id, left.id);
    assert_eq!(host.active_job, Some(job));
    assert_eq!(
        host.state.pending_question.as_ref().unwrap().question_id,
        question
    );
    assert_eq!(host.state.composer.text(), "left unsent");
    assert!(!runner.is_cancelled());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    open_pin_key(&mut host, '2').await;
    assert_eq!(host.session_id, right.id);
    assert_eq!(host.state.composer.text(), "right unsent");
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn local_assignments_switch_live_tabs_or_pins_without_swapping_drafts() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.options.mini_replay = mini.then_some(2);
        host.state.mini_replay = host.options.mini_replay;
        let first = host.session_id;
        let second = saved_session(&host, "My pinned chat", None);
        pin_saved(&mut host, &second).await;
        let (path, _) = files(&host);
        let before_pins = fs::read(&path).unwrap();
        host.state.view.f11_leader = true;
        host.state.view.alt_arrow_tabs = true;
        host.state.view.leader_pins = true;
        host.state.view.save(&fixture.paths.data_dir, None).unwrap();
        host.state.composer.set_text("first draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        host_key_plain(&mut host, KeyCode::F(11)).await;
        host_key_plain(&mut host, KeyCode::Char('1')).await;
        assert_eq!(host.session_id, second.id);
        host.state.composer.set_text("second draft");
        host_key(&mut host, KeyCode::Char('1'), KeyModifiers::CONTROL).await;
        assert_eq!(host.session_id, first);
        assert_eq!(host.state.composer.text(), "first draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        host_key(&mut host, KeyCode::Down, KeyModifiers::ALT).await;
        assert_eq!(host.session_id, second.id);
        assert_eq!(host.state.composer.text(), "second draft");
        host_key(&mut host, KeyCode::Up, KeyModifiers::ALT).await;
        assert_eq!(host.session_id, first);
        workspace_shortcut(&mut host, '1').await;
        assert_eq!(host.session_id, second.id);
        assert_eq!(host.state.composer.text(), "second draft");
        assert_eq!(fs::read(path).unwrap(), before_pins);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_literal_pins_cannot_outrank_a_referenced_chat() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let target = saved_session(&host, "Referenced chat", None);
    let marker = format!("@session:{}", target.id);
    let spoof = saved_session(&host, &marker, None);
    focus(&mut host, &spoof).await;
    pin(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.open_sessions();
    host.state.handle_paste(&marker);
    assert_eq!(listed(&host), [target.id], "pinned impostor {}", spoof.id);
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(listed(&host), [target.id]);
    assert!(host.runtime.repository.delete_session(target.id).unwrap());
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(listed(&host).is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn session_literal_stays_primary_only_and_preserves_ordinary_title_and_bare_id_searches() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let active = host.session_id;
    let target = saved_session(&host, "Review design", None);
    let child = saved_session(&host, "Child task", Some(target.id));
    let repo = host.runtime.repository.clone();
    repo.set_session_archived(target.id, true).unwrap();
    for id in [child.id, target.id] {
        let marker = format!("@session:{id}");
        let _ = saved_session(&host, &marker, None);
        host.open_sessions();
        host.state.handle_paste(&marker);
        assert!(listed(&host).is_empty());
        let _ = fork_picker::draw(&mut host, 100, 22);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, active);
        host.open_sessions();
        host.state.handle_paste(&id.to_string());
        assert_eq!(listed(&host), [id]);
    }
    repo.set_session_archived(target.id, false).unwrap();
    host.open_sessions();
    assert!(fork_picker::draw(&mut host, 108, 24).contains("paste @session:ID"));
    for ch in format!(
        "\u{00a0} @session:{}  ",
        target.id.to_string().to_uppercase()
    )
    .chars()
    {
        assert!(host.state.push_session_filter_char(ch));
    }
    assert_eq!(listed(&host), [target.id]);
    assert!(host.state.local_scope.is_some());
    while host.state.backspace_session_filter() {}
    assert!(host.state.local_scope.is_none());
    host.state.handle_paste("design Review");
    assert_eq!(listed(&host), [target.id]);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pins_follow_the_selected_history_instead_of_the_shared_user_directory() {
    let provider = MockAnthropic::start().await;
    let mut fixture = TuiFixture::new(&provider.base_url);
    let base = fixture.paths.clone();
    fixture.paths = base
        .clone()
        .with_history_database("history/work.db".as_ref())
        .unwrap();
    let mut host = test_host(&fixture).await;
    let row = saved_session(&host, "Work only", None);
    pin_saved(&mut host, &row).await;
    let (path, lock) = files(&host);
    assert!(!path.exists() && !lock.exists());
    let selected = base
        .data_dir
        .join("history-state/work")
        .join(path.file_name().unwrap());
    let saved = fs::read(&selected).unwrap();
    fixture.paths = base;
    let mut ordinary = test_host(&fixture).await;
    let other = saved_session(&ordinary, "Default", None);
    pin_saved(&mut ordinary, &other).await;
    assert!(path.exists());
    assert_eq!(fs::read(&selected).unwrap(), saved);
    assert!(!ordinary.state.session_pinned(&row));
    assert!(!host.state.session_pinned(&other));
}
