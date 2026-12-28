use super::display::press;
use super::*;
use crate::tui::{display::Setting, tabs::persistence::LIMIT};
use crossterm::event::KeyEventKind;
use opencode_storage::{repository::NewSession, snapshots::workspace_hash};
use std::fs;

fn file(host: &Host) -> std::path::PathBuf {
    host.runtime.loaded.paths.data_dir.join(format!(
        "tui-tabs-{}.json",
        workspace_hash(&host.runtime.workspace_root)
    ))
}

fn ids(host: &Host) -> Vec<Uuid> {
    host.state.tabs.open.iter().map(|row| row.id).collect()
}

fn select(host: &mut Host) {
    let selected = Setting::ALL
        .iter()
        .position(|option| *option == Setting::RememberTabs)
        .unwrap();
    host.state.overlay = Overlay::Transcript { selected };
}

async fn toggle(host: &mut Host) {
    let enabled = host.state.view.remember_tabs;
    select(host);
    let shown = fork_picker::draw(host, 100, 30);
    assert!(
        shown.contains("Remember open tabs") && shown.contains("Reopen tabs for this project"),
        "{shown}"
    );
    assert!(host.state.tabs.memory_frame.is_some());
    press(host, KeyCode::Enter).await;
    assert_eq!(host.state.view.remember_tabs, !enabled);
    press(host, KeyCode::Esc).await;
}

async fn launch(fixture: &TuiFixture, id: Option<Uuid>) -> Host {
    let runtime = Runtime::build(fixture.options().runtime_options())
        .await
        .unwrap();
    restore_tabs(fixture, runtime, id)
}

fn restore_tabs(fixture: &TuiFixture, runtime: Runtime, id: Option<Uuid>) -> Host {
    let existing = id.map(|id| runtime.repository.get_session(id).unwrap().unwrap());
    let mut host = Host::open(runtime, fixture.options(), existing, None).unwrap();
    host.restore_open_tabs();
    host
}

#[tokio::test]
async fn tab_memory_preserves_order_and_the_launch_choice_without_background_history_or_drafts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = launch(&fixture, None).await;
    let first = host.session_id;
    host.rename_session(first, "First TITLE_PRIVATE".into());
    host.state.composer.set_text("DO_NOT_REMEMBER");
    host.new_session();
    let second = host.session_id;
    host.new_session();
    let third = host.session_id;
    assert_eq!(ids(&host), [first, second, third]);
    let path = file(&host);
    host.checkpoint_open_tabs();
    assert!(!path.exists());
    assert_eq!(ids(&launch(&fixture, Some(second)).await), [second]);
    host.state.tabs.move_tab(third, first);
    let order = ids(&host);
    assert_ne!(order, [first, second, third]);
    toggle(&mut host).await;
    let repo = &host.runtime.repository;
    repo.update_session_title(first, "Renamed tab").unwrap();
    repo.append_message(&Message::text(
        first,
        Role::Assistant,
        "PRIVATE_BODY",
        opencode_core::now_millis(),
    ))
    .unwrap();
    let bytes = fs::read_to_string(&path).unwrap();
    for item in &order {
        assert!(bytes.contains(&item.to_string()));
    }
    for marker in [
        "PRIVATE",
        "Renamed",
        "DO_NOT_REMEMBER",
        "workspace/",
        "test-model",
        "tui-test-key",
    ] {
        assert!(!bytes.contains(marker), "{marker}");
    }
    assert!(!bytes.contains(&host.runtime.workspace_key));
    let mut resumed = launch(&fixture, Some(second)).await;
    assert_eq!(resumed.session_id, second);
    assert_eq!(ids(&resumed), order);
    assert_eq!(resumed.state.tabs.find(first).unwrap().title, "Renamed tab");
    assert!(!resumed.state.tab_has_draft(first));
    assert!(!fork_picker::draw(&mut resumed, 132, 32).contains("PRIVATE_BODY"));
    assert!(!resumed.state.tabs.open.iter().any(|tab| tab.unread()));
    assert!(resumed.state.tabs.closed().next().is_none());
    assert_eq!(resumed.state.composer.text(), "");
    assert!(resumed.active_job.is_none());
    let fresh = launch(&fixture, None).await;
    assert!(!order.contains(&fresh.session_id));
    assert_eq!(ids(&fresh), [order, vec![fresh.session_id]].concat());
    assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
}

