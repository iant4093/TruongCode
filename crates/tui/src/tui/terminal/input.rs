//! Keep raw input exclusive to this foreground view. Calling buffered()
//! immediately before a disclosure must see keys already parsed out of
//! the same terminal read, including when a select branch was cancelled.
#[cfg(not(unix))]
mod platform {
    use crossterm::event::{Event, EventStream};
    use futures::{stream::Peekable, StreamExt};
    use std::{io, pin::Pin, task::Poll};

    pub(crate) struct Input(Peekable<EventStream>);
    impl Input {
        pub(crate) fn new() -> io::Result<Self> {
            Ok(Self(EventStream::new().peekable()))
        }

        pub(crate) async fn buffered(&mut self) -> io::Result<bool> {
            Ok(std::future::poll_fn(|cx| {
                Poll::Ready(Pin::new(&mut self.0).poll_peek(cx).is_ready())
            })
            .await)
        }

        pub(crate) async fn next(&mut self) -> Option<io::Result<Event>> {
            self.0.next().await
        }

        pub(super) fn reveal_release(&mut self) -> Option<super::Released> {
            use futures::FutureExt;
            match Pin::new(&mut self.0).peek().now_or_never() {
                Some(Some(Ok(event))) => super::reveal_release(event),
                _ => None,
            }
        }
    }
}

#[cfg(unix)]
mod platform {
    use crossterm::event::{self, Event};
    use std::{io, sync::mpsc, thread, time::Duration};
    use tokio::sync::oneshot;

    // The level-triggered reader retains both a key and SIGWINCH from
    // one poll. Its zero-timeout poll never enters the parser, so a
    // zero-timeout EventStream peek cannot serve as a typeahead guard.
    const CHECK: Duration = Duration::from_micros(500);
    const WAIT: Duration = Duration::from_millis(25);
    type EventResult = io::Result<Option<Event>>;
    type Request = (Duration, oneshot::Sender<EventResult>);

    pub(crate) struct Input {
        requests: Option<mpsc::Sender<Request>>,
        reader: Option<thread::JoinHandle<()>>,
        pending: Option<oneshot::Receiver<EventResult>>,
        ready: Option<Event>,
    }

    fn stopped() -> io::Error {
        io::Error::new(io::ErrorKind::BrokenPipe, "Terminal input stopped")
    }

    fn read(timeout: Duration) -> EventResult {
        if event::poll(timeout)? {
            event::read().map(Some)
        } else {
            Ok(None)
        }
    }

    impl Input {
        pub(crate) fn new() -> io::Result<Self> {
            let (tx, rx) = mpsc::channel::<Request>();
            let (started, ready) = mpsc::sync_channel(1);
            let reader = thread::Builder::new()
                .name("terminal-input".into())
                .spawn(move || {
                    // Install the resize listener before the first frame
                    // can invite a keystroke or a terminal size change.
                    if started
                        .send(event::poll(Duration::ZERO).map(|_| ()))
                        .is_err()
                    {
                        return;
                    }
                    while let Ok((timeout, reply)) = rx.recv() {
                        if reply.send(read(timeout)).is_err() {
                            break;
                        }
                    }
                })?;
            ready.recv().map_err(|_| stopped())??;
            Ok(Self {
                requests: Some(tx),
                reader: Some(reader),
                pending: None,
                ready: None,
            })
        }

        // One request at a time, with no read-ahead into a pending editor
        // handoff. Cancellation leaves the receiver in this struct.
        async fn fill(&mut self, timeout: Duration) -> io::Result<bool> {
            if self.ready.is_some() {
                return Ok(true);
            }
            if self.pending.is_none() {
                let (send, recv) = oneshot::channel();
                self.requests
                    .as_ref()
                    .ok_or_else(stopped)?
                    .send((timeout, send))
                    .map_err(|_| stopped())?;
                self.pending = Some(recv);
            }
            let result = self.pending.as_mut().ok_or_else(stopped)?.await;
            self.pending = None;
            self.ready = result.map_err(|_| stopped())??;
            Ok(self.ready.is_some())
        }

        pub(crate) async fn buffered(&mut self) -> io::Result<bool> {
            // An expired wait may predate this frame. Check again before
            // arming rather than relying on a stale empty result.
            if self.pending.is_some() && self.fill(WAIT).await? {
                return Ok(true);
            }
            self.fill(CHECK).await
        }

        pub(crate) async fn next(&mut self) -> Option<io::Result<Event>> {
            loop {
                match self.fill(WAIT).await {
                    Ok(true) => return self.ready.take().map(Ok),
                    Ok(false) => continue,
                    Err(error) => return Some(Err(error)),
                }
            }
        }

        pub(super) fn reveal_release(&self) -> Option<super::Released> {
            self.ready.as_ref().and_then(super::reveal_release)
        }
    }

