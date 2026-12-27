use super::*;
use crossterm::event::MouseEventKind;
use opencode_core::{MessagePart, PermissionAction, PermissionRequest, Role, TodoItem, TodoStatus};

fn row(label: &str, status: TodoStatus) -> TodoItem {
    TodoItem {
        id: format!("server-id-{label}"),
        content: label.into(),
        status,
    }
}

fn update(host: &mut Host, todos: Vec<TodoItem>) {
    host.handle_agent_event(AgentEvent::TodoListUpdated {
        session_id: host.session_id,
        todos,
    });
}

async fn press(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

async fn open(host: &mut Host) {
    host_type(host, "/todos").await;
    press(host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Todos(_)));
}

#[tokio::test]
async fn todos_show_live_session_updates_without_touching_the_draft_or_approvals() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    open(&mut host).await;
    assert!(rendered_screen(&host.state).contains("No tasks in this chat."));
    update(
        &mut host,
        vec![
            row("Check tests", TodoStatus::InProgress),
            row("Commit", TodoStatus::Pending),
            row("Open workspace", TodoStatus::Completed),
            row("Old approach", TodoStatus::Cancelled),
        ],
    );
    host.handle_agent_event(AgentEvent::TodoListUpdated {
        session_id: Uuid::new_v4(),
        todos: vec![row("foreign", TodoStatus::Completed)],
    });
    let screen = rendered_screen(&host.state);
    for value in [
        "Tasks · 1/4 done",
        "[ ] Pending",
        "[>] In progress",
        "[x] Completed",
        "[-] Cancelled",
        "Check tests",
        "Old approach",
    ] {
        assert!(screen.contains(value), "{value} {screen}");
    }
    assert!(!screen.contains("foreign") && !screen.contains("server-id"));
    host.state.workspace_root.push("moved");
    assert!(!rendered_screen(&host.state).contains("Check tests"));
    host.state.workspace_root.pop();
    update(
        &mut host,
        vec![row("Run the next check", TodoStatus::Completed)],
    );
    assert!(!rendered_screen(&host.state).contains("Old approach"));
    press(&mut host, KeyCode::Esc).await;
    assert!(host.state.composer.is_empty());
    host.state.busy = true;
    host.state.composer.set_text("unsent draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "review session tasks").await;
    press(&mut host, KeyCode::Enter).await;
    assert!(rendered_screen(&host.state).contains("Run the next check"));
    host.state.handle_paste("do not insert");
    press(&mut host, KeyCode::Char('y')).await;
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "report.txt".into(),
        description: None,
    });
    assert!(!matches!(host.state.overlay, Overlay::Todos(_)));
    let screen = rendered_screen(&host.state);
    assert!(screen.to_ascii_lowercase().contains("permission required"));
    assert!(!screen.contains("Run the next check"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn todos_check_credentials_before_wrapping_or_storing_and_fail_closed() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "TASK_VALUE",
            "project-marker",
            EnvSecretScope::Project,
        )
        .unwrap();
    let labels = [
        "Safe task 界",
        "tui-test-key",
        "project-marker",
        "cHJvamVjdC1tYXJrZXI=",
        "private\u{1b}]52;owned\u{7}",
        "redirect\u{202e}label",
        "Bearer unauthorized",
        "https://admin:pass@example.com/path",
    ];
    update(
        &mut host,
        labels
            .iter()
            .map(|text| row(text, TodoStatus::Pending))
            .collect(),
    );
    assert_eq!(host.state.todos[0].content, labels[0]);
    assert!(host.state.todos[1..]
        .iter()
        .all(|t| t.content == "[label hidden]"));
    assert!(!format!("{:?}", host.state.todos).contains("server-id"));
    open(&mut host).await;
    let screen = rendered_screen(&host.state);
    assert!(screen.contains("Safe task") && screen.contains("[label hidden]"));
    for raw in &labels[1..] {
        assert!(!screen.contains(raw));
    }
    update(
        &mut host,
        vec![
            row("project-", TodoStatus::Pending),
            row("marker", TodoStatus::InProgress),
        ],
    );
    assert!(host
        .state
        .todos
        .iter()
        .all(|t| t.content == "[label hidden]"));
    update(&mut host, vec![row("new value", TodoStatus::Pending)]);
    press(&mut host, KeyCode::Esc).await;
    std::fs::write(&fixture.paths.auth_file, "not valid toml").unwrap();
    open(&mut host).await;
    assert!(!rendered_screen(&host.state).contains("new value"));
    update(
        &mut host,
        vec![row("new private label", TodoStatus::InProgress)],
    );
    assert_eq!(host.state.todos[0].content, "[label hidden]");
    assert!(rendered_screen(&host.state).contains("In progress"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

fn pair(session: Uuid, label: &str, error: bool) -> [Message; 2] {
    let args = json!({"todos":[row(label, TodoStatus::Pending)]});
    [
        Message::new(
            session,
            Role::Assistant,
            vec![MessagePart::tool_call("a", "todowrite", args)],
            1,
        ),
        Message::new(
            session,
            Role::Tool,
            vec![MessagePart::tool_result(
                "a",
                "todowrite",
                "private result",
                error,
                false,
            )],
            2,
        ),
    ]
}

fn receipt_args() -> Value {
    json!({"todos":[
        row("PRIVATE_DONE", TodoStatus::Completed),
        row("PRIVATE_ACTIVE", TodoStatus::InProgress),
        {"status":"pending","content":"PRIVATE_PENDING"},
        row("PRIVATE_CANCELLED", TodoStatus::Cancelled),
    ]})
}

fn receipt_screen(host: &Host, width: usize) -> String {
    let (rows, _) =
        render::transcript_lines(&host.state, width, &crate::tui::theme::Theme::default());
    rows.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn task_receipt_counts_belong_to_each_confirmed_write_even_when_results_arrive_out_of_order()
{
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let session = host.runtime.repository.get_session(id).unwrap().unwrap();
    let history = [
        Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::tool_call("a", "todowrite", receipt_args()),
                MessagePart::tool_call("b", "todowrite", json!({"todos":[]})),
            ],
            1,
        ),
        Message::new(
            id,
            Role::Tool,
            vec![
                MessagePart::tool_result("b", "todowrite", "PRIVATE_B", false, false),
                MessagePart::tool_result("a", "todowrite", "PRIVATE_A", false, false),
            ],
            2,
        ),
    ];
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(4);
        host.activate_session(session.clone(), &history).await;
        let full = receipt_screen(&host, 112);
        let first = "1/4 done, 1 active, 1 pending, 1 cancelled";
        let rows: Vec<_> = full
            .lines()
            .filter(|line| line.contains("todowrite"))
            .collect();
        assert_eq!(rows.len(), 2, "{full}");
        assert!(
            rows[0].contains(first) && rows[1].contains("0 tasks"),
            "{full}"
        );
        assert!(!full.contains("PRIVATE") && !full.contains("server-id"));
        assert!(host.state.current_todos().is_empty());
        for width in 27..87 {
            let screen = receipt_screen(&host, width);
            let line = screen
                .lines()
                .find(|line| line.contains("todowrite"))
                .unwrap();
            assert!(line.chars().count() <= width, "{width} · {line}");
            assert!(!line.contains("1/") || line.contains("1/4 done"));
            assert!(!line.contains("active") || line.contains(first));
        }
        let narrow = receipt_screen(&host, 41);
        assert!(
            narrow.contains("1/4 done") && !narrow.contains("1 active"),
            "{narrow}"
        );
        host.state.view.hide_tool_details = true;
        let hidden = receipt_screen(&host, 112);
        assert!(!hidden.contains("1/4") && !hidden.contains("0 tasks"));
        host.state.view.hide_tool_details = false;
        if mini {
            host.state.mini_quiet = true;
            host.state.selected_tool = Some(0);
            assert!(!receipt_screen(&host, 112).contains("1/4"));
            host.state.mini_quiet = false;
        }
        host.state.workspace_root.push("elsewhere");
        assert!(!receipt_screen(&host, 112).contains("1/4"));
        host.state.workspace_root.pop();
        host.state.paired_outputs.clear();
        assert!(!receipt_screen(&host, 112).contains("1/4"));
    }
    host.state.mini_replay = Some(0);
    host.activate_session(session.clone(), &history).await;
    assert!(!receipt_screen(&host, 112).contains("1/4"));
    let mut foreign = session;
    foreign.workspace_path = "somewhere-else".into();
    host.state.mini_replay = None;
    host.state.begin_session(&foreign, &history);
    assert!(!receipt_screen(&host, 112).contains("1/4"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn task_receipt_never_comes_from_ambiguous_partial_or_non_native_results() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let session = host.runtime.repository.get_session(id).unwrap().unwrap();
    for case in [
        "verified",
        "legacy",
        "duplicate call",
        "duplicate result",
        "extra batch",
        "unknown",
        "cancelled",
        "failed",
        "wrong tool",
        "truncated",
        "malformed",
        "oversize",
        "foreign",
        "repeated task id",
        "nil message",
        "extra media",
        "process",
        "different receipt owner",
    ] {
        let mut history = Vec::from(pair(id, "PRIVATE_ROW", case == "failed"));
        let mut args = receipt_args();
        match case {
            "malformed" => args["todos"][2]["status"] = json!("finished"),
            "oversize" => args["todos"][0]["content"] = json!("X".repeat(1025)),
            "repeated task id" => args["todos"][1]["id"] = args["todos"][0]["id"].clone(),
            _ => {}
        }
        let call = MessagePart::tool_call("a", "todowrite", args);
        history[0].parts[0] = call.clone();
        let result = history[1].parts[0].clone();
        match case {
            "legacy" => history[1].role = Role::User,
            "duplicate call" => history[0].parts.push(call),
            "duplicate result" => history[1].parts.push(result),
            "extra batch" => history.push(Message::new(id, Role::Tool, vec![result], 3)),
            "unknown" => history.truncate(1),
            "cancelled" => {
                history[1].parts[0] =
                    MessagePart::cancelled_tool_result("a", "todowrite", "PRIVATE_RESULT")
            }
            "wrong tool" => {
                history[1].parts[0] =
                    MessagePart::tool_result("a", "read", "PRIVATE_RESULT", false, false)
            }
            "truncated" => {
                history[1].parts[0] =
                    MessagePart::tool_result("a", "todowrite", "PRIVATE_RESULT", false, true)
            }
            "foreign" => history[1].session_id = Uuid::new_v4(),
            "nil message" => history[0].id = Uuid::nil(),
            "different receipt owner" => history[1].id = history[0].id,
            "extra media" | "process" => {
                let MessagePart::ToolResult {
                    images, exit_code, ..
                } = &mut history[1].parts[0]
                else {
                    panic!()
                };
                if case == "process" {
                    *exit_code = Some(0);
                } else {
                    images.push(opencode_core::ToolResultImage {
                        media_type: "image/png".into(),
                        data: "AA==".into(),
                        name: None,
                    });
                }
            }
            _ => {}
        }
        host.activate_session(session.clone(), &history).await;
        let text = receipt_screen(&host, 112);
        assert_eq!(
            text.contains("1/4 done"),
            case == "verified",
            "{case} {text}"
        );
        assert!(
            !text.contains("PRIVATE") && !text.contains("server-id"),
            "{case} {text}"
        );
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn task_receipt_live_pair_never_borrows_the_current_plan_or_replays_a_completion() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    let message_id = Uuid::new_v4();
    let started = AgentEvent::ToolCallStarted {
        session_id,
        message_id,
        call_id: "task".into(),
        name: "todowrite".into(),
        arguments: receipt_args(),
    };
    let completed = AgentEvent::ToolCallCompleted {
        session_id,
        message_id,
        call_id: "task".into(),
        name: "todowrite".into(),
        output: "PRIVATE_RESULT".into(),
        is_error: false,
        cancelled: false,
        exit_code: None,
        truncated: false,
        diff: None,
        images: vec![],
    };
    host.state.busy = true;
    host.handle_agent_event(started.clone());
    update(&mut host, vec![row("OTHER_PLAN", TodoStatus::Completed)]);
    assert!(!receipt_screen(&host, 112).contains("1/4 done"));
    host.handle_agent_event(completed.clone());
    let text = receipt_screen(&host, 112);
    assert!(
        text.contains("1/4 done") && !text.contains("1/1 done"),
        "{text}"
    );
    assert!(!text.contains("PRIVATE") && !text.contains("OTHER_PLAN"));
    assert!(host.state.tool_card(0).unwrap().arguments.is_null());
    assert_eq!(
        host.state.tool_card(0).unwrap().output,
        "Task list updated."
    );
    host.handle_agent_event(completed.clone());
    assert!(!receipt_screen(&host, 112).contains("1/4 done"));
    host.handle_agent_event(started);
    host.handle_agent_event(completed);
    assert!(!receipt_screen(&host, 112).contains("1/4 done"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn todos_restore_only_the_last_paired_success_inside_visible_history() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let session = host.runtime.repository.get_session(id).unwrap().unwrap();
    let mut history = Vec::from(pair(id, "first task", false));
    history.extend(pair(id, "latest successful", false));
    history.extend(pair(id, "failed replacement", true));
    history.extend(pair(Uuid::new_v4(), "another chat", false));
    history.push(pair(id, "never completed", false)[0].clone());
    host.activate_session(session.clone(), &history).await;
    assert_eq!(host.state.todos.len(), 1);
    assert_eq!(host.state.todos[0].content, "latest successful");
    for entry in &host.state.transcript {
        if let TranscriptEntry::Tool(card) = entry {
            assert_eq!(card.arguments, Value::Null);
            assert!(!card.output.contains("private result"));
        }
    }
    host.state.mini_replay = Some(1);
    host.activate_session(session.clone(), &history).await;
    assert!(host.state.todos.is_empty());
    host.state.mini_replay = Some(0);
    host.activate_session(session.clone(), &history).await;
    assert!(host.state.todos.is_empty());
    host.state.mini_replay = None;
    let mut clear = pair(id, "clear", false);
    clear[0].parts[0] = MessagePart::tool_call("a", "todowrite", json!({"todos":[]}));
    history.extend(clear);
    host.activate_session(session, &history).await;
    assert!(host.state.todos.is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn todos_are_bounded_scrollable_and_safe_on_small_terminals() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    update(
        &mut host,
        (0..300)
            .map(|i| row(&format!("item-{i:03}"), TodoStatus::Pending))
            .collect(),
    );
    open(&mut host).await;
    for (w, h) in [(1, 1), (17, 5), (32, 4)] {
        assert!(!fork_picker::draw(&mut host, w, h).contains("item-"));
    }
    let draw = |host: &mut Host| fork_picker::draw(host, 42, 8);
    let screen = draw(&mut host);
    assert!(screen.contains("Tasks · First 256") && screen.contains("item-000"));
    press(&mut host, KeyCode::PageDown).await;
    assert!(!draw(&mut host).contains("item-000"));
    press(&mut host, KeyCode::End).await;
    assert!(draw(&mut host).contains("item-255"));
    press(&mut host, KeyCode::Home).await;
    host.state.handle_mouse(MouseEventKind::ScrollDown);
    assert!(!draw(&mut host).contains("item-000"));
    assert_eq!(host.state.scroll_back, 0);
    update(&mut host, vec![row("only task", TodoStatus::Completed)]);
    assert!(fork_picker::draw(&mut host, 18, 5).contains("only task"));
    update(&mut host, vec![]);
    assert!(draw(&mut host).contains("No tasks"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn todos_preserve_custom_commands_invalid_input_and_saved_drafts() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    for draft in ["/todos invalid", "/todos\n/clear"] {
        host.state.composer.set_text(draft);
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), draft);
        assert!(!host.state.overlay.is_modal());
    }
    host.state.composer.set_text("/todos unfinished");
    for _ in 0..11 {
        host.state.composer.move_left();
    }
    host.state.refresh_completion_overlay();
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/todos unfinished");
    drop(host);
    fixture.write_command(
        "todos",
        "---\ndescription: User shortcut\n---\nMy saved prompt",
    );
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/todos").await;
    assert_eq!(host.state.composer.text().trim(), "My saved prompt");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "review session tasks").await;
    press(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Todos(_)));
    press(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text().trim(), "My saved prompt");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn todos_keep_unfiltered_task_data_out_of_cards_and_clear_on_lag_or_switch() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    let message_id = Uuid::new_v4();
    let call_id = "task-call";
    let name = "todowrite";
    let raw = "private-canary";
    host.handle_agent_event(AgentEvent::ToolCallStarted {
        session_id,
        message_id,
        call_id: call_id.into(),
        name: name.into(),
        arguments: json!({"todos":[row(raw,TodoStatus::Pending)]}),
    });
    host.handle_agent_event(AgentEvent::ToolCallProgress {
        session_id,
        call_id: call_id.into(),
        delta: raw.into(),
    });
    host.state.toggle_latest_tool();
    assert!(!rendered_screen(&host.state).contains(raw));
    host.handle_agent_event(AgentEvent::ToolCallCompleted {
        session_id,
        message_id,
        call_id: call_id.into(),
        name: name.into(),
        output: raw.into(),
        is_error: true,
        cancelled: false,
        exit_code: None,
        truncated: false,
        diff: Some(raw.into()),
        images: vec![],
    });
    let TranscriptEntry::Tool(card) = host.state.transcript.last().unwrap() else {
        panic!("missing task card")
    };
    assert!(card.arguments.is_null() && card.progress.is_empty() && card.diff.is_none());
    assert_eq!(card.output, "Task update failed.");
    assert!(!rendered_screen(&host.state).contains(raw));
    update(&mut host, vec![row("current task", TodoStatus::Pending)]);
    open(&mut host).await;
    assert!(rendered_screen(&host.state).contains("current task"));
    host.missed_events(1);
    assert!(!rendered_screen(&host.state).contains("current task"));
    update(&mut host, vec![row("next task", TodoStatus::InProgress)]);
    assert!(rendered_screen(&host.state).contains("next task"));
    press(&mut host, KeyCode::Esc).await;
    host.new_session();
    host.handle_agent_event(AgentEvent::TodoListUpdated {
        session_id,
        todos: vec![row("abandoned", TodoStatus::Pending)],
    });
    assert!(host.state.todos.is_empty());
    std::fs::write(host.secret_store.path(), "invalid header").unwrap();
    update(&mut host, vec![row("unverified", TodoStatus::Pending)]);
    assert_eq!(host.state.todos[0].content, "[label hidden]");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn todos_use_call_order_and_hide_the_generated_compaction_suffix() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let session = host.runtime.repository.get_session(id).unwrap().unwrap();
    let call = |key: &str, label: &str| {
        MessagePart::tool_call(
            key,
            "todowrite",
            json!({"todos":[row(label,TodoStatus::Pending)]}),
        )
    };
    let done = |key: &str| MessagePart::tool_result(key, "todowrite", "ok", false, false);
    let summary =
        "Review summary\n\n## Current todo list\n- [pending] private value (id: private-id)";
    let history = [
        Message::new(
            id,
            Role::Assistant,
            vec![call("a", "older task"), call("b", "later task")],
            1,
        ),
        Message::new(id, Role::Tool, vec![done("b"), done("a")], 2),
        Message::new(
            id,
            Role::Assistant,
            vec![MessagePart::Compaction {
                summary: summary.into(),
                compacted_up_to_message_id: Uuid::new_v4(),
            }],
            3,
        ),
    ];
    host.activate_session(session.clone(), &history).await;
    assert_eq!(host.state.current_todos()[0].content, "later task");
    host.handle_agent_event(AgentEvent::ContextCompacted {
        session_id: id,
        summary: summary.into(),
        compacted_up_to_message_id: Uuid::new_v4(),
    });
    let summaries = host
        .state
        .transcript
        .iter()
        .filter_map(|entry| match entry {
            TranscriptEntry::Compaction { summary } => Some(summary),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(summaries.len(), 2);
    assert!(summaries
        .iter()
        .all(|text| text.contains("Review summary") && !text.contains("private")));
    let mut foreign = session;
    foreign.workspace_path = "/another-project".into();
    host.state.begin_session(&foreign, &history);
    assert!(host.state.current_todos().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[test]
fn todos_reducer_without_filters_keeps_only_the_requested_sessions_statuses() {
    let mut state = crate::tui::state::AppState::new("/test");
    let id = Uuid::new_v4();
    let event = AgentEvent::TodoListUpdated {
        session_id: id,
        todos: vec![row("raw value", TodoStatus::Completed)],
    };
    state.apply_event(&event);
    assert!(state.todos.is_empty());
    state.session_id = Some(id);
    state.apply_event(&event);
    assert_eq!(state.current_todos()[0].status, TodoStatus::Completed);
    assert_eq!(state.current_todos()[0].content, "[label hidden]");
    assert!(!format!("{:?}", state.todos).contains("raw value"));
    state.session_id = Some(Uuid::new_v4());
    state.apply_event(&event);
    assert!(state.current_todos().is_empty());
}

#[tokio::test]
async fn todos_restore_missing_ids_without_exposing_server_keys_or_accepting_null() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let session = host.runtime.repository.get_session(id).unwrap().unwrap();
    let mut messages = pair(id, "replaced", false);
    let mut args = json!({"todos":[{"content":"Review parser","status":"in_progress"},{"id":"server-id","content":"Compile","status":"pending"}]});
    messages[0].parts[0] = MessagePart::tool_call("a", "todowrite", args.clone());
    host.activate_session(session.clone(), &messages).await;
    assert_eq!(host.state.todos.len(), 2);
    assert_eq!(host.state.todos[0].content, "Review parser");
    assert_eq!(host.state.todos[1].id, "2");
    args["todos"][0]["id"] = serde_json::Value::Null;
    messages[0].parts[0] = MessagePart::tool_call("a", "todowrite", args);
    host.activate_session(session, &messages).await;
    assert!(host.state.todos.is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
