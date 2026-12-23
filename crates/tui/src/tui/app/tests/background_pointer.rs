use super::*;
use crate::tui::state::TranscriptEntry;
use crossterm::event::{
    MouseButton::{Left, Right},
    MouseEvent,
    MouseEventKind::{self, Down, Drag, ScrollDown, Up},
};
use opencode_core::{PermissionAction, PermissionRequest};
use ratatui::{backend::TestBackend, buffer::Buffer, Terminal};

type Point = (u16, u16);

fn paint(host: &mut Host, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let frame = terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    host.paint_background_hint(frame.area.as_size());
    terminal.backend().buffer().clone()
}

fn point(host: &mut Host) -> Point {
    let frame = paint(host, 116, 25);
    let pointer = host
        .background_pointer
        .as_ref()
        .expect("shown foreground hint");
    let hit = pointer.hit;
    let label = (hit.x..hit.right())
        .map(|x| frame[(x, hit.y)].symbol())
        .collect::<String>();
    assert_eq!(label, " Ctrl+B  background");
    (hit.x + 1, hit.y)
}

async fn mouse(
    host: &mut Host,
    kind: MouseEventKind,
    (column, row): Point,
    modifiers: KeyModifiers,
) {
    host.handle_terminal_event(Event::Mouse(MouseEvent {
        column,
        row,
        kind,
        modifiers,
    }))
    .await;
}

async fn press(host: &mut Host) -> Point {
    let p = point(host);
    mouse(host, Down(Left), p, KeyModifiers::NONE).await;
    assert_eq!(
        host.background_pointer
            .as_ref()
            .and_then(|target| target.pressed),
        Some(p)
    );
    p
}

async fn release_blocked(host: &mut Host, p: Point) {
    mouse(host, Up(Left), p, KeyModifiers::NONE).await;
    assert_eq!(
        host.runtime
            .foreground_shells
            .running(host.session_id)
            .len(),
        1
    );
    assert!(BackgroundShells::global().list(host.session_id).is_empty());
    assert_eq!(host.state.composer.text(), "unsent draft");
}

