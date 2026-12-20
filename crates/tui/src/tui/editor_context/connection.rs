//! Optional local editor client. Use a preconnected IPv4 loopback socket,
//! never a URL or headers supplied by a workspace. Only two protocol messages
//! leave this client, neither carries application, file or session data.
use std::{net::Ipv4Addr, time::Duration};

use futures::{SinkExt, StreamExt};
use serde_json::json;
use tokio::{
    net::TcpStream,
    sync::watch,
    task::JoinHandle,
    time::{sleep, sleep_until, timeout, Instant},
};
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
    WebSocketStream,
};

use super::{decode, Incoming, Protocol};

const MAX_BYTES: usize = 256 * 1024;
const STARTUP: Duration = Duration::from_secs(4);

fn parse_port(s: &str) -> Option<u16> {
    if s.len() > 5 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u16>().ok().filter(|&port| port != 0)
}

pub(in crate::tui) fn launch_port() -> Option<u16> {
    [
        "TRUONGCODE_EDITOR_SSE_PORT",
        "OPENCODE_EDITOR_SSE_PORT",
        "CLAUDE_CODE_SSE_PORT",
    ]
    .into_iter()
    .find_map(std::env::var_os)?
    .to_str()
    .and_then(parse_port)
}

pub(in crate::tui) struct Client {
    rx: watch::Receiver<Option<Incoming>>,
    task: JoinHandle<()>,
    next_update: Instant,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Client {
    pub(in crate::tui) fn start(port: u16) -> Self {
        let (tx, rx) = watch::channel(None);
        let task = tokio::spawn(async move {
            let mut retry = 1;
            loop {
                if let Ok(Some(mut stream)) = timeout(STARTUP, connect(port)).await {
                    retry = 1;
                    while let Some(Ok(message)) = stream.next().await {
                        match message {
                            Message::Text(text) => {
                                if let Protocol::Context(next) = decode(&text) {
                                    tx.send_if_modified(|current| {
                                        if *current == next {
                                            return false;
                                        }
                                        *current = next;
                                        true
                                    });
                                }
                            }
                            Message::Ping(_) => {
                                if !matches!(timeout(STARTUP, stream.flush()).await, Ok(Ok(()))) {
                                    break;
                                }
                            }
                            Message::Pong(_) => {}
                            _ => break,
                        }
                        // Let a fast editor coalesce updates into the watch slot
                        // without starving input or creating a backlog.
                        tokio::task::yield_now().await;
                    }
                }
                tx.send_if_modified(|selection| selection.take().is_some());
                sleep(Duration::from_secs(retry)).await;
                retry = (retry * 2).min(30);
            }
        });
        Self {
            rx,
            task,
            next_update: Instant::now(),
        }
    }

    pub(in crate::tui) async fn next(client: &mut Option<Self>) -> Option<Incoming> {
        let Some(client) = client else {
            return std::future::pending().await;
        };
        // Throttle transcript redraws during drags. Delay before changed()
        // so cancellation by another input cannot consume an unseen value.
        if client.next_update > Instant::now() {
            sleep_until(client.next_update).await;
        }
        if client.rx.changed().await.is_err() {
            return std::future::pending().await;
        }
        client.next_update = Instant::now() + Duration::from_millis(90);
        client.rx.borrow_and_update().clone()
    }
}

async fn connect(port: u16) -> Option<WebSocketStream<TcpStream>> {
    let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.ok()?;
    let limits = WebSocketConfig::default()
        .read_buffer_size(8192)
        .write_buffer_size(1024)
        .max_write_buffer_size(32 * 1024)
        .max_frame_size(Some(MAX_BYTES))
        .max_message_size(Some(MAX_BYTES));
    let (mut ws, _) =
        client_async_with_config(format!("ws://127.0.0.1:{port}/"), socket, Some(limits))
            .await
            .ok()?;
    let init = json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{
        "protocolVersion":"2025-11-25","capabilities":{},
        "clientInfo":{"name":"truongcode","version":env!("CARGO_PKG_VERSION")}
    }});
    ws.send(Message::text(init.to_string())).await.ok()?;
    loop {
        match ws.next().await?.ok()? {
            Message::Text(text) if matches!(decode(&text), Protocol::Ready) => break,
            Message::Ping(_) => ws.flush().await.ok()?,
            Message::Pong(_) => {}
            _ => return None,
        }
    }
    let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    ws.send(Message::text(ready.to_string())).await.ok()?;
    Some(ws)
}

#[cfg(test)]
mod tests;
