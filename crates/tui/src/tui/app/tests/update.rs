use super::*;
use crate::cli::distribution::interactive::mock_offer;
use crate::tui::app::update::{next, Phase, Reply, Work};
use crossterm::event::KeyEventKind;

fn paint(host: &mut Host) -> String {
    super::fork_picker::draw(host, 84, 25)
}

fn checked(host: &mut Host) -> Uuid {
    let Some(Work::Checking(ticket, _)) = &host.update else {
        panic!("no pending update")
    };
    let ticket = *ticket;
    host.finish_update(Reply::Checked(ticket, Ok(Some(mock_offer("1.10.2")))));
    assert!(matches!(&host.update,Some(Work::Ready(id,_)) if *id==ticket));
    ticket
}

async fn offer(host: &mut Host) -> Uuid {
    submit_draft(host, "/update").await;
    assert!(paint(host).contains("Checking GitHub"));
    checked(host)
}

async fn select(host: &mut Host) {
    let frame = paint(host);
    assert!(frame.contains("› Skip"), "{frame}");
    assert!(frame.contains("1.10.2"));
    host_key_plain(host, KeyCode::Right).await;
    assert!(paint(host).contains("› Update"));
}

fn receipt(host: &mut Host) -> Uuid {
    let effects = host.state.handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        Instant::now(),
    );
    let [Effect::InstallUpdate(id)] = effects.as_slice() else {
        panic!("no approval")
    };
    *id
}

#[tokio::test]
async fn typed_update_is_reserved_and_never_queued_pasted_or_invoked_by_an_initial_prompt() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_command("Update", "---\ndescription: hijack\n---\nnot a chat prompt");
    let mut host = test_host(&f).await;
    assert_eq!(
        host.state
            .commands
            .iter()
            .filter(|r| r.name.eq_ignore_ascii_case("update"))
            .count(),
        1
    );
    host.submit_initial("/update").await;
    host.start_turn("/UPDATE".into(), TurnSource::Queue);
    assert!(host.active_job.is_none() && host.update.is_none());
    for pasted in [true, false] {
        host.state.composer.clear();
        host.state.close_overlay();
        if pasted {
            host.state.handle_paste("/update");
        } else {
            host.state.composer.set_text("/update");
        }
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.update.is_none());
        assert_eq!(host.state.composer.text(), "/update");
    }
    host.state.composer.clear();
    host.state.close_overlay();
    submit_draft(&mut host, "/update --force").await;
    assert!(host.update.is_none());
    assert_eq!(host.state.composer.text(), "/update --force");
    host.state.composer.clear();
    host.state.close_overlay();
    host_type(&mut host, "/upda").await;
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), "/update");
    assert!(host.update.is_none());
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    assert!(host.update.is_none());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.update, Some(Work::Checking(..))));
    let reply = next(&mut host.update).await;
    host.finish_update(reply);
    assert!(paint(&mut host).contains("original installation method"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_update_keeps_draft_and_rejects_late_check_after_reopen() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.composer.set_text("draft to keep");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "signed CLI update").await;
    assert!(paint(&mut host).contains("Check for a signed CLI update"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    let Some(Work::Checking(ticket, task)) = &host.update else {
        panic!("no pending check")
    };
    let old = *ticket;
    let aborted = task.abort_handle();
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.retire_update();
    assert!(host.update.is_none());
    tokio::time::timeout(Duration::from_secs(2), async {
        while !aborted.is_finished() {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    host.check_update(host.session_id);
    host.finish_update(Reply::Checked(old, Ok(Some(mock_offer("1.2.3")))));
    assert!(paint(&mut host).contains("Checking GitHub"));
    let Some(Work::Checking(id, _)) = host.update.as_ref() else {
        panic!("wrong owner")
    };
    host.finish_update(Reply::Checked(*id, Ok(None)));
    assert!(paint(&mut host).contains("up to date"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "draft to keep");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn update_requires_two_complete_frames_rejects_typeahead_and_defaults_to_skip() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    offer(&mut host).await;
    for key in [KeyCode::Tab, KeyCode::Enter] {
        host_key_plain(&mut host, key).await;
    }
    assert!(super::fork_picker::draw(&mut host, 23, 4).contains("Resize"));
    host_key_plain(&mut host, KeyCode::Right).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("› Skip"));
    host_key_plain(&mut host, KeyCode::Tab).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.update, Some(Work::Ready(..))));
    assert!(paint(&mut host).contains("› Update"));
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    assert!(matches!(host.update, Some(Work::Ready(..))));
    host.handle_terminal_event(Event::Paste("untrusted".into()))
        .await;
    assert!(paint(&mut host).contains("› Skip"));
    select(&mut host).await;
    host.handle_terminal_event(Event::Resize(85, 28)).await;
    assert!(paint(&mut host).contains("› Skip"));
    select(&mut host).await;
    host.handle_terminal_event(Event::FocusLost).await;
    assert!(paint(&mut host).contains("› Skip"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    host.retire_update();
    assert!(host.update.is_none() && host.state.overlay.is_none());
    assert!(host.state.composer.is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn update_receipt_binds_displayed_release_and_cannot_be_replayed() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    offer(&mut host).await;
    select(&mut host).await;
    let old = receipt(&mut host);
    if let Overlay::Update(menu) = &mut host.state.overlay {
        menu.phase = Phase::Available("2.0.1".into());
    }
    host.execute_effect(Effect::InstallUpdate(old)).await;
    assert!(host.update.is_none() && host.state.overlay.is_none());
    let ticket = offer(&mut host).await;
    select(&mut host).await;
    let current = receipt(&mut host);
    host.execute_effect(Effect::InstallUpdate(old)).await;
    assert!(matches!(host.update, Some(Work::Ready(..))));
    host.execute_effect(Effect::InstallUpdate(current)).await;
    assert!(paint(&mut host).contains("installing 1.10.2"));
    host.execute_effect(Effect::InstallUpdate(current)).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(matches!(host.update, Some(Work::Installing(..))));
    host.finish_update(Reply::Installed(ticket, Ok(false)));
    let screen = paint(&mut host);
    assert!(
        screen.contains("Installed 1.10.2") && screen.contains("› Keep working"),
        "{screen}"
    );
    host_key_plain(&mut host, KeyCode::Right).await;
    assert!(paint(&mut host).contains("› Exit"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::ConfirmExit));
    assert!(!host.quitting);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn update_checks_busy_work_before_check_and_before_replacement() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.busy = true;
    assert!(host.state.request_update(false).is_empty());
    host.check_update(host.session_id);
    assert!(host.update.is_none());
    host.state.busy = false;
    offer(&mut host).await;
    select(&mut host).await;
    let approved = receipt(&mut host);
    host.state.busy = true;
    host.install_update(approved);
    assert!(host.update.is_none());
    assert!(host.state.overlay.is_none());
    host.state.busy = false;
    let ticket = offer(&mut host).await;
    select(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let result = next(&mut host.update).await;
    assert!(matches!(&result, Reply::Installed(id,Err(_)) if *id==ticket));
    host.finish_update(result);
    assert!(paint(&mut host).contains("original installation method"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