#[tokio::test]
async fn tab_memory_is_off_without_consent_and_toggles_only_on_a_current_visible_press() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("tui-view.json", r#"{"remember_tabs":true}"#);
    fs::write(
        fixture.paths.data_dir.join("tui-view.json"),
        r#"{"remember_tabs":true}"#,
    )
    .unwrap();
    let mut host = launch(&fixture, None).await;
    let path = file(&host);
    for case in [
        "never", "small", "resize", "repeat", "paste", "blur", "stale", "denied",
    ] {
        select(&mut host);
        if case != "never" {
            fork_picker::draw(&mut host, 100, 26);
        }
        let mut key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let owner = host.session_id;
        match case {
            "small" => {
                fork_picker::draw(&mut host, 28, 5);
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(55, 15)).await;
            }
            "repeat" => key.kind = KeyEventKind::Repeat,
            "paste" => {
                host.handle_terminal_event(Event::Paste("x".into())).await;
            }
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "stale" => host.state.session_id = Some(Uuid::new_v4()),
            "denied" => {
                fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n")
            }
            _ => {}
        }
        host.handle_terminal_event(Event::Key(key)).await;
        assert!(!host.state.view.remember_tabs, "{case}");
        assert!(!path.exists(), "{case}");
        host.state.session_id = Some(owner);
    }
    fixture.write_global_config("");
    select(&mut host);
    host.state.typed_settings("remember open tabs");
    let shown = fork_picker::draw(&mut host, 96, 28);
    assert!(shown.contains("Remember open tabs"), "{shown}");
    press(&mut host, KeyCode::Right).await;
    assert!(host.state.view.remember_tabs);
    assert!(path.exists());
    toggle(&mut host).await;
    assert!(!host.state.view.remember_tabs);
    assert!(!fs::read_to_string(&path)
        .unwrap()
        .contains(&host.session_id.to_string()));
}

#[tokio::test]
async fn tab_memory_other_windows_cannot_overwrite_the_layout_or_undo_opt_out() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut first = launch(&fixture, None).await;
    first.new_session();
    toggle(&mut first).await;
    let mut stale = launch(&fixture, Some(first.session_id)).await;
    first.new_session();
    first.checkpoint_open_tabs();
    let path = file(&first);
    let latest = fs::read(&path).unwrap();
    assert!(String::from_utf8_lossy(&latest).contains(&first.session_id.to_string()));
    stale.new_session();
    stale.checkpoint_open_tabs();
    assert_eq!(fs::read(&path).unwrap(), latest);
    let mut other = launch(&fixture, Some(first.session_id)).await;
    assert_eq!(ids(&other), ids(&first));
    toggle(&mut first).await;
    let disabled = fs::read(&path).unwrap();
    other.new_session();
    other.checkpoint_open_tabs();
    assert_eq!(fs::read(&path).unwrap(), disabled);
    assert_eq!(
        ids(&launch(&fixture, Some(other.session_id)).await),
        [other.session_id]
    );
}

#[tokio::test]
async fn tab_memory_omits_archives_denials_deleted_chats_worker_aliases_and_other_projects() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = launch(&fixture, None).await;
    let mut once_open = Vec::new();
    for title in ["archived", "denied", "deleted", "protected", "reused"] {
        let id = host.session_id;
        host.rename_session(id, title.into());
        once_open.push(id);
        host.new_session();
    }
    let active = host.session_id;
    toggle(&mut host).await;
    let path = file(&host);
    let repo = &host.runtime.repository;
    repo.set_session_archived(once_open[0], true).unwrap();
    repo.delete_session(once_open[2]).unwrap();
    repo.update_session_title(once_open[3], "tab contains tui-test-key")
        .unwrap();
    fixture.write_global_config(&format!(
        "[permissions.read]\n'history://{}'='deny'\n",
        once_open[1]
    ));
    let worker = repo
        .create_session(
            &NewSession::new(&host.runtime.workspace_key, "test-model").with_parent_id(active),
        )
        .unwrap();
    let foreign = repo
        .create_session(&NewSession::new("elsewhere", "test-model"))
        .unwrap();
    let mut file: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let tabs = file["tabs"].as_array_mut().unwrap();
    tabs[4]["created"] = serde_json::json!(42);
    for row in [foreign, worker] {
        tabs.push(serde_json::json!({"id":row.id,"created":row.created_at}));
    }
    fs::write(&path, file.to_string()).unwrap();
    let restored = launch(&fixture, Some(active)).await;
    assert_eq!(ids(&restored), [once_open[3], active]);
    assert_eq!(
        restored.state.tabs.find(once_open[3]).unwrap().title,
        "Private chat"
    );
    fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
    let mut denied = launch(&fixture, Some(active)).await;
    assert_eq!(ids(&denied), [active]);
    denied.checkpoint_open_tabs();
    assert_eq!(fs::read_to_string(&path).unwrap(), file.to_string());
}

