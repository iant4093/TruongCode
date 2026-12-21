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