#[tokio::test]
async fn only_same_cell_fresh_shell_and_current_foreground_job_can_transfer_ownership() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nshell=\"allow\"\n");
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    host.rename_session(id, "named".into());
    #[cfg(windows)]
    let command = "powershell.exe -NoProfile -NonInteractive -Command Start-Sleep -Seconds 45";
    #[cfg(not(windows))]
    let command = "sleep 45";
    provider.queue(tool_use_sse("real", "bash", &json!({"command":command})));
    provider.queue(text_sse("carried on"));
    submit_draft(&mut host, "select this text").await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while host.state.foreground_shells().next().is_none() {
            let event = host.events.recv().await.unwrap();
            host.handle_agent_event(event);
        }
    })
    .await
    .unwrap();
    host_type(&mut host, "unsent draft").await;
    let plain = KeyModifiers::NONE;
    paint(&mut host, 34, 25);
    assert!(host.background_pointer.is_none());
    let p = point(&mut host);
    release_blocked(&mut host, p).await;
    for (kind, mods) in [(Down(Right), plain), (Down(Left), KeyModifiers::SHIFT)] {
        point(&mut host);
        mouse(&mut host, kind, p, mods).await;
        release_blocked(&mut host, p).await;
    }
    // A transcript selection can begin before the shell takes focus.
    // Releasing over a newly painted hint must not complete a click.
    host.state.busy = false;
    host.state.view.copy_on_select = false;
    let stream = host.state.stream_assistant.take();
    let frame = paint(&mut host, 116, 25);
    let from = (0..frame.area.height)
        .find_map(|y| {
            let row = (0..frame.area.width)
                .map(|x| frame[(x, y)].symbol())
                .collect::<String>();
            row.find("select this text")
                .map(|byte| (row[..byte].chars().count() as u16, y))
        })
        .unwrap();
    assert!(host.background_pointer.is_none());
    mouse(&mut host, Down(Left), from, plain).await;
    mouse(&mut host, Drag(Left), (from.0 + 5, from.1), plain).await;
    assert!(host.state.selection.active());
    host.state.busy = true;
    host.state.stream_assistant = stream;
    assert_eq!(point(&mut host), p);
    release_blocked(&mut host, p).await;
    for kind in [Drag(Left), ScrollDown, MouseEventKind::Moved] {
        press(&mut host).await;
        mouse(&mut host, kind, p, plain).await;
        point(&mut host);
        release_blocked(&mut host, p).await;
    }
    press(&mut host).await;
    release_blocked(&mut host, (p.0 + 1, p.1)).await;
    press(&mut host).await;
    paint(&mut host, 117, 25);
    release_blocked(&mut host, p).await;
    press(&mut host).await;
    host.handle_terminal_event(Event::Resize(116, 25)).await;
    release_blocked(&mut host, p).await;
    press(&mut host).await;
    host.state.open_help();
    paint(&mut host, 116, 25);
    assert!(host.background_pointer.is_none());
    host.state.close_overlay();
    point(&mut host);
    release_blocked(&mut host, p).await;
    press(&mut host).await;
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: id,
        action: PermissionAction::Read,
        target: "other".into(),
        description: None,
    });
    release_blocked(&mut host, p).await;
    host.state.pending_permission = None;
    press(&mut host).await;
    host.state.view.mouse_capture = false;
    release_blocked(&mut host, p).await;
    host.state.view.mouse_capture = true;
    press(&mut host).await;
    host.state.cancelling = true;
    release_blocked(&mut host, p).await;
    host.state.cancelling = false;
    press(&mut host).await;
    host.state.session_id = Some(Uuid::new_v4());
    release_blocked(&mut host, p).await;
    host.state.session_id = Some(id);
    press(&mut host).await;
    let owner = std::mem::replace(&mut host.checkout_owner, Arc::new(()));
    release_blocked(&mut host, p).await;
    host.checkout_owner = owner;
    press(&mut host).await;
    let job = host.active_job.replace(host.job_seq.wrapping_add(1));
    release_blocked(&mut host, p).await;
    host.active_job = job;
    press(&mut host).await;
    host.runtime
        .repository
        .set_session_archived(id, true)
        .unwrap();
    release_blocked(&mut host, p).await;
    host.runtime
        .repository
        .set_session_archived(id, false)
        .unwrap();
    press(&mut host).await;
    let index = host
        .state
        .transcript
        .iter()
        .position(|row| matches!(row, TranscriptEntry::Tool(card) if card.call_id=="real"))
        .unwrap();
    let mut extra = host.state.transcript[index].clone();
    if let TranscriptEntry::Tool(card) = &mut extra {
        card.call_id = "extra".into();
    }
    host.state.transcript.push(extra);
    release_blocked(&mut host, p).await;
    // A plausible transcript entry cannot substitute for a live process.
    point(&mut host);
    mouse(&mut host, Down(Left), p, plain).await;
    assert!(host
        .background_pointer
        .as_ref()
        .is_none_or(|target| target.pressed.is_none()));
    release_blocked(&mut host, p).await;
    host.state.transcript.pop();

    press(&mut host).await;
    if let TranscriptEntry::Tool(card) = &mut host.state.transcript[index] {
        card.started_at = card.started_at.map(|time| time + Duration::from_millis(1));
    }
    release_blocked(&mut host, p).await;

    // An ordinary redraw between down and up keeps the intended target.
    press(&mut host).await;
    assert_eq!(point(&mut host), p);
    mouse(&mut host, Up(Left), p, plain).await;
    let outcome = next_turn(&mut host).await;
    host.drain_events();
    assert_eq!(outcome.final_text.as_deref(), Some("carried on"));
    assert_eq!(host.state.composer.text(), "unsent draft");
    let jobs = BackgroundShells::global().list(id);
    assert_eq!(jobs.len(), 1);
    assert!(provider.turn_requests()[1].contains(jobs[0].id()));
    assert!(host.runtime.foreground_shells.running(id).is_empty());
    host.runtime.shutdown_background_shells().await;
    assert!(jobs[0].completion().is_some());
    provider.shutdown();
}