#[tokio::test]
async fn tab_memory_caps_active_layout_and_never_replaces_unknown_files() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = launch(&fixture, None).await;
    for _ in 0..LIMIT + 3 {
        let row = host.runtime.create_session().unwrap();
        assert!(host.state.tabs.register_handoff(&row));
    }
    let original = host.session_id;
    host.state.tabs.open.rotate_left(1);
    toggle(&mut host).await;
    let restored = launch(&fixture, Some(original)).await;
    let expected = ids(&host)
        .into_iter()
        .take(LIMIT - 1)
        .chain([original])
        .collect::<Vec<_>>();
    assert_eq!(ids(&restored), expected);
    let target = file(&host);
    let value: serde_json::Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    for case in [
        "bad",
        "future",
        "duplicate",
        "too many",
        "nil",
        "wrong scope",
        "large",
    ] {
        let mut data = value.clone();
        let mut content = None;
        match case {
            "future" => data["version"] = serde_json::json!(2),
            "duplicate" => data["tabs"][2] = data["tabs"][1].clone(),
            "too many" => data["tabs"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"id":Uuid::new_v4(),"created":2})),
            "nil" => data["tabs"][0]["id"] = serde_json::json!(Uuid::nil()),
            "wrong scope" => data["storage"] = serde_json::json!([0, 0]),
            "large" => content = Some(" ".repeat(64 * 1024)),
            _ => content = Some("{".into()),
        }
        let bytes = content.unwrap_or_else(|| data.to_string());
        fs::write(&target, &bytes).unwrap();
        let mut blocked = launch(&fixture, Some(original)).await;
        assert_eq!(ids(&blocked), [original], "{case}");
        assert!(!blocked.state.view.remember_tabs, "{case}");
        select(&mut blocked);
        fork_picker::draw(&mut blocked, 95, 32);
        press(&mut blocked, KeyCode::Enter).await;
        assert!(!blocked.state.view.remember_tabs, "{case}");
        blocked.checkpoint_open_tabs();
        assert_eq!(fs::read_to_string(&target).unwrap(), bytes, "{case}");
    }
}

#[tokio::test]
async fn tab_memory_is_bound_to_the_original_physical_workspace() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = launch(&fixture, None).await;
    host.new_session();
    toggle(&mut host).await;
    let path = file(&host);
    let before = fs::read(&path).unwrap();
    let original = fixture.workspace.with_file_name("moved-aside");
    fs::rename(&fixture.workspace, &original).unwrap();
    fs::create_dir(&fixture.workspace).unwrap();
    fs::copy(
        original.join("opencode.toml"),
        fixture.workspace.join("opencode.toml"),
    )
    .unwrap();
    host.state.tabs.open.reverse();
    host.checkpoint_open_tabs();
    let resumed = launch(&fixture, Some(host.session_id)).await;
    assert_eq!(ids(&resumed), [host.session_id]);
    assert!(!resumed.state.view.remember_tabs);
    assert_eq!(fs::read(path).unwrap(), before);
}

