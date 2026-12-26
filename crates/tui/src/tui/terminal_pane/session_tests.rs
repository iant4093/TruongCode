use super::*;
use crossterm::event::{KeyCode, KeyModifiers};
use ratatui::{backend::TestBackend, Terminal};

fn setup(cap: usize) -> (Session, Receiver<Command>) {
    let sink = Arc::new(Sink::new());
    let size = Size::fit(Rect::new(0, 0, 40, 8)).unwrap();
    sink.id.set("owned".into()).unwrap();
    sink.view().screen = Some(Screen::new(size));
    let (send, receive) = mpsc::sync_channel(cap);
    let session = Session {
        manager: Arc::new(TerminalManager::new(sink.clone())),
        sink,
        send,
        size,
        started: Instant::now(),
        shell: "sh".into(),
        shutdown: false,
    };
    (session, receive)
}

impl Session {
    pub(in crate::tui::terminal_pane) fn fixture() -> (Self, impl Sized) {
        let (session, receiver) = setup(8);
        session.sink.activate();
        (session, receiver)
    }
}

fn enter() -> KeyEvent {
    KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
}

fn render(session: &Session) -> String {
    let mut term = Terminal::new(TestBackend::new(40, 8)).unwrap();
    term.draw(|frame| session.paint(frame, frame.area(), &Theme::default(), true, false))
        .unwrap();
    term.backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[tokio::test]
async fn routing_requires_attach_and_an_exact_pty_and_drops_the_grid_on_close() {
    let (mut session, receive) = setup(2);
    let sink = Arc::clone(&session.sink);
    assert_eq!(session.phase(), Phase::Starting);
    assert!(session.key(enter()).is_err());
    assert!(receive.try_recv().is_err());
    sink.bytes("foreign", b"not ours");
    sink.output(&TerminalOutputEvent {
        id: "owned".into(),
        data_base64: "not raw output".into(),
    });
    sink.exit(&TerminalExitEvent {
        id: "foreign".into(),
        code: Some(4),
        signal: None,
    });
    assert!(!session.changed());
    sink.bytes("owned", b"local only");
    sink.activate();
    assert!(session.changed());
    assert!(!session.changed());
    assert_eq!(session.phase(), Phase::Live);
    assert_eq!(render(&session).trim(), "local only");
    sink.exit(&TerminalExitEvent {
        id: "owned".into(),
        code: Some(9),
        signal: None,
    });
    sink.activate();
    sink.bytes("owned", b"after exit");
    assert_eq!(session.phase(), Phase::Exited(Some(9)));
    assert_eq!(render(&session).trim(), "local only");
    assert!(session.paste("input").is_err());
    assert!(receive.try_recv().is_err());
    assert!(session.close().unwrap().await.unwrap());
    assert!(session.close().is_none());
    assert_eq!(session.phase(), Phase::Closed);
    assert_eq!(render(&session).trim(), "");
}

#[tokio::test]
async fn input_respects_screen_modes_focus_epoch_scroll_and_resize_order() {
    let (mut session, receive) = setup(4);
    let sink = Arc::clone(&session.sink);
    sink.activate();
    sink.bytes("owned", b"\x1b[?2004h\x1b[?1h");
    for _ in 0..25 {
        sink.bytes("owned", b"line\r\n");
    }
    session.scroll(12);
    assert!(session.offset() > 0);
    assert!(session.paste("one\ntwo").is_err());
    assert!(session.offset() > 0);
    session.paste("hello").unwrap();
    assert_eq!(session.offset(), 0);
    session.blur();
    session
        .key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
        .unwrap();
    let size = Size::fit(Rect::new(0, 0, 16, 3)).unwrap();
    session.resize(size);
    session.resize(size);
    assert!(
        matches!(receive.try_recv(),Ok(Command::Write(focus,text)) if focus != sink.view().focus && text.as_str()=="\x1b[200~hello\x1b[201~")
    );
    assert!(
        matches!(receive.try_recv(),Ok(Command::Write(focus,text)) if focus == sink.view().focus && text.as_str()=="\x1bOA")
    );
    assert!(matches!(receive.try_recv(),Ok(Command::Resize(actual)) if actual==size));
    assert!(receive.try_recv().is_err());
    assert_eq!(session.shell(), "sh");
}

#[tokio::test]
async fn queue_exhaustion_revokes_the_shell_instead_of_submitting_a_partial_command() {
    let (mut session, receive) = setup(1);
    session.sink.activate();
    session.paste("first").unwrap();
    assert_eq!(session.paste("second"), Err(OVERFLOW));
    assert_eq!(session.phase(), Phase::Failed(OVERFLOW));
    assert!(session.sink.view().screen.is_none());
    assert!(session.key(enter()).is_err());
    assert!(matches!(receive.try_recv(),Ok(Command::Write(_,text)) if text.as_str()=="first"));
    assert!(receive.try_recv().is_err());
}

#[tokio::test]
async fn expired_startup_or_permission_loss_cannot_be_rearmed_by_reader_callbacks() {
    let (mut session, _) = setup(2);
    session.started -= STARTUP;
    assert!(session.changed());
    session.sink.activate();
    assert_eq!(session.phase(), Phase::Failed(TIMEOUT));
    let (mut session, _) = setup(2);
    session.sink.activate();
    session.sink.bytes("owned", b"private");
    session.sink.retire(Phase::Failed(STALE));
    session.sink.exit(&TerminalExitEvent {
        id: "owned".into(),
        code: None,
        signal: None,
    });
    assert!(session.changed());
    assert_eq!(session.phase(), Phase::Failed(STALE));
    assert!(render(&session).trim().is_empty());
    for bad in [None, Some(""), Some("x\nsh"), Some("y\u{202e}here")] {
        assert!(label(bad).is_err());
    }
}

#[tokio::test]
async fn queue_batches_only_adjacent_text_and_rechecks_controls_and_each_paste() {
    let (mut session, receive) = setup(CAPACITY);
    session.sink.activate();
    let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    for ch in "a♫界💡".chars() {
        session.key(key(ch)).unwrap();
    }
    session.paste("x").unwrap();
    session.key(key('b')).unwrap();
    session.key(enter()).unwrap();
    session.key(key('c')).unwrap();
    session.blur();
    session.key(key('d')).unwrap();
    session
        .key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
        .unwrap();
    for cols in [70, 82, 125] {
        session.resize(Size::fit(Rect::new(0, 0, cols, 25)).unwrap());
    }
    session.key(key('z')).unwrap();
    let mut queue = Queue {
        receive,
        pending: None,
    };
    assert!(matches!(queue.next(),Some(Command::Typed(0,text)) if text.as_str()=="a♫界💡"));
    assert!(matches!(queue.next(),Some(Command::Write(0,text)) if text.as_str()=="x"));
    assert!(matches!(queue.next(),Some(Command::Typed(0,text)) if text.as_str()=="b"));
    assert!(matches!(queue.next(),Some(Command::Write(0,text)) if text.as_str()=="\r"));
    assert!(matches!(queue.next(),Some(Command::Typed(0,text)) if text.as_str()=="c"));
    assert!(matches!(queue.next(),Some(Command::Typed(1,text)) if text.as_str()=="d"));
    assert!(matches!(queue.next(),Some(Command::Write(1,text)) if text.as_str()=="\x03"));
    assert!(matches!(queue.next(),Some(Command::Resize(size)) if size.cols.get()==125));
    assert!(matches!(queue.next(),Some(Command::Typed(1,text)) if text.as_str()=="z"));
    assert!(queue.pending.is_none() && queue.receive.try_recv().is_err());
}

#[tokio::test]
async fn queue_limits_multibyte_bursts_and_stop_discards_unwritten_text() {
    let (mut session, receive) = setup(CAPACITY);
    session.sink.activate();
    let key = KeyEvent::new(KeyCode::Char('💡'), KeyModifiers::NONE);
    for _ in 0..MAX_KEYS + 3 {
        session.key(key).unwrap();
    }
    let mut queue = Queue {
        receive,
        pending: None,
    };
    assert!(matches!(queue.next(), Some(Command::Typed(0,text)) if text.len()==MAX_KEYS*4));
    assert!(matches!(queue.next(),Some(Command::Typed(0,text)) if text.as_str()=="💡💡💡"));
    session.key(key).unwrap();
    session.key(key).unwrap();
    session.close();
    assert!(matches!(queue.next(), Some(Command::Stop)));
}
