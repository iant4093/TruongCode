use super::*;
use crossterm::event::KeyEventKind;
use opencode_core::{PermissionAction as Action, PermissionEffect as Decision};
use opencode_storage::repository::ApprovalRecord;

const SECRET: &str = "PRIVATE_PROJECT_PATTERN";
const CLASSIFIER: &str = "classify:openai/gpt-6-luna";

fn add(host: &Host, action: Action, pattern: &str, effect: Decision) -> ApprovalRecord {
    host.runtime
        .repository
        .upsert_approval(&host.runtime.workspace_key, action, pattern, effect)
        .unwrap()
}
fn rows(host: &Host) -> Vec<ApprovalRecord> {
    host.runtime
        .repository
        .list_approvals(&host.runtime.workspace_key)
        .unwrap()
}
fn paint(host: &mut Host) -> String {
    let screen = super::fork_picker::draw(host, 84, 25);
    assert!(!screen.contains(SECRET), "{screen}");
    assert!(!format!("{:?}", host.state.overlay).contains(SECRET));
    screen
}
async fn open(host: &mut Host) -> String {
    submit_draft(host, "/approvals").await;
    let screen = paint(host);
    assert!(screen.contains("Saved project approvals"), "{screen}");
    screen
}
async fn review(host: &mut Host) -> String {
    host_key_plain(host, KeyCode::Enter).await;
    let screen = paint(host);
    assert!(screen.contains("Ctrl+Y Forget"), "{screen}");
    assert!(screen.contains("Configured rules"), "{screen}");
    screen
}
async fn approve(host: &mut Host) {
    host_key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
}
fn ticket(host: &mut Host) -> Effect {
    let effects = host.state.handle_key(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
        Instant::now(),
    );
    assert!(matches!(effects.as_slice(), [Effect::ForgetApprovals(_)]));
    effects[0].clone()
}