#[cfg(unix)]
#[tokio::test]
async fn tab_memory_refuses_symlinked_file_and_user_data_ancestor() {
    use std::os::unix::fs::symlink;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = launch(&fixture, None).await;
    host.new_session();
    toggle(&mut host).await;
    let path = file(&host);
    let elsewhere = path.with_file_name("private-old-tabs");
    fs::rename(&path, &elsewhere).unwrap();
    let before = fs::read(&elsewhere).unwrap();
    symlink(&elsewhere, &path).unwrap();
    host.state.tabs.open.reverse();
    host.checkpoint_open_tabs();
    let child = launch(&fixture, Some(host.session_id)).await;
    assert_eq!(ids(&child), [host.session_id]);
    assert!(!child.state.view.remember_tabs);
    assert_eq!(fs::read(&elsewhere).unwrap(), before);
    fs::remove_file(&path).unwrap();
    fs::rename(&elsewhere, &path).unwrap();
    let data_parent = path.parent().unwrap().parent().unwrap();
    let saved = data_parent.with_file_name("real-data");
    fs::rename(data_parent, &saved).unwrap();
    symlink(&saved, data_parent).unwrap();
    host.checkpoint_open_tabs();
    assert_eq!(fs::read(&path).unwrap(), before);
    // A fresh launch must now reject the linked history directory
    // before reading any tab files. An already-open repository can
    // still reach tab restoration and needs its own independent guard.
    assert!(matches!(
        Runtime::build(fixture.options().runtime_options()).await,
        Err(crate::runtime::RuntimeError::Storage(_))
    ));
    let runtime = Runtime::build(
        fixture
            .options()
            .runtime_options()
            .with_repository(host.runtime.repository.clone())
            .with_snapshot_manager(host.runtime.snapshot_manager.clone()),
    )
    .await
    .unwrap();
    let resumed = restore_tabs(&fixture, runtime, Some(host.session_id));
    assert!(!resumed.state.view.remember_tabs);
    assert_eq!(ids(&resumed), [host.session_id]);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn tab_memory_changes_project_with_the_tabs_and_survives_reload_without_copying_consent() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let other = second_workspace(&fixture);
    let mut host = launch(&fixture, None).await;
    let source = file(&host);
    toggle(&mut host).await;
    host.new_session();
    let active = host.session_id;
    host.rename_session(active, "Source target".into());
    let expected = ids(&host);
    submit_draft(&mut host, "/reload").await;
    assert_eq!(ids(&host), expected);
    assert!(host.state.view.remember_tabs);
    submit_draft(&mut host, "/open ../second project").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.runtime.workspace_root, other);
    assert!(!host.state.view.remember_tabs);
    let dest = file(&host);
    assert_ne!(source, dest);
    host.checkpoint_open_tabs();
    assert!(!dest.exists());
    let prior = fs::read_to_string(&source).unwrap();
    assert!(prior.contains(&active.to_string()));
    assert!(!prior.contains(&host.session_id.to_string()));
    workspace_shortcut(&mut host, 'p').await;
    host_type(&mut host, "Source target").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, active);
    assert_eq!(ids(&host), expected);
    assert!(host.state.view.remember_tabs);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn tab_memory_keeps_separate_generations_for_local_histories() {
    let provider = MockAnthropic::start().await;
    let mut fixture = TuiFixture::new(&provider.base_url);
    let base = fixture.paths.clone();
    fixture.paths = base
        .clone()
        .with_history_database("history/alpha.db".as_ref())
        .unwrap();
    let mut host = launch(&fixture, None).await;
    let first = host.session_id;
    host.new_session();
    let second = host.session_id;
    toggle(&mut host).await;
    let ordinary = file(&host);
    assert!(!ordinary.exists());
    let alpha = base
        .data_dir
        .join("history-state/alpha")
        .join(ordinary.file_name().unwrap());
    assert!(alpha.is_file());
    let receipt = fs::read(&alpha).unwrap();
    fixture.paths = base
        .clone()
        .with_history_database("history/beta.db".as_ref())
        .unwrap();
    let mut next = launch(&fixture, None).await;
    assert!(!next.state.view.remember_tabs);
    assert_eq!(ids(&next), [next.session_id]);
    toggle(&mut next).await;
    assert_eq!(fs::read(&alpha).unwrap(), receipt);
    fixture.paths = base
        .with_history_database("history/alpha.db".as_ref())
        .unwrap();
    let restored = launch(&fixture, Some(second)).await;
    assert!(restored.state.view.remember_tabs);
    assert_eq!(ids(&restored), [first, second]);
    assert!(!ordinary.exists());
}
