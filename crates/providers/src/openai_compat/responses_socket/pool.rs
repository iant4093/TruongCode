//! Only a successful terminal event can return a connection. An abandoned
//! stream owns its socket, so cancellation and timeouts close it on drop.
use super::{Key, ProviderError, MAX_EVENT};
use crate::timeout::{response_retry_after, ProviderTimeouts};
use futures::{FutureExt, StreamExt};
use reqwest::{header, Client, StatusCode, Upgraded};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::Instant,
};
use tokio_tungstenite::{
    tungstenite::{
        handshake::{client::generate_key, derive_accept_key},
        protocol::{Role, WebSocketConfig},
    },
    WebSocketStream,
};

const CAP: usize = 4;
const IDLE: Duration = Duration::from_secs(45);
const MAX_AGE: Duration = Duration::from_secs(55 * 60);
const BACKOFF: Duration = Duration::from_secs(60);
const CONNECT: Duration = Duration::from_secs(8);

type Socket = WebSocketStream<Upgraded>;
struct Connection {
    previous: Option<super::chain::Previous>,
    socket: Socket,
    key: Key,
    _slot: OwnedSemaphorePermit,
    opened: Instant,
    expires: Instant,
}

#[derive(Default)]
struct Cache {
    idle: VecDeque<Connection>,
    disabled_until: Option<Instant>,
    expiring: bool,
}

impl Cache {
    fn prune(&mut self, now: Instant) {
        self.idle.retain(|connection| {
            connection.expires > now && now.duration_since(connection.opened) < MAX_AGE
        });
    }
}

pub(in crate::openai_compat) struct Pool {
    client: Client,
    slots: Arc<Semaphore>,
    cache: Arc<Mutex<Cache>>,
}

pub(in crate::openai_compat) struct Lease {
    connection: Connection,
    cache: Weak<Mutex<Cache>>,
}

impl Pool {
    pub(in crate::openai_compat) fn new(client: Client) -> Self {
        Self {
            client,
            slots: Arc::new(Semaphore::new(CAP)),
            cache: Arc::default(),
        }
    }

    fn take_idle(&self, key: &Key) -> Option<Connection> {
        let mut cache = self.cache.lock().ok()?;
        cache.prune(Instant::now());
        let i = cache.idle.iter().rposition(|c| c.key == *key)?;
        cache.idle.remove(i)
    }

    fn slot(&self) -> Option<OwnedSemaphorePermit> {
        let mut cache = self.cache.lock().ok()?;
        if cache
            .disabled_until
            .is_some_and(|until| until > Instant::now())
        {
            return None;
        }
        if self.slots.available_permits() == 0 {
            cache.idle.pop_front();
        }
        self.slots.clone().try_acquire_owned().ok()
    }

    pub(in crate::openai_compat) async fn acquire(
        &self,
        key: Key,
        url: &str,
        token: &str,
        timeouts: ProviderTimeouts,
    ) -> Result<Option<Lease>, ProviderError> {
        let cache = Arc::downgrade(&self.cache);
        if let Some(mut connection) = self.take_idle(&key) {
            // No response should be queued between turns. A close, error or
            // unsolicited frame retires the idle socket before any write.
            if connection.socket.next().now_or_never().is_none() {
                return Ok(Some(Lease { connection, cache }));
            }
        }
        let Some(slot) = self.slot() else {
            return Ok(None);
        };
        let attempt =
            tokio::time::timeout(timeouts.headers.min(CONNECT), self.upgrade(url, token)).await;
        let socket = match attempt {
            Ok(Ok(Some(socket))) => socket,
            Ok(Err(error)) => return Err(error),
            // No request body or prompt was included in the upgrade. A
            // blocked or unsupported upgrade can still use ordinary SSE.
            _ => {
                if let Ok(mut state) = self.cache.lock() {
                    state.disabled_until = Some(Instant::now() + BACKOFF);
                }
                return Ok(None);
            }
        };
        let opened = Instant::now();
        Ok(Some(Lease {
            connection: Connection {
                previous: None,
                socket,
                key,
                opened,
                expires: opened + IDLE,
                _slot: slot,
            },
            cache,
        }))
    }

    async fn upgrade(&self, url: &str, token: &str) -> Result<Option<Socket>, ProviderError> {
        let nonce = generate_key();
        let Ok(response) = self
            .client
            .get(url)
            .bearer_auth(token)
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_VERSION, "13")
            .header(header::SEC_WEBSOCKET_KEY, &nonce)
            .send()
            .await
        else {
            return Ok(None);
        };
        let status = response.status();
        if status != StatusCode::SWITCHING_PROTOCOLS {
            if status.is_redirection() || matches!(status.as_u16(), 401 | 403 | 407 | 429) {
                return Err(ProviderError::Http {
                    status: status.as_u16(),
                    retry_after: response_retry_after(response.headers()),
                    message: "Responses WebSocket upgrade refused.".into(),
                });
            }
            return Ok(None);
        }
        let headers = response.headers();
        let exact = |key: header::HeaderName, expected: &str| {
            let mut entries = headers.get_all(key).iter();
            entries
                .next()
                .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(expected.as_bytes()))
                && entries.next().is_none()
        };
        let accepts = headers.get_all(header::SEC_WEBSOCKET_ACCEPT);
        let mut entries = accepts.iter();
        if !exact(header::CONNECTION, "upgrade")
            || !exact(header::UPGRADE, "websocket")
            || entries.next().is_none_or(|actual| {
                actual.as_bytes() != derive_accept_key(nonce.as_bytes()).as_bytes()
            })
            || entries.next().is_some()
            || headers.contains_key(header::SEC_WEBSOCKET_EXTENSIONS)
            || headers.contains_key(header::SEC_WEBSOCKET_PROTOCOL)
        {
            return Ok(None);
        }
        let Ok(socket) = response.upgrade().await else {
            return Ok(None);
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_EVENT))
            .max_frame_size(Some(MAX_EVENT));
        Ok(Some(
            WebSocketStream::from_raw_socket(socket, Role::Client, Some(config)).await,
        ))
    }
}

impl Lease {
    pub(super) fn previous(&mut self) -> &mut Option<super::chain::Previous> {
        &mut self.connection.previous
    }

    pub(super) fn socket(&mut self) -> &mut Socket {
        &mut self.connection.socket
    }

    pub(super) fn recycle(mut self) {
        let Some(cache) = self.cache.upgrade() else {
            return;
        };
        let Ok(mut state) = cache.lock() else {
            return;
        };
        let now = Instant::now();
        state.prune(now);
        self.connection.expires = (now + IDLE).min(self.connection.opened + MAX_AGE);
        if self.connection.expires <= now {
            return;
        }
        state.idle.retain(|c| c.key != self.connection.key);
        state.idle.push_back(self.connection);
        if !state.expiring {
            state.expiring = true;
            tokio::spawn(expire(self.cache));
        }
    }
}

// One bounded timer per pool. It never retains the provider, chats or
// credentials, and does not do any network work in the background.
async fn expire(weak: Weak<Mutex<Cache>>) {
    loop {
        let deadline = {
            let Some(cache) = weak.upgrade() else {
                return;
            };
            let Ok(mut state) = cache.lock() else {
                return;
            };
            state.prune(Instant::now());
            let Some(until) = state.idle.iter().map(|c| c.expires).min() else {
                state.expiring = false;
                return;
            };
            until
        };
        tokio::time::sleep_until(deadline).await;
    }
}
