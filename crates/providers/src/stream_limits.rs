//! Bounded lines for both SSE transports. A byte stream is not a sequence of
//! events. In particular a peer can keep one line open over many HTTP chunks.
//! Only the current line and the unread part of one chunk have to be retained.
//! No deadline or wire-byte cap on an otherwise healthy, long generation.

use futures::{Stream, StreamExt};
use opencode_core::{ProviderStream, StreamChunk};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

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

/// An HTTP/1.1 connection cannot return to the client's pool until the
/// response body ends. A final SSE frame often precedes the zero chunk.
/// HTTP/2 can close a single stream without losing the connection.
pub(super) fn reusable(response: &reqwest::Response) -> bool {
    use reqwest::header::{CONNECTION, CONTENT_LENGTH, TRANSFER_ENCODING};
    let headers = response.headers();
    response.version() == reqwest::Version::HTTP_11
        && (headers.contains_key(TRANSFER_ENCODING) || headers.contains_key(CONTENT_LENGTH))
        && headers.get_all(CONNECTION).iter().all(|value| {
            value.to_str().is_ok_and(|line| {
                !line
                    .split(',')
                    .any(|item| item.trim().eq_ignore_ascii_case("close"))
            })
        })
}

const TAIL_LIMIT: usize = 64 * 1024;
const TAIL_TIMEOUT: Duration = Duration::from_secs(1);
static TAIL_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);

struct ResponseBody<B: AsRef<[u8]> + Send + 'static> {
    raw: Option<Body<B>>,
    complete: Arc<AtomicBool>,
}

impl<B: AsRef<[u8]> + Send + 'static> Stream for ResponseBody<B> {
    type Item = Result<B, reqwest::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let Some(body) = &mut self.raw else {
            return Poll::Ready(None);
        };
        let poll = body.poll_next_unpin(cx);
        if matches!(poll, Poll::Ready(None | Some(Err(_)))) {
            self.raw = None;
        }
        poll
    }
}

impl<B: AsRef<[u8]> + Send + 'static> Drop for ResponseBody<B> {
    fn drop(&mut self) {
        if !self.complete.load(Ordering::Acquire) {
            return;
        }
        let (Some(mut raw), Ok(permit), Ok(runtime)) = (
            self.raw.take(),
            TAIL_SLOTS.try_acquire(),
            tokio::runtime::Handle::try_current(),
        ) else {
            return;
        };
        let deadline = tokio::time::Instant::now() + TAIL_TIMEOUT;
        runtime.spawn(async move {
            let _permit = permit;
            let _ = tokio::time::timeout_at(deadline, async {
                let mut left = TAIL_LIMIT;
                while left != 0 {
                    tokio::task::consume_budget().await;
                    let Some(Ok(chunk)) = raw.next().await else {
                        break;
                    };
                    left = left.saturating_sub(chunk.as_ref().len().max(1));
                }
            })
            .await;
        });
    }
}

/// No detached work until the parser emits a validated Done. Release the
/// parser immediately at that point, even if the caller holds its stream.
/// Only the unread transport may outlive it, never the decoder, credentials
/// or tool state. Cancellation and decoding failures still drop the body.
pub(super) fn decode_sse<B: AsRef<[u8]> + Send + 'static>(
    can_reuse: bool,
    raw: Body<B>,
    decode: impl FnOnce(Body<B>) -> ProviderStream,
) -> ProviderStream {
    if !can_reuse {
        return decode(raw);
    }
    let complete = Arc::new(AtomicBool::new(false));
    let mut stream = Some(decode(Box::pin(ResponseBody {
        raw: Some(raw),
        complete: complete.clone(),
    })));
    Box::pin(futures::stream::poll_fn(move |cx| {
        let Some(parser) = &mut stream else {
            return Poll::Ready(None);
        };
        let poll = parser.poll_next_unpin(cx);
        match &poll {
            Poll::Ready(Some(Ok(StreamChunk::Done { .. }))) => {
                complete.store(true, Ordering::Release);
                stream = None;
            }
            Poll::Ready(None | Some(Err(_))) => stream = None,
            _ => {}
        }
        poll
    }))
}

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

    fn probe(
        can_reuse: bool,
        done: bool,
        tail: Option<usize>,
    ) -> (ProviderStream, tokio::sync::mpsc::UnboundedReceiver<()>) {
        let (signal, receiver) = tokio::sync::mpsc::unbounded_channel();
        let raw = futures::stream::once(async { Ok(vec![1]) }).chain(futures::stream::poll_fn(
            move |_| {
                signal.send(()).unwrap();
                match tail {
                    Some(n) => Poll::Ready(Some(Ok(vec![0; n]))),
                    None => Poll::Pending,
                }
            },
        ));
        (
            decode_sse(can_reuse, Box::pin(raw), move |body| {
                Box::pin(body.map(move |_| {
                    if done {
                        Ok(StreamChunk::Done {
                            stop_reason: "stop".to_owned(),
                        })
                    } else {
                        Err(opencode_core::ProviderError::Decode {
                            message: "truncated".to_owned(),
                        })
                    }
                }))
            }),
            receiver,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn raw_tail_has_both_a_byte_cap_and_a_deadline_without_delaying_done() {
        for (size, count) in [(1024, 64), (32768, 2), (TAIL_LIMIT + 1, 1)] {
            let (mut response, mut polls) = probe(true, true, Some(size));
            assert!(matches!(
                response.next().await,
                Some(Ok(StreamChunk::Done { .. }))
            ));
            assert!(response.next().await.is_none());
            let mut total = 0;
            while polls.recv().await.is_some() {
                total += 1;
            }
            assert_eq!(total, count);
        }
        let (mut response, mut polls) = probe(true, true, None);
        assert!(matches!(
            response.next().await,
            Some(Ok(StreamChunk::Done { .. }))
        ));
        // The user may still own the stream without requesting one more item.
        assert_eq!(polls.recv().await, Some(()));
        assert!(!polls.is_closed());
        tokio::time::advance(TAIL_TIMEOUT + Duration::from_millis(1)).await;
        while polls.recv().await.is_some() {}
        assert!(response.next().await.is_none());
    }

    #[tokio::test]
    async fn incomplete_or_nonreusable_streams_never_poll_a_tail() {
        for (can_reuse, done) in [(true, false), (false, true), (false, false)] {
            let (mut response, mut polls) = probe(can_reuse, done, None);
            assert_eq!(response.next().await.unwrap().is_ok(), done);
            drop(response);
            assert!(polls.is_closed());
            assert_eq!(polls.recv().await, None);
        }
        let (response, mut polls) = probe(true, true, None);
        drop(response);
        assert!(polls.is_closed());
        assert_eq!(polls.recv().await, None);
    }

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
