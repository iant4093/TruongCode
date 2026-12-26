//! Opt-in direct Responses transport. Each request has an exclusive socket
//! and an unpredictable stream ID. The pool holds no prompts or reply text.
mod chain;
mod pool;
#[cfg(test)]
mod tests;

pub(super) use pool::Pool;

use super::{
    CompletionRequest, OpenAiCompatProvider, Protocol, ProviderError, ProviderStream,
    ResponseState, StreamChunk,
};
use crate::stream_limits::MAX_EVENT;
use futures::{SinkExt, StreamExt};
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

pub(super) const ENDPOINT: &str = "https://api.openai.com/v1/responses";

#[derive(PartialEq, Eq)]
pub(super) struct Key {
    session: Uuid,
    model: String,
}

/// Oversized requests retain the normal HTTP path. Measure serialized
/// bytes without first allocating a second copy of attachments.
fn fits(body: &Value) -> bool {
    struct Remaining(usize);
    impl std::io::Write for Remaining {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(buf.len())
                .ok_or(std::io::ErrorKind::WriteZero)?;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    // Reserve the small create envelope and a generated stream identifier.
    serde_json::to_writer(Remaining(MAX_EVENT - 256), body).is_ok()
}

pub(super) fn eligible(
    provider: &str,
    url: &str,
    request: &CompletionRequest,
    body: &Value,
) -> Option<Key> {
    let session = request.messages.first()?.session_id;
    if provider != "openai"
        || url != ENDPOINT
        || session.is_nil()
        || request.messages.iter().any(|row| row.session_id != session)
        || body.get("store") != Some(&Value::Bool(false))
        || body.get("previous_response_id").is_some()
        || body.get("background").is_some()
        || body.get("conversation").is_some()
        || body.get("input").is_none_or(|input| !input.is_array())
        || body["model"] != request.model_id
        || !fits(body)
    {
        return None;
    }
    Some(Key {
        session,
        model: request.model_id.clone(),
    })
}

fn failure(message: &str) -> ProviderError {
    ProviderError::Stream {
        message: message.into(),
    }
}

struct Turn {
    connection: Option<pool::Lease>,
    id: String,
    decoder: ResponseState,
    prefix: Option<chain::Prefix>,
    recovery: Option<Value>,
    delivery: std::time::Duration,
}

impl pool::Lease {
    async fn deliver(
        &mut self,
        mut body: Value,
        deadline: std::time::Duration,
    ) -> Result<String, ProviderError> {
        let id = Uuid::new_v4().to_string();
        let fields = body
            .as_object_mut()
            .ok_or_else(|| failure("Invalid Responses request."))?;
        fields.remove("stream");
        fields.insert("type".into(), "response.create".into());
        fields.insert("stream_id".into(), id.clone().into());
        let data = serde_json::to_string(&body)
            .map_err(|_| failure("Could not encode Responses request."))?;
        drop(body);
        let delivery = self.socket().send(Message::Text(data.into()));
        if !matches!(tokio::time::timeout(deadline, delivery).await, Ok(Ok(()))) {
            return Err(failure(
                "Responses connection interrupted during delivery. The request was not replayed.",
            ));
        }
        Ok(id)
    }

    pub(in crate::openai_compat) async fn start(
        mut self,
        client: &OpenAiCompatProvider,
        protocol: Protocol,
        mut body: Value,
    ) -> Result<ProviderStream, ProviderError> {
        let delivery = client
            .timeouts
            .headers
            .min(std::time::Duration::from_secs(30));
        let prefix = chain::Prefix::new(&body);
        let recovery = self
            .previous()
            .take()
            .and_then(|prior| prior.shorten(&mut body));
        let id = self.deliver(body, delivery).await?;
        let mut decoder = ResponseState::new(
            Box::pin(futures::stream::empty()),
            client.config.api_key.clone(),
        );
        decoder.configure(client, protocol);
        let turn = Turn {
            connection: Some(self),
            decoder,
            id,
            prefix,
            recovery,
            delivery,
        };
        let stream = futures::stream::unfold(turn, |mut turn| async move {
            let item = turn.next().await?;
            Some((item, turn))
        });
        Ok(client.timeouts.guard_stream(Box::pin(stream)))
    }
}

impl Turn {
    async fn next(&mut self) -> Option<Result<StreamChunk, ProviderError>> {
        loop {
            if let Some(item) = self.decoder.queue.pop_front() {
                if matches!(&item, Ok(StreamChunk::Done { .. })) {
                    if let Some(connection) = self.connection.take() {
                        connection.recycle();
                    }
                }
                return Some(item);
            }
            let connection = self.connection.as_mut()?;
            match connection.socket().next().await {
                Some(Ok(Message::Text(raw))) => {
                    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
                        self.connection.take();
                        return Some(Err(failure("Malformed Responses WebSocket event.")));
                    };
                    // Never dispatch a tool or expose data belonging to an
                    // older response after a socket was returned to the pool.
                    if value.get("stream_id").and_then(Value::as_str) != Some(self.id.as_str())
                        || value
                            .get("type")
                            .and_then(Value::as_str)
                            .is_none_or(str::is_empty)
                    {
                        self.connection.take();
                        return Some(Err(failure("Unexpected Responses WebSocket stream.")));
                    }
                    // Only an explicit missing-parent rejection as the
                    // first event can retry. Any other frame spends this
                    // one-use opportunity, even if no text was emitted.
                    if let Some(full) = self.recovery.take() {
                        if chain::missing_parent(&value) {
                            match connection.deliver(full, self.delivery).await {
                                Ok(id) => {
                                    self.id = id;
                                    continue;
                                }
                                Err(error) => {
                                    self.connection.take();
                                    return Some(Err(error));
                                }
                            }
                        }
                    }
                    self.decoder.decoded_event("", &value);
                    if matches!(self.decoder.queue.back(),Some(Ok(StreamChunk::Done{stop_reason})) if stop_reason=="tool_calls")
                    {
                        *connection.previous() = self
                            .prefix
                            .take()
                            .and_then(|prefix| prefix.completed(&value));
                    }
                    if self.decoder.terminal
                        && !matches!(
                            self.decoder.queue.back(),
                            Some(Ok(StreamChunk::Done { .. }))
                        )
                    {
                        self.connection.take();
                    }
                }
                // Tungstenite automatically handles incoming ping frames.
                // The outer timeout counts decoded progress, not keepalives.
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => {
                    self.connection.take();
                    return Some(Err(failure("Responses WebSocket closed before completion. The request was not replayed.")));
                }
            }
        }
    }
}
