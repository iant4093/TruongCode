use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::mpsc;
use tokio::time::advance;

#[derive(Default)]
struct Checks {
    ready: AtomicUsize,
    finished: AtomicUsize,
    closed: AtomicBool,
    lost_owner: AtomicBool,
}

struct Fake {
    state: Arc<Checks>,
    events: mpsc::UnboundedReceiver<Signal>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.state.closed.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl Device for Fake {
    async fn read(&mut self) -> Signal {
        self.events.recv().await.ok_or(UNAVAILABLE)?
    }

    async fn finish(&mut self) -> Result<(), &'static str> {
        self.state.finished.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct Run {
    checks: Arc<Checks>,
    id: Uuid,
    sessions: Sessions,
    sender: mpsc::UnboundedSender<Signal>,
    task: tokio::task::JoinHandle<DictationEvent>,
}

impl Run {
    fn start() -> Self {
        let sessions = Sessions::default();
        let ticket = sessions.claim().unwrap();
        let id = ticket.id;
        let checks = Arc::new(Checks::default());
        let (sender, events) = mpsc::unbounded_channel();
        let state = checks.clone();
        let task = tokio::spawn(async move {
            capture(
                Fake {
                    events,
                    state: state.clone(),
                },
                ticket.control.clone(),
                |_| std::future::ready(!state.lost_owner.load(Ordering::SeqCst)),
                || {
                    state.ready.fetch_add(1, Ordering::SeqCst);
                    true
                },
            )
            .await
        });
        Self {
            sessions,
            sender,
            checks,
            id,
            task,
        }
    }

    async fn ready(&self) {
        self.sender.send(Ok(None)).unwrap();
        tokio::task::yield_now().await;
        assert_eq!(self.checks.ready.load(Ordering::SeqCst), 1);
    }

    async fn result(self) -> DictationEvent {
        let event = self.task.await.unwrap();
        assert!(self.checks.closed.load(Ordering::SeqCst));
        assert!(self.sessions.claim().is_ok());
        event
    }
}

#[test]
fn only_the_owner_can_finish_or_cancel_the_current_attempt() {
    let sessions = Sessions::default();
    let first = sessions.claim().unwrap();
    let id = first.id;
    assert!(sessions.claim().is_err());
    sessions.stop(Some(id), true).unwrap();
    sessions.stop(Some(id), false).unwrap();
    assert!(*first.control.borrow() == Intent::Cancel);
    drop(first);
    let second = sessions.claim().unwrap();
    assert_ne!(id, second.id);
    assert!(sessions.stop(Some(id), false).is_err());
    assert!(*second.control.borrow() == Intent::Listen);
    sessions.stop(None, true).unwrap();
    assert!(*second.control.borrow() == Intent::Cancel);
}

#[tokio::test(start_paused = true)]
async fn deliberate_finish_returns_only_the_final_editable_words_and_releases_the_device() {
    let run = Run::start();
    run.ready().await;
    run.sessions.stop(Some(run.id), false).unwrap();
    run.sessions.stop(Some(run.id), false).unwrap();
    tokio::task::yield_now().await;
    assert_eq!(run.checks.finished.load(Ordering::SeqCst), 1);
    run.sender
        .send(Ok(Some("  mở file src/lib.rs  ".into())))
        .unwrap();
    assert!(
        matches!(run.result().await, DictationEvent::Finished { text } if text == "mở file src/lib.rs")
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_wins_over_late_words_even_while_finishing_or_starting() {
    for prepared in [true, false] {
        let run = Run::start();
        if prepared {
            run.ready().await;
            run.sessions.stop(Some(run.id), false).unwrap();
            tokio::task::yield_now().await;
        }
        run.sessions.stop(Some(run.id), true).unwrap();
        run.sender.send(Ok(Some("private".into()))).unwrap();
        assert!(run.result().await == DictationEvent::Cancelled);
    }
}

#[tokio::test(start_paused = true)]
async fn leaving_the_target_disposes_even_a_silent_device_and_blocks_stale_delivery() {
    for late in [true, false] {
        let run = Run::start();
        run.ready().await;
        run.checks.lost_owner.store(true, Ordering::SeqCst);
        if late {
            run.sender.send(Ok(Some("private".into()))).unwrap();
        }
        advance(Duration::from_millis(300)).await;
        assert!(run.result().await == DictationEvent::Cancelled);
    }
}

#[tokio::test(start_paused = true)]
async fn startup_listening_and_finalization_have_separate_finite_deadlines() {
    let run = Run::start();
    let start = Instant::now();
    assert!(
        matches!(run.result().await, DictationEvent::Failed { message } if message.contains("permissions"))
    );
    assert_eq!(start.elapsed(), PREPARE);
    let run = Run::start();
    run.ready().await;
    advance(RECORD).await;
    tokio::task::yield_now().await;
    assert_eq!(run.checks.finished.load(Ordering::SeqCst), 1);
    assert!(
        matches!(run.result().await, DictationEvent::Failed { message } if message.contains("shorter"))
    );
    assert_eq!(start.elapsed(), PREPARE + RECORD + FINALIZE);
}

#[tokio::test(start_paused = true)]
async fn unknown_order_and_explicit_device_errors_never_insert_a_partial_result() {
    for event in [Err(UNAVAILABLE), Ok(Some("not ready".into()))] {
        let run = Run::start();
        run.sender.send(event).unwrap();
        assert!(matches!(run.result().await, DictationEvent::Failed { .. }));
    }
    let run = Run::start();
    run.ready().await;
    run.sender.send(Ok(None)).unwrap();
    assert!(matches!(run.result().await, DictationEvent::Failed { .. }));
}

#[test]
fn dictation_results_are_bounded_and_only_send_words_on_success() {
    for words in [
        "".into(),
        " \n ".into(),
        "private\0data".into(),
        "x".repeat(MAX_TEXT_BYTES + 1),
    ] {
        let event = transcript(words);
        assert!(matches!(event, DictationEvent::Failed { .. }));
        let json = serde_json::to_string(&event).unwrap();
        assert!(!json.contains("private"));
        assert!(!json.contains("\"text\""));
    }
    assert_eq!(
        serde_json::to_value(DictationEvent::Ready).unwrap(),
        serde_json::json!({"type":"ready"})
    );
    assert_eq!(
        serde_json::to_value(DictationEvent::Cancelled).unwrap(),
        serde_json::json!({"type":"cancelled"})
    );
    assert_eq!(
        serde_json::to_value(transcript("hello".into())).unwrap(),
        serde_json::json!({"type":"finished","text":"hello"})
    );
}

#[test]
fn focus_loss_cancels_recording_and_finalization_but_not_the_permission_dialog() {
    let sessions = Sessions::default();
    for finishing in [false, true] {
        let ticket = sessions.claim().unwrap();
        sessions.blur();
        assert!(*ticket.control.borrow() == Intent::Listen);
        assert!(ticket.listening());
        if finishing {
            sessions.stop(Some(ticket.id), false).unwrap();
        }
        sessions.blur();
        assert!(*ticket.control.borrow() == Intent::Cancel);
        assert!(!ticket.release());
        let next = sessions.claim().unwrap();
        drop(ticket);
        assert!(next.listening());
        assert!(next.release());
        assert!(!next.release());
    }
}
