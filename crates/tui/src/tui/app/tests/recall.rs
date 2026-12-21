use super::*;

async fn recall(host: &mut Host, next: bool) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        if next { KeyCode::Down } else { KeyCode::Up },
        KeyModifiers::CONTROL,
    )))
    .await;
}

#[tokio::test]
async fn host_checks_active_credentials_local_prompt_origin_and_workspace_before_recall() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    host.state.composer.record_prompt("earlier safe");
    for text in [
        "hidden tui-test-key",
        "contains secret-value-12345",
        "short!",
        "another\n/secret NAME private",
    ] {
        host.state.composer.record_prompt(text);
    }
    for (name, value) in [
        ("EXAMPLE_TOKEN", "secret-value-12345"),
        ("SHORT_TOKEN", "t!"),
    ] {
        host.secret_store
            .set(
                &host.runtime.workspace_root,
                name,
                value,
                EnvSecretScope::Project,
            )
            .unwrap();
    }
    host.state.composer.record_prompt("latest safe");
    host.state.composer.set_text("draft retained");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    recall(&mut host, false).await;
    assert_eq!(host.state.composer.text(), "latest safe");
    recall(&mut host, false).await;
    assert_eq!(host.state.composer.text(), "earlier safe");
    recall(&mut host, true).await;
    assert_eq!(host.state.composer.text(), "latest safe");
    recall(&mut host, true).await;
    assert_eq!(host.state.composer.text(), "draft retained");
    assert_eq!(host.state.composer.cursor(), cursor);
    host.state.session_id = Some(Uuid::new_v4());
    recall(&mut host, false).await;
    assert_eq!(host.state.composer.text(), "draft retained");
    host.state.session_id = Some(session);
    host.state.workspace_root = fixture.workspace.join("other");
    recall(&mut host, false).await;
    assert_eq!(host.state.composer.text(), "draft retained");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn switched_chats_keep_separate_recall_and_staged_media_without_reopening_disk_paths() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    host.state.composer.record_prompt("first chat");
    fixture.write_workspace_file("input.pdf", "%PDF-1.7\nlocal\n%%EOF");
    let path = fixture.workspace.join("input.pdf");
    host.state.pending_files.append(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    host.state.composer.set_text("my draft");
    recall(&mut host, false).await;
    assert_eq!(host.state.composer.text(), "first chat");
    host.new_session();
    assert_ne!(host.session_id, first);
    recall(&mut host, false).await;
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    host.state.composer.record_prompt("second chat");
    recall(&mut host, false).await;
    assert_eq!(host.state.composer.text(), "second chat");
    host.load_session(first).await;
    assert_eq!(host.state.composer.text(), "first chat");
    recall(&mut host, true).await;
    assert_eq!(host.state.composer.text(), "my draft");
    assert_eq!(host.state.file_labels().next(), Some(("PDF", "input.pdf")));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
