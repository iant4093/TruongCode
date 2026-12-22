use super::*;
use crate::tui::{
    display::{Setting, TranscriptDisplay},
    state::TabAction,
};
use opencode_core::{normalize_path, permission::engine::PermissionMode};

async fn visit(host: &mut Host, title: &str) {
    workspace_shortcut(host, 'p').await;
    host_type(host, title).await;
    paint_workspace_selection(host);
    host_key_plain(host, KeyCode::Enter).await;
}

async fn second(host: &mut Host, fixture: &TuiFixture) -> PathBuf {
    let path = second_workspace(fixture);
    submit_draft(host, "/open ../second project").await;
    paint_workspace_selection(host);
    host_key_plain(host, KeyCode::Enter).await;
    assert_eq!(host.runtime.workspace_root, path);
    path
}

fn queue(host: &mut Host, text: &str) {
    host.state.followups.begin(host.session_id, 12, false);
    host.state.composer.set_text(text);
    host.state.queue_draft(host.session_id, 12);
    host.state.followups.pause();
    assert_eq!(host.state.queued().unwrap()[0], text);
}

#[tokio::test]
async fn new_chat_preference_only_uses_global_settings_and_resets_to_current() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("tui-view.json", r#"{"new_chat_launch":true}"#);
    let mut host = test_host(&fixture).await;
    let option = Setting::NewChatLocation;
    assert_eq!(host.state.view.value(option), "Current");
    for (value, launch) in [("Launch", true), ("Current", false)] {
        submit_draft(&mut host, "/settings new chat location").await;
        let screen = fork_picker::draw(&mut host, 114, 34);
        assert!(screen.contains("New chat location"), "{screen}");
        super::display::press(&mut host, KeyCode::Right).await;
        super::display::press(&mut host, KeyCode::F(3)).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.view.value(option), value);
        let saved = TranscriptDisplay::load(&fixture.paths.data_dir);
        assert_eq!(saved.value(option), value);
        assert_eq!(saved.new_chat_launch, launch);
    }
    let json = std::fs::read_to_string(fixture.paths.data_dir.join("tui-view.json")).unwrap();
    assert!(!json.contains("new_chat_launch"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn ctrl_n_restores_the_launch_workspace_with_a_fresh_tab_and_two_sets_of_intact_drafts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut options = fixture.options();
    options.auto_approve = true;
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, options).unwrap();
    let launch = host.runtime.workspace_root.clone();
    let original = host.session_id;
    let repo = host.runtime.repository.clone();
    host.state.view.new_chat_launch = true;
    host.rename_session(original, "launch work".into());
    let remote = second_workspace(&fixture);
    let away = repo
        .create_session(
            &NewSession::new(normalize_path(&remote), "test-cheap").with_title("second work"),
        )
        .unwrap();
    queue(&mut host, "launch queue");
    fixture.write_workspace_file("private.pdf", "%PDF-1.7\npayload\n%%EOF");
    submit_draft(&mut host, "/attach private.pdf").await;
    host.state.composer.set_text("launch draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    visit(&mut host, "second work").await;
    assert_eq!(host.session_id, away.id);
    submit_draft(&mut host, "/reload").await;
    assert_eq!(host.runtime.workspace_root, remote);
    queue(&mut host, "second queue");
    host.state.composer.set_text("second draft");
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    let created = host.session_id;
    assert_ne!(created, away.id, "{}", rendered_screen(&host.state));
    assert_ne!(created, original);
    assert_eq!(host.runtime.workspace_root, launch);
    assert_eq!(host.runtime.model.id, "test-model");
    assert_eq!(
        host.runtime.permission_engine.mode(),
        PermissionMode::Interactive
    );
    assert!(!host.state.auto_approve && !host.options.auto_approve);
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    assert!(host.state.queued().is_none());
    assert!(host.state.tabs.find(original).is_some());
    assert!(host.state.tabs.find(created).is_some());
    assert!(host.state.tabs.find(away.id).is_none());
    assert_eq!(repo.list_sessions().unwrap().len(), 3);
    assert!(repo.load_messages(created).unwrap().is_empty());
    host.tab_action(created, TabAction::Select(original)).await;
    assert_eq!(host.session_id, original);
    assert_eq!(host.state.composer.text(), "launch draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(
        host.state.file_labels().next(),
        Some(("PDF", "private.pdf"))
    );
    assert_eq!(host.state.queued().unwrap()[0], "launch queue");
    assert!(!host.state.followups.running(original));
    visit(&mut host, "second work").await;
    assert_eq!(host.session_id, away.id);
    assert_eq!(host.state.composer.text(), "second draft");
    assert_eq!(host.state.queued().unwrap()[0], "second queue");
    assert!(!host.state.followups.running(away.id));
    assert!(!host.state.has_files());
    assert!(!remote.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn current_is_default_and_both_new_aliases_follow_launch_in_mini_and_fullscreen() {
    let provider = MockAnthropic::start().await;
    for (mini, command) in [(false, "/new"), (true, "/clear")] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut options = fixture.options();
        options.mini_replay = mini.then_some(15);
        options.mini_quiet = mini;
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::new(runtime, options).unwrap();
        let launch = host.runtime.workspace_root.clone();
        let initial = host.session_id;
        let remote = second(&mut host, &fixture).await;
        let first = host.session_id;
        submit_draft(&mut host, command).await;
        let second = host.session_id;
        assert_ne!(first, second);
        assert_eq!(host.runtime.workspace_root, remote);
        host.state.view.new_chat_launch = true;
        submit_draft(&mut host, command).await;
        assert_eq!(
            host.runtime.workspace_root,
            launch,
            "{}",
            rendered_screen(&host.state)
        );
        assert!(![initial, first, second].contains(&host.session_id));
        assert!(host.state.composer.is_empty());
        assert_eq!(host.state.quiet_mini(), mini);
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 4);
        let previous = host.session_id;
        submit_draft(&mut host, command).await;
        assert_eq!(host.runtime.workspace_root, launch);
        assert_ne!(previous, host.session_id);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn changed_or_unavailable_launch_or_current_owner_never_falls_back_to_a_different_project() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let launch = host.runtime.workspace_root.clone();
    let original = host.session_id;
    let remote = second(&mut host, &fixture).await;
    let away = host.session_id;
    let repo = host.runtime.repository.clone();
    host.state.view.new_chat_launch = true;
    host.state.composer.set_text("private in second project");
    let refuse = async |host: &mut Host| {
        host_key(host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
        assert_eq!(host.session_id, away);
        assert_eq!(host.state.composer.text(), "private in second project");
        assert_eq!(host.runtime.workspace_root, remote);
        assert_eq!(repo.list_sessions().unwrap().len(), 2);
    };
    for owner in [original, away] {
        repo.set_session_archived(owner, true).unwrap();
        refuse(&mut host).await;
        repo.set_session_archived(owner, false).unwrap();
    }
    repo.update_session_model(original, "test-cheap").unwrap();
    refuse(&mut host).await;
    repo.update_session_model(original, "test-model").unwrap();
    host.state.busy = true;
    host.active_job = Some(113);
    refuse(&mut host).await;
    assert_eq!(host.active_job, Some(113));
    host.active_job = None;
    host.state.busy = false;
    for project in [&launch, &remote] {
        let other = project.with_file_name("original-location");
        std::fs::rename(project, &other).unwrap();
        std::fs::create_dir(project).unwrap();
        refuse(&mut host).await;
        std::fs::remove_dir(project).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&other, project).unwrap();
            refuse(&mut host).await;
            std::fs::remove_file(project).unwrap();
        }
        std::fs::rename(other, project).unwrap();
    }
    fixture.write_workspace_file("opencode.toml", "bad = [");
    refuse(&mut host).await;
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_never_moves_a_running_tab_or_its_unanswered_question() {
    use super::live_turns::{new_tab, wait_for_tab};
    let provider =
        MockAnthropic::start_scripted(vec![tool_use_sse("q", "question", &question_args_one())])
            .await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let remote = second(&mut host, &fixture).await;
    let busy = host.session_id;
    submit_draft(&mut host, "ask a question").await;
    let runner = host.turn_runner.clone().unwrap();
    host.state.view.new_chat_launch = true;
    // Invoke the host guard before draining the queued question. The
    // follow-up switch can park the running turn independently of timing.
    host.execute_effect(Effect::NewSession).await;
    assert!(host.live_tabs.is_empty() && host.session_id == busy && !runner.is_cancelled());
    host.state.view.new_chat_launch = false;
    let foreground = new_tab(&mut host).await;
    wait_for_tab(&mut host, busy, true).await;
    assert!(host.live_tabs[&busy].state.pending_question.is_some());
    host.state.composer.set_text("local only");
    host.state.view.new_chat_launch = true;
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, foreground);
    assert_eq!(host.state.composer.text(), "local only");
    assert_eq!(host.runtime.workspace_root, remote);
    assert!(host.live_tabs[&busy].state.pending_question.is_some());
    assert!(!runner.is_cancelled());
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 3);
    host.execute_effect(Effect::Quit).await;
    assert!(runner.is_cancelled());
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}
