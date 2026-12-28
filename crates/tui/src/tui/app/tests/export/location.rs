use super::*;
use crate::tui::export::Location;

async fn options(host: &mut Host) {
    conversation(host);
    workspace_shortcut(host, 'x').await;
    host_type(host, "work_notes").await;
    let initial = draw(host, 112, 28);
    assert!(
        initial.contains("Location  TruongCode") && initial.contains("↓ location"),
        "{initial}"
    );
    host_key_plain(host, KeyCode::Down).await;
    let location = draw(host, 112, 28);
    assert!(location.contains("‹ TruongCode ›"), "{location}");
}

async fn project(host: &mut Host) {
    options(host).await;
    host_key_plain(host, KeyCode::Left).await;
    let shown = draw(host, 112, 28);
    assert!(
        shown.contains("‹ Project ›") && shown.contains("committed to Git"),
        "{shown}"
    );
    assert_eq!(
        dialog(host).shown_path(),
        host.runtime.workspace_root.join("exports/work_notes.md")
    );
}

#[tokio::test]
async fn temporary_location_survives_a_format_change_but_never_escape_or_reopen() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    options(&mut host).await;
    draw(&mut host, 30, 8);
    host_key_plain(&mut host, KeyCode::Char(' ')).await;
    assert!(dialog(&host).destination.location == Location::App);
    draw(&mut host, 112, 28);
    host_key_plain(&mut host, KeyCode::Char(' ')).await;
    let shown = draw(&mut host, 112, 28);
    assert!(
        shown.contains("‹ Temporary ›") && shown.contains("remove temporary files"),
        "{shown}"
    );
    let path = dialog(&host).shown_path();
    assert!(!path.parent().unwrap().exists());
    host_key_plain(&mut host, KeyCode::Up).await;
    host_key_plain(&mut host, KeyCode::Right).await;
    assert!(dialog(&host).format == Format::Plain);
    assert_eq!(dialog(&host).shown_path(), path.with_extension("txt"));
    review(&mut host).await;
    assert!(draw(&mut host, 112, 28).contains("remove temporary files"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    workspace_shortcut(&mut host, 'x').await;
    assert!(dialog(&host).destination.location == Location::App);
    assert!(!path.parent().unwrap().exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn project_location_requires_a_rendered_warning_then_copies_exactly_the_saved_path() {
    for stale in [false, true] {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.composer.set_text("watch the draft");
        project(&mut host).await;
        let path = dialog(&host).shown_path();
        review(&mut host).await;
        let screen = draw(&mut host, 112, 28);
        assert!(
            screen.contains("committed to Git") && screen.contains("Ctrl+Y save"),
            "{screen}"
        );
        draw(&mut host, 30, 8);
        save(&mut host).await;
        assert!(!path.parent().unwrap().exists());
        draw(&mut host, 112, 28);
        save(&mut host).await;
        assert!(draw(&mut host, 112, 28).contains("C copy path"));
        assert!(fs::read_to_string(&path).unwrap().contains("public answer"));
        if stale {
            fixture.write_global_config("[permissions]\nread='deny'\n");
        }
        let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
        let mut copied = None;
        assert!(
            host.copy_export_path(key, async |text| {
                assert!(copied.replace(text.to_owned()).is_none());
                Ok("Copied to clipboard.")
            })
            .await
        );
        assert_eq!(copied.as_deref(), if stale { None } else { path.to_str() });
        assert_eq!(host.state.composer.text(), "watch the draft");
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }
}

#[tokio::test]
async fn project_location_denied_by_global_or_project_rules_is_never_shown_or_created() {
    let provider = MockAnthropic::start().await;
    for (project, rule) in [
        (false, "edit='deny'"),
        (true, "read='deny'"),
        (true, "glob='deny'"),
        (true, "edit = { 'exports/**' = 'deny' }"),
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let toml = format!("[permissions]\n{rule}\n");
        if project {
            let path = &fixture.paths.project_config;
            let base = fs::read_to_string(path).unwrap();
            fs::write(path, format!("{base}\n{toml}")).unwrap();
        } else {
            fixture.write_global_config(&toml);
        }
        let mut host = test_host(&fixture).await;
        options(&mut host).await;
        host_key_plain(&mut host, KeyCode::Left).await;
        let shown = draw(&mut host, 112, 28);
        assert!(
            shown.contains("‹ TruongCode ›") && shown.contains("unavailable"),
            "{rule}: {shown}"
        );
        assert!(!shown.contains("‹ Project ›"));
        assert!(!host.runtime.workspace_root.join("exports").exists());
    }
    provider.shutdown();
}

#[tokio::test]
async fn active_policy_and_folder_identity_are_checked_again_for_final_export() {
    let provider = MockAnthropic::start().await;
    for reason in ["mode", "config", "replace", "conflict", "rules"] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let parent = host.runtime.workspace_root.join("exports");
        fs::create_dir(&parent).unwrap();
        project(&mut host).await;
        if reason == "rules" {
            host_key_plain(&mut host, KeyCode::Up).await;
            host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
            host_type(&mut host, "AGENTS").await;
            draw(&mut host, 112, 28);
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert!(dialog(&host).error.is_some());
            assert!(!parent.join("AGENTS.md").exists());
            continue;
        }
        let path = dialog(&host).shown_path();
        review(&mut host).await;
        let action = armed_save(&mut host);
        match reason {
            "mode" => host.state.mode = AgentMode::Plan,
            "config" => fixture.write_global_config("[permissions]\nedit='deny'\n"),
            "replace" => {
                fs::rename(&parent, parent.with_file_name("earlier")).unwrap();
                fs::create_dir(&parent).unwrap();
            }
            "conflict" => fs::write(&path, b"private").unwrap(),
            _ => unreachable!(),
        }
        host.execute_effect(action).await;
        if reason == "conflict" {
            assert_eq!(fs::read(&path).unwrap(), b"private");
        } else {
            assert!(!path.exists(), "{reason}");
        }
        assert!(!fixture
            .paths
            .data_dir
            .join("exports/work_notes.md")
            .exists());
        if let Overlay::Export(menu) = &host.state.overlay {
            assert!(menu.error.is_some() && menu.destination.location == Location::App);
        }
    }
    provider.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn linked_export_directory_is_never_an_option_even_inside_the_project() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let target = host.runtime.workspace_root.join("other");
    fs::create_dir(&target).unwrap();
    std::os::unix::fs::symlink(&target, host.runtime.workspace_root.join("exports")).unwrap();
    options(&mut host).await;
    host_key_plain(&mut host, KeyCode::Left).await;
    assert!(dialog(&host).destination.location == Location::App);
    assert!(dialog(&host).error.is_some());
    assert!(fs::read_dir(target).unwrap().next().is_none());
    provider.shutdown();
}

#[test]
fn temporary_exports_pin_the_new_directory_and_preserve_occupied_names() {
    let root = tempfile::tempdir().unwrap();
    let temp = Location::Temporary(Uuid::new_v4());
    let mut destination = Destination::capture_in(root.path(), temp).unwrap();
    assert!(destination.unclaimed());
    let saved = destination
        .write(root.path(), "item.md", "sample")
        .unwrap()
        .unwrap();
    let path = destination.folder().join("item.md");
    assert!(saved.current(root.path(), &destination, &path));
    assert!(!destination.unclaimed());
    assert!(destination
        .write(root.path(), "item.md", "replacement")
        .is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "sample");
    assert!(!Destination::capture_in(root.path(), temp)
        .unwrap()
        .unclaimed());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for entry in [path, destination.folder()] {
            assert_eq!(entry.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
    }
}

#[tokio::test]
async fn export_project_shortcut_starts_at_project_and_space_keeps_temp_across_formats() {
    let provider = MockAnthropic::start().await;
    for draft in ["Compare the change", "/export temp"] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.keymap=serde_json::from_str(r#"{"keybinds":{"session.export":false,"session.export.project":"<leader>x","session.export.temp":"f11"}}"#).unwrap();
        conversation(&mut host);
        host.state.composer.set_text(draft);
        workspace_shortcut(&mut host, 'x').await;
        assert!(matches!(
            dialog(&host).destination.location,
            Location::Project
        ));
        let initial = draw(&mut host, 112, 28);
        assert!(
            initial.contains("committed to Git") && initial.contains("Location  Project"),
            "{initial}"
        );
        let project = dialog(&host).shown_path();
        assert!(project.starts_with(host.runtime.workspace_root.join("exports")));
        host_key_plain(&mut host, KeyCode::Down).await;
        assert!(draw(&mut host, 112, 28).contains("‹ Project ›"));
        host_key_plain(&mut host, KeyCode::Char(' ')).await;
        assert!(draw(&mut host, 112, 28).contains("‹ Temporary ›"));
        let temp = dialog(&host).shown_path();
        assert_ne!(project.parent(), temp.parent());
        host_key_plain(&mut host, KeyCode::Up).await;
        host_key_plain(&mut host, KeyCode::Right).await;
        assert_eq!(dialog(&host).shown_path(), temp.with_extension("txt"));
        host_key_plain(&mut host, KeyCode::Right).await;
        assert_eq!(dialog(&host).shown_path(), temp.with_extension("json"));
        review(&mut host).await;
        assert!(draw(&mut host, 112, 28).contains("remove temporary files"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), draft);
        assert!(!project.parent().unwrap().exists() && !temp.parent().unwrap().exists());
        host_key_plain(&mut host, KeyCode::F(11)).await;
        assert!(matches!(
            dialog(&host).destination.location,
            Location::Temporary(_)
        ));
        assert_ne!(dialog(&host).shown_path().parent(), temp.parent());
        assert!(dialog(&host).command.is_none());
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), draft);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn typed_export_presets_keep_review_and_consume_only_the_confirmed_command() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    conversation(&mut host);
    submit_draft(&mut host, "/export temp").await;
    assert!(matches!(
        dialog(&host).destination.location,
        Location::Temporary(_)
    ));
    let temp = dialog(&host).shown_path();
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(!temp.parent().unwrap().exists());
    assert_eq!(host.state.composer.text(), "/export temp");
    host.state.composer.clear();
    submit_draft(&mut host, "/EXPORT  Project").await;
    assert!(matches!(
        dialog(&host).destination.location,
        Location::Project
    ));
    host_type(&mut host, "selected").await;
    let path = host.runtime.workspace_root.join("exports/selected.md");
    assert_eq!(dialog(&host).shown_path(), path);
    review(&mut host).await;
    assert!(!path.exists());
    let shown = draw(&mut host, 112, 28);
    assert!(
        shown.contains("committed to Git") && shown.contains("Ctrl+Y save"),
        "{shown}"
    );
    draw(&mut host, 30, 8);
    save(&mut host).await;
    assert!(!path.exists());
    draw(&mut host, 112, 28);
    save(&mut host).await;
    assert!(host.state.composer.is_empty());
    assert!(fs::read_to_string(path).unwrap().contains("public answer"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn export_presets_reject_stale_pasted_and_denied_locations_without_falling_through() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    conversation(&mut host);
    for invalid in [
        "/export project more",
        "/export temporary/path",
        "/export /tmp",
        "/export @private",
    ] {
        host.state.composer.clear();
        submit_draft(&mut host, invalid).await;
        assert!(host.state.overlay.is_none(), "{invalid}");
        assert_eq!(host.state.composer.text(), invalid);
        assert!(host.active_job.is_none());
    }
    host.state.composer.clear();
    host.state.handle_paste("/export project");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "/export project");
    host.state.composer.clear();
    type_into(&mut host.state, "/export project");
    let request = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
    host.state.composer.set_text("/export temp");
    host.execute_effect(request).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "/export temp");
    assert!(!host.runtime.workspace_root.join("exports").exists());
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nedit='deny'\n");
    let mut blocked = test_host(&fixture).await;
    conversation(&mut blocked);
    submit_draft(&mut blocked, "/export project").await;
    assert!(blocked.state.overlay.is_none());
    assert_eq!(blocked.state.composer.text(), "/export project");
    assert!(!blocked.runtime.workspace_root.join("exports").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn open_json_sanitize(host: &mut Host) {
    host_key_plain(host, KeyCode::Left).await;
    let shown = draw(host, 112, 28);
    assert!(
        shown.contains("Sanitize  Off") && shown.contains("Readable JSON"),
        "{shown}"
    );
    host_key_plain(host, KeyCode::Down).await;
    host_key_plain(host, KeyCode::Down).await;
    draw(host, 31, 7);
    host_key_plain(host, KeyCode::Char(' ')).await;
    assert!(dialog(host).format == Format::Json);
    assert!(draw(host, 112, 28).contains("Sanitize  ‹ Off ›"));
    host_key_plain(host, KeyCode::Char(' ')).await;
    let shown = draw(host, 112, 28);
    assert!(
        shown.contains("Sanitize  ‹ On ›") && shown.contains("No text, IDs or attachments"),
        "{shown}"
    );
    assert!(dialog(host).format == Format::Roles);
}

#[tokio::test]
async fn sanitized_json_writes_only_visible_roles_to_the_exact_reviewed_location() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    conversation(&mut host);
    host.state.transcript.push(TranscriptEntry::User {
        text: "Private body tui-test-key".into(),
    });
    host.state.transcript.push(TranscriptEntry::User {
        text: "[PDF: PRIVATE.pdf]".into(),
    });
    host.state.transcript.push(TranscriptEntry::Compaction {
        summary: "unrelated".into(),
    });
    submit_draft(&mut host, "/export project").await;
    host_type(&mut host, "example").await;
    open_json_sanitize(&mut host).await;
    let path = dialog(&host).shown_path();
    assert_eq!(
        path,
        host.runtime.workspace_root.join("exports/example.json")
    );
    // Switching away from a private projection needs a deliberate opt-out.
    host_key_plain(&mut host, KeyCode::Up).await;
    host_key_plain(&mut host, KeyCode::Up).await;
    host_key_plain(&mut host, KeyCode::Right).await;
    assert!(dialog(&host).format == Format::Roles);
    assert!(draw(&mut host, 112, 28).contains("Turn Sanitize off"));
    review(&mut host).await;
    let shown = draw(&mut host, 112, 28);
    assert!(
        shown.contains("Sanitized JSON")
            && shown.contains("Sanitize is on")
            && shown.contains("committed to Git"),
        "{shown}"
    );
    assert!(!shown.contains("tui-test-key") && !path.exists());
    save(&mut host).await;
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        saved,
        serde_json::json!({"format":"truongcode_visible_roles_v1","entries":[{"role":"user"},{"role":"assistant"},{"role":"user"}]})
    );
    assert!(host.state.composer.is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn sanitized_review_rechecks_the_source_and_never_reveals_text_on_resize_or_stale_keys() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    conversation(&mut host);
    workspace_shortcut(&mut host, 'x').await;
    open_json_sanitize(&mut host).await;
    let path = dialog(&host).shown_path();
    host_key_plain(&mut host, KeyCode::Right).await;
    assert!(dialog(&host).format == Format::Roles);
    host_key_plain(&mut host, KeyCode::Left).await;
    assert!(dialog(&host).format == Format::Roles);
    review(&mut host).await;
    let stale = armed_save(&mut host);
    host.state.transcript[0] = TranscriptEntry::User {
        text: "same role, different private text".into(),
    };
    host.execute_effect(stale).await;
    assert!(!path.exists() && matches!(dialog(&host).phase, Phase::Options));
    assert!(dialog(&host).error.is_some());
    assert!(dialog(&host).format == Format::Roles);
    draw(&mut host, 112, 28);
    host_key_plain(&mut host, KeyCode::Left).await;
    assert!(dialog(&host).format == Format::Json);
    host.state.transcript.push(TranscriptEntry::User {
        text: "hidden tui-test-key".into(),
    });
    draw(&mut host, 112, 28);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(dialog(&host).error.is_some() && !path.exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn sanitized_export_never_restores_quiet_or_attachment_rows_and_checks_filename() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.mini_quiet = true;
    host.state.mini_replay = Some(20);
    host.state.transcript = vec![
        TranscriptEntry::User {
            text: "shown".into(),
        },
        TranscriptEntry::User {
            text: "hidden filename".into(),
        },
    ];
    host.state
        .media_history
        .record(1, Some("private"), "application/pdf", "JVBERi0xLjc=", true);
    super::super::clipboard_text::continued(&mut host, "first fragment", "second fragment");
    let guard = crate::tui::editor::ProtectedValues::default();
    let doc = document(&host.state, Format::Roles, &guard).unwrap();
    assert_eq!((doc.prompts, doc.replies), (1, 2));
    assert!(!doc.text.contains("shown") && !doc.text.contains("fragment"));
    workspace_shortcut(&mut host, 'x').await;
    host_type(&mut host, "tui-test-key").await;
    open_json_sanitize(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(dialog(&host).phase, Phase::Options));
    assert!(dialog(&host)
        .error
        .is_some_and(|e| e.contains("credential")));
    assert!(!dialog(&host).shown_path().exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