#[tokio::test]
async fn approvals_forget_only_the_displayed_project_and_action_preserving_denies_and_paid_routes()
{
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let before = f.read_workspace_file("opencode.toml");
    let other = host
        .runtime
        .repository
        .upsert_approval("other", Action::Read, SECRET, Decision::Allow)
        .unwrap();
    let keep = [
        add(&host, Action::Subagent, CLASSIFIER, Decision::Allow),
        add(&host, Action::Read, "denied", Decision::Deny),
        add(&host, Action::Read, "ask", Decision::Ask),
        add(&host, Action::Subagent, SECRET, Decision::Allow),
    ];
    add(&host, Action::Read, SECRET, Decision::Allow);
    add(&host, Action::Read, "src/*.rs", Decision::Allow);
    let screen = open(&mut host).await;
    for text in [
        "Paid classification · OpenAI GPT-6 Luna · 1",
        "Read files · 2",
        "Delegate to workers · 1",
    ] {
        assert!(screen.contains(text), "{screen}");
    }
    assert!(!screen.contains(CLASSIFIER));
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(paint(&mut host).contains("› Read files · 2"));
    let screen = review(&mut host).await;
    assert!(
        screen.contains("Read files") && screen.contains("all 2 saved approvals"),
        "{screen}"
    );
    let effect = ticket(&mut host);
    host.execute_effect(effect.clone()).await;
    assert_eq!(rows(&host), keep);
    assert_eq!(
        host.runtime.repository.list_approvals("other").unwrap(),
        [other]
    );
    let restored = add(&host, Action::Read, SECRET, Decision::Allow);
    host.execute_effect(effect).await;
    assert!(rows(&host).contains(&restored));
    open(&mut host).await;
    assert!(review(&mut host).await.contains("Paid classification"));
    approve(&mut host).await;
    let after = rows(&host);
    assert_eq!(after.len(), 4);
    assert!(after.contains(&keep[3]) && !after.contains(&keep[0]));
    assert_eq!(f.read_workspace_file("opencode.toml"), before);
    assert!(!f.paths.global_config.exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn approvals_require_two_complete_paints_and_cancel_on_focus_resize_or_paste() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let original = add(&host, Action::Shell, SECRET, Decision::Allow);
    submit_draft(&mut host, "/approvals").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    approve(&mut host).await;
    assert!(super::fork_picker::draw(&mut host, 32, 6).contains("Resize"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    approve(&mut host).await;
    assert!(paint(&mut host).contains("Enter Review"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    approve(&mut host).await;
    assert!(paint(&mut host).contains("Ctrl+Y Forget"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Char('y'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    )))
    .await;
    host.execute_effect(Effect::ForgetApprovals(Uuid::new_v4()))
        .await;
    assert!(paint(&mut host).contains("Ctrl+Y Forget"));
    for event in [
        Event::Resize(80, 25),
        Event::Paste("y\r\n".into()),
        Event::FocusLost,
    ] {
        host.handle_terminal_event(event).await;
        approve(&mut host).await;
        assert!(paint(&mut host).contains("Enter Review"));
        review(&mut host).await;
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(paint(&mut host).contains("Enter Review"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(rows(&host), [original]);
    assert!(host.state.composer.text().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn approvals_refuse_pasted_queued_or_recalled_commands_and_palette_keeps_the_draft() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_command(
        "Approvals",
        "---\ndescription: injected\n---\nshould never send",
    );
    let mut host = test_host(&f).await;
    assert_eq!(
        host.state
            .commands
            .iter()
            .filter(|row| row.name.eq_ignore_ascii_case("approvals"))
            .count(),
        1
    );
    host.submit_initial("/approvals").await;
    host.start_turn("/APPROVALS".into(), TurnSource::Queue);
    assert!(host.state.overlay.is_none() && host.active_job.is_none());
    host.state.composer.clear();
    host.state.handle_paste("/approvals");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.displayed_approvals().is_none());
    assert_eq!(host.state.composer.text(), "/approvals");
    host.state.composer.clear();
    host.state.close_overlay();
    host.state.composer.set_text("/approvals");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.displayed_approvals().is_none());
    host.state.composer.clear();
    host.state.close_overlay();
    submit_draft(&mut host, "/approvals all").await;
    assert_eq!(host.state.composer.text(), "/approvals all");
    assert!(host.state.displayed_approvals().is_none());
    host.state.close_overlay();
    host.state.composer.set_text("draft to keep");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "approvals").await;
    assert!(paint(&mut host).contains("Review saved project approvals"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("No saved approvals"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    approve(&mut host).await;
    assert!(!paint(&mut host).contains("Ctrl+Y"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "draft to keep");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn approvals_recheck_replaced_rows_expiry_owner_and_archived_sources_at_commit() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let session = host.session_id;
    add(&host, Action::Read, SECRET, Decision::Allow);
    open(&mut host).await;
    review(&mut host).await;
    let effect = ticket(&mut host);
    assert!(host
        .runtime
        .repository
        .delete_approval(&host.runtime.workspace_key, Action::Read, SECRET)
        .unwrap());
    let new = add(&host, Action::Read, "replacement", Decision::Allow);
    host.execute_effect(effect).await;
    assert_eq!(rows(&host), std::slice::from_ref(&new));
    for wall in [true, false] {
        open(&mut host).await;
        review(&mut host).await;
        let effect = ticket(&mut host);
        let Overlay::Approvals(menu) = &mut host.state.overlay else {
            panic!()
        };
        menu.expire_for_test(wall);
        host.execute_effect(effect).await;
        assert_eq!(rows(&host), std::slice::from_ref(&new));
    }
    open(&mut host).await;
    review(&mut host).await;
    let effect = ticket(&mut host);
    host.state.session_id = Some(Uuid::new_v4());
    host.execute_effect(effect.clone()).await;
    host.state.session_id = Some(session);
    host.execute_effect(effect).await;
    assert_eq!(rows(&host), std::slice::from_ref(&new));
    open(&mut host).await;
    review(&mut host).await;
    let effect = ticket(&mut host);
    host.runtime
        .repository
        .set_session_archived(session, true)
        .unwrap();
    host.execute_effect(effect).await;
    submit_draft(&mut host, "/approvals").await;
    assert!(host.state.displayed_approvals().is_none());
    assert_eq!(rows(&host), [new]);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn approvals_reject_active_work_and_shells_anywhere_in_the_project() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let original = add(&host, Action::Edit, SECRET, Decision::Allow);
    let other = host
        .runtime
        .repository
        .create_session(&NewSession::new(&host.runtime.workspace_key, "fixture"))
        .unwrap();
    host.state.busy = true;
    submit_draft(&mut host, "/approvals").await;
    assert!(host.state.displayed_approvals().is_none());
    host.state.busy = false;
    host.state.composer.clear();
    host.state.close_overlay();
    open(&mut host).await;
    review(&mut host).await;
    let effect = ticket(&mut host);
    let entry = Arc::new(ShellEntry::new(
        other.id,
        host.runtime.workspace_root.clone(),
        SECRET,
        None,
    ));
    BackgroundShells::global()
        .register(Arc::clone(&entry))
        .unwrap();
    host.execute_effect(effect).await;
    submit_draft(&mut host, "/approvals").await;
    assert!(host.state.displayed_approvals().is_none());
    entry.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: opencode_core::now_millis(),
    });
    BackgroundShells::global().remove_finished(other.id);
    assert_eq!(rows(&host), [original]);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn approvals_completion_needs_a_typed_prefix_followed_by_fresh_enter_and_a_visible_selection()
{
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    add(&host, Action::Read, SECRET, Decision::Allow);
    add(&host, Action::Shell, SECRET, Decision::Allow);
    let before = rows(&host);
    host.state.handle_paste("/appr");
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert!(host.state.displayed_approvals().is_none());
    assert_eq!(host.state.composer.text(), "/appr");
    host.state.composer.clear();
    host.state.close_overlay();
    host_type(&mut host, "/appr").await;
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert!(host.state.displayed_approvals().is_none());
    assert_eq!(host.state.composer.text(), "/approvals");
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    assert!(host.state.displayed_approvals().is_none());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("› Read files"));
    host_key_plain(&mut host, KeyCode::Down).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("› Run shell commands"));
    approve(&mut host).await;
    review(&mut host).await;
    host.state.active_agent = Some("another-agent".into());
    assert!(paint(&mut host).contains("Review expired"));
    approve(&mut host).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(rows(&host), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
