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
