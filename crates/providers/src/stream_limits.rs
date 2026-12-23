//! Bounded lines for both SSE transports. A byte stream is not a sequence of
//! events. In particular a peer can keep one line open over many HTTP chunks.
//! Only the current line and the unread part of one chunk have to be retained.
//! No deadline or wire-byte cap on an otherwise healthy, long generation.

use futures::{Stream, StreamExt};
use std::pin::Pin;

pub(super) const MAX_EVENT: usize = 16 * 1024 * 1024;
pub(super) use opencode_core::agent::{
    MAX_TOOL_CALLS_PER_STEP, MAX_TOOL_IDENTITY_BYTES, MAX_TOOL_INPUT_BYTES,
};

#[derive(Debug)]
pub(super) enum ReadError {
    Transport(reqwest::Error),
    Limit,
}

pub(super) type Body<B> = Pin<Box<dyn Stream<Item = Result<B, reqwest::Error>> + Send>>;

pub(super) struct Lines<B> {
    chunk: Option<B>,
    offset: usize,
    after_cr: bool,
}

impl<B: AsRef<[u8]>> Lines<B> {
    pub(super) fn new() -> Self {
        Self {
            chunk: None,
            offset: 0,
            after_cr: false,
        }
    }

    /// Append the next logical line, excluding its terminator. False leaves a
    /// possible final unterminated line for the protocol's own EOF policy.
    pub(super) async fn read(
        &mut self,
        body: &mut Body<B>,
        out: &mut Vec<u8>,
        limit: usize,
    ) -> Result<bool, ReadError> {
        tokio::task::consume_budget().await;
        loop {
            if self.chunk.is_none() {
                // A buffered relay can send only comments or empty fragments.
                // Preserve cancellation even on an always-ready source.
                tokio::task::consume_budget().await;
                let Some(item) = body.next().await else {
                    return Ok(false);
                };
                self.chunk = Some(item.map_err(ReadError::Transport)?);
                self.offset = 0;
            }
            let Some(chunk) = &self.chunk else { continue };
            let rest = &chunk.as_ref()[self.offset..];
            if rest.is_empty() {
                self.chunk = None;
                continue;
            }
            if std::mem::take(&mut self.after_cr) && rest.first() == Some(&b'\n') {
                self.offset += 1;
                continue;
            }
            let end = rest
                .iter()
                .position(|&c| matches!(c, b'\n' | b'\r'))
                .unwrap_or(rest.len());
            if end > limit.saturating_sub(out.len()) {
                return Err(ReadError::Limit);
            }
            out.extend_from_slice(&rest[..end]);
            if let Some(&separator) = rest.get(end) {
                self.after_cr = separator == b'\r';
                self.offset += end + 1;
                return Ok(true);
            }
            self.chunk = None;
        }
    }
}

/// Feed only complete lines into the EventSource decoder. It retains all data
/// fields until a separator, so charge the whole event before handing it over.
/// A bare EOF must not turn a partial message_stop into a successful response.
pub(super) fn event_lines<B: AsRef<[u8]> + Send + 'static>(
    body: Body<B>,
    max: usize,
) -> impl Stream<Item = Result<Vec<u8>, ReadError>> {
    futures::stream::try_unfold(
        (body, Lines::new(), max),
        move |(mut body, mut lines, mut remaining)| async move {
            let mut line = Vec::new();
            if !lines.read(&mut body, &mut line, max).await? {
                return Ok(None);
            }
            if line.is_empty() {
                remaining = max;
            } else if !line.starts_with(b":") {
                remaining = remaining
                    .checked_sub(line.len() + 1)
                    .ok_or(ReadError::Limit)?;
            }
            line.push(b'\n');
            Ok(Some((line, (body, lines, remaining))))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::TryStreamExt;

    fn body(chunks: Vec<Vec<u8>>) -> Body<Vec<u8>> {
        Box::pin(futures::stream::iter(chunks.into_iter().map(Ok)))
    }

    #[tokio::test]
    async fn every_split_of_mixed_newlines_and_utf8_preserves_the_same_logical_lines() {
        let raw = ": hello\r\ndata: 猫\n\r\ndata: 🎉\r\rtail".as_bytes();
        for i in 0..=raw.len() {
            let mut input = body(vec![raw[..i].to_vec(), Vec::new(), raw[i..].to_vec()]);
            let mut lines = Lines::new();
            let mut line = Vec::new();
            for expected in [": hello", "data: 猫", "", "data: 🎉", ""] {
                assert!(lines
                    .read(&mut input, &mut line, expected.len())
                    .await
                    .unwrap());
                assert_eq!(line, expected.as_bytes(), "split at {i}");
                line.clear();
            }
            assert!(!lines.read(&mut input, &mut line, 4).await.unwrap());
            assert_eq!(line, b"tail");
        }
    }

    #[tokio::test]
    async fn bytewise_line_limit_stops_before_appending_excess_without_waiting_for_newline() {
        let input = futures::stream::iter("😀!".as_bytes().iter().map(|v| Ok(vec![*v])))
            .chain(futures::stream::pending());
        let mut input: Body<Vec<u8>> = Box::pin(input);
        let mut line = Vec::new();
        let mut split = Lines::new();
        assert!(matches!(
            futures::poll!(std::pin::pin!(split.read(&mut input, &mut line, 4))),
            std::task::Poll::Ready(Err(ReadError::Limit))
        ));
        assert_eq!(line, "😀".as_bytes());
    }

    #[tokio::test]
    async fn event_budget_resets_only_on_a_separator_and_does_not_treat_eof_as_a_stop() {
        let good = b"data:a\r\n:data:b\r\n\r\ndata:b\r\rdata:c";
        let complete = event_lines(body(good.chunks(1).map(<[u8]>::to_vec).collect()), 7)
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        assert_eq!(complete.concat(), b"data:a\n:data:b\n\ndata:b\n\n");
        let continued = b"data:a\ndata:b\n\n";
        let mut frames = Box::pin(event_lines(body(vec![continued.to_vec()]), 13));
        assert_eq!(frames.next().await.unwrap().unwrap(), b"data:a\n");
        assert!(matches!(frames.next().await, Some(Err(ReadError::Limit))));
        assert!(frames.next().await.is_none());
    }

    #[tokio::test]
    async fn dropping_a_partial_line_drops_the_body_and_never_reads_ahead() {
        let sentinel = std::sync::Arc::new(());
        let held = sentinel.clone();
        let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = reads.clone();
        let stream = futures::stream::iter([b"a\nb\nc".to_vec()])
            .map(move |buf| {
                let _keep = &held;
                observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(buf)
            })
            .chain(futures::stream::pending());
        let mut frames = Box::pin(event_lines(Box::pin(stream), 8));
        assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 0);
        for line in [b"a\n", b"b\n"] {
            assert_eq!(frames.next().await.unwrap().unwrap(), line);
        }
        assert!(futures::poll!(frames.next()).is_pending());
        assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 1);
        drop(frames);
        assert_eq!(std::sync::Arc::strong_count(&sentinel), 1);
    }
}