    impl Drop for Input {
        fn drop(&mut self) {
            self.requests.take();
            if let Some(reader) = self.reader.take() {
                let _ = reader.join();
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, ModifierKeyCode};

        fn release(code: KeyCode) -> Event {
            Event::Key(KeyEvent::new_with_kind(
                code,
                KeyModifiers::CONTROL,
                KeyEventKind::Release,
            ))
        }

        #[tokio::test]
        async fn directory_reveal_never_consumes_a_second_identical_release_or_foreign_event() {
            for event in [
                Event::FocusLost,
                Event::Paste("x".into()),
                Event::Resize(31, 16),
                release(KeyCode::Esc),
                release(KeyCode::Char('o')),
                Event::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
            ] {
                let (tx, rx) = mpsc::channel::<Request>();
                let next = event.clone();
                let reader = thread::spawn(move || {
                    let (_, send) = rx.recv().unwrap();
                    send.send(Ok(Some(next))).unwrap();
                });
                let mut input = Input {
                    requests: Some(tx),
                    reader: Some(reader),
                    pending: None,
                    ready: Some(release(KeyCode::Char('o'))),
                };
                assert!(input.reveal_interrupted().await.unwrap());
                assert_eq!(input.ready.as_ref(), Some(&event));
            }
        }

        #[tokio::test]
        async fn directory_reveal_preserves_every_interrupt_after_the_chord_ends() {
            for next in [
                None,
                Some(Event::FocusLost),
                Some(Event::Resize(10, 5)),
                Some(Event::Paste("x".into())),
                Some(release(KeyCode::Esc)),
                Some(Event::Key(KeyEvent::new(
                    KeyCode::Char('o'),
                    KeyModifiers::CONTROL,
                ))),
                Some(Event::Key(KeyEvent::new_with_kind(
                    KeyCode::Char('o'),
                    KeyModifiers::CONTROL,
                    KeyEventKind::Repeat,
                ))),
                Some(release(KeyCode::Char('o'))),
            ] {
                let (tx, rx) = mpsc::channel::<Request>();
                let pending = next.clone();
                let reader = thread::spawn(move || {
                    for event in [
                        Some(release(KeyCode::Modifier(ModifierKeyCode::LeftControl))),
                        pending,
                    ] {
                        let (_, send) = rx.recv().unwrap();
                        send.send(Ok(event)).unwrap();
                    }
                });
                let mut input = Input {
                    requests: Some(tx),
                    reader: Some(reader),
                    pending: None,
                    ready: Some(release(KeyCode::Char('o'))),
                };
                assert_eq!(input.reveal_interrupted().await.unwrap(), next.is_some());
                assert_eq!(input.ready, next);
            }
        }
    }
}

pub(in crate::tui) use platform::Input;

#[derive(Clone, Copy, PartialEq)]
enum Released {
    Control,
    Letter,
}

fn reveal_release(event: &crossterm::event::Event) -> Option<Released> {
    use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, ModifierKeyCode};
    let Event::Key(key) = event else {
        return None;
    };
    if key.kind != KeyEventKind::Release
        || !(key.modifiers.is_empty() || key.modifiers == KeyModifiers::CONTROL)
    {
        return None;
    }
    match key.code {
        KeyCode::Char('o' | 'O') => Some(Released::Letter),
        KeyCode::Modifier(ModifierKeyCode::LeftControl | ModifierKeyCode::RightControl) => {
            Some(Released::Control)
        }
        _ => None,
    }
}

impl Input {
    /// Native keyboards can release Ctrl and O while the folder check runs.
    /// Leave any other event queued for its ordinary handler, including
    /// loss of focus, resize, paste, repeats and a second key press.
    pub(in crate::tui) async fn reveal_interrupted(&mut self) -> std::io::Result<bool> {
        let mut first = None;
        for _ in 0..2 {
            if !self.buffered().await? {
                return Ok(false);
            }
            let Some(key) = self.reveal_release() else {
                return Ok(true);
            };
            if first.replace(key) == Some(key) {
                return Ok(true);
            }
            if !matches!(self.next().await, Some(Ok(_))) {
                return Ok(true);
            }
        }
        self.buffered().await
    }
}

#[cfg(test)]
#[test]
fn directory_reveal_skips_only_the_two_modifier_compatible_key_ups() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, ModifierKeyCode};
    let up = |code, modifiers| {
        Event::Key(KeyEvent::new_with_kind(
            code,
            modifiers,
            KeyEventKind::Release,
        ))
    };
    assert!(
        reveal_release(&up(KeyCode::Char('o'), KeyModifiers::CONTROL)) == Some(Released::Letter)
    );
    assert!(
        reveal_release(&up(
            KeyCode::Modifier(ModifierKeyCode::RightControl),
            KeyModifiers::NONE
        )) == Some(Released::Control)
    );
    assert!(reveal_release(&up(KeyCode::Char('o'), KeyModifiers::ALT)).is_none());
    assert!(reveal_release(&up(KeyCode::Char('x'), KeyModifiers::CONTROL)).is_none());
    assert!(reveal_release(&Event::Key(KeyEvent::new_with_kind(
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat
    )))
    .is_none());
}
