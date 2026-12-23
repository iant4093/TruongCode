//! The real desktop command must rewind all edits in the chosen turn, even
//! when a later step changes a file that the first write didn't touch.
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_restores_every_write_in_a_single_desktop_turn() {
    let second = write_tool_turn("two.txt", "second result\n")
        .into_iter()
        .map(|s| s.replace("toolu_desktop_write", "toolu_desktop_write_two"))
        .collect();
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("one.txt", "first result\n")),
        ScriptedTurn::new(second),
        ScriptedTurn::new(text_turn("Both ready.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("one.txt", "before one\n");
    fixture.write_workspace_file("two.txt", "before two\n");
    fixture.write_workspace_file("manual.txt", "initial\n");
    let (runtime, _sink) = start_runtime(&fixture).await;
    let accepted = runtime.send_prompt("edit both files").await.unwrap();
    let mut previous = None;
    for target in ["one.txt", "two.txt"] {
        let deadline = Instant::now() + EVENT_TIMEOUT;
        let permission = loop {
            if let Some(request) = runtime
                .pending_permissions()
                .await
                .into_iter()
                .find(|p| Some(p.id) != previous)
            {
                break request;
            }
            assert!(
                Instant::now() < deadline,
                "no fresh permission for {target}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(permission.session_id, accepted.session_id);
        assert!(
            permission.target.ends_with(target),
            "{:?}",
            permission.target
        );
        previous = Some(permission.id);
        assert!(runtime
            .reply_permission(&permission.id.to_string(), PermissionDecision::Allow)
            .await
            .unwrap());
    }
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(fixture.read_workspace_file("one.txt"), "first result\n");
    assert_eq!(fixture.read_workspace_file("two.txt"), "second result\n");
    let repo = opencode_storage::repository::SqliteRepository::open(
        fixture
            .paths
            .data_dir
            .join(opencode_tui::runtime::DB_FILENAME),
    )
    .unwrap();
    let id = accepted.session_id;
    let messages = repo.load_messages(id).unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.role == Role::User)
            .count(),
        1
    );
    assert_eq!(repo.list_snapshots(id).unwrap().len(), 2);
    fixture.write_workspace_file("manual.txt", "outside of this turn\n");
    let result = runtime
        .rewind_session_to_message(&id.to_string(), &messages.last().unwrap().id.to_string())
        .await
        .unwrap();
    assert_eq!(result.session.as_ref().map(|s| s.id), Some(id));
    assert!(result.messages.is_empty());
    assert!(!result.busy);
    assert!(repo.load_messages(id).unwrap().is_empty());
    assert!(repo.list_snapshots(id).unwrap().is_empty());
    assert_eq!(fixture.read_workspace_file("one.txt"), "before one\n");
    assert_eq!(fixture.read_workspace_file("two.txt"), "before two\n");
    assert_eq!(
        fixture.read_workspace_file("manual.txt"),
        "outside of this turn\n"
    );
    runtime.shutdown().await;
}
