//! Per-runtime controls for moving an already running tool call into the
//! background. A request belongs to one launch, never to a future command.

use opencode_core::agent::{AgentRunner, SteerError, SteerReceipt};
use opencode_core::{background_shells::ShellEntry, AgentEvent, ToolContext};
use std::collections::{hash_map::Entry, HashMap};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type Key = (Uuid, Uuid, String);
/// Manual transfers need a live caller to receive the result. A steer
/// already belongs to the runner and must not wait for shell completion.
pub(crate) enum Request {
    Manual(oneshot::Sender<()>),
    Steer,
}

impl Request {
    pub(crate) fn is_closed(&self) -> bool {
        matches!(self, Self::Manual(reply) if reply.is_closed())
    }

    pub(crate) fn is_steer(&self) -> bool {
        matches!(self, Self::Steer)
    }

    pub(crate) fn acknowledge(self) {
        if let Self::Manual(reply) = self {
            let _ = reply.send(());
        }
    }
}

struct Launch {
    requests: mpsc::Sender<Request>,
    cancel: CancellationToken,
    exited: CancellationToken,
    shell: Weak<ShellEntry>,
}

impl Launch {
    fn running(&self) -> bool {
        !self.cancel.is_cancelled()
            && !self.exited.is_cancelled()
            && self
                .shell
                .upgrade()
                .is_some_and(|shell| shell.kill_reason().is_none() && shell.completion().is_none())
    }
}

/// Shared by a runtime and its bash tool. The same provider call ID can be
/// reused across sessions, turns and runtime instances.
#[derive(Clone, Default)]
pub struct ForegroundShells {
    launches: Arc<Mutex<HashMap<Key, Launch>>>,
}

impl std::fmt::Debug for ForegroundShells {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForegroundShells").finish_non_exhaustive()
    }
}

impl ForegroundShells {
    /// Rebuild host controls after reconnecting to a particular session.
    /// Do not expose command text, output, process IDs or other sessions.
    pub fn running(&self, session_id: Uuid) -> Vec<(Uuid, String)> {
        let mut live: Vec<_> = self
            .launches
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|((session, _, _), launch)| *session == session_id && launch.running())
            .map(|((_, message, call), _)| (*message, call.clone()))
            .collect();
        live.sort_unstable();
        live
    }

    /// True only while the tool owns a live, transferable shell.
    pub fn is_running(&self, session_id: Uuid, message_id: Uuid, call_id: &str) -> bool {
        self.launches
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&(session_id, message_id, call_id.to_owned()))
            .is_some_and(Launch::running)
    }

    /// Admit an explicit user steer and release only that turn's blocking
    /// shell waits. The host verifies primary ownership before calling this.
    ///
    /// Keep registration locked across synchronous admission. A rejection
    /// sends nothing and a command started in response to the new message
    /// cannot accidentally inherit this request. Each launch still checks
    /// cancellation, exit and capacity at the point of transfer.
    pub fn steer_parent(
        &self,
        runner: &AgentRunner,
        prompt: &str,
    ) -> Result<SteerReceipt, SteerError> {
        let launches = self.launches.lock().unwrap_or_else(|p| p.into_inner());
        let receipt = runner.steer(prompt)?;
        if runner.mode().is_read_only() || runner.is_cancelled() {
            return Ok(receipt);
        }
        for ((session, _, _), launch) in launches.iter() {
            if *session == receipt.session_id
                && launch.running()
                && launch.shell.upgrade().is_some_and(|shell| {
                    shell.session_id() == *session
                        && shell.workspace_root() == runner.config().workspace_root
                })
            {
                let _ = launch.requests.try_send(Request::Steer);
            }
        }
        Ok(receipt)
    }

    /// Request a handoff for each distinct running call in this snapshot.
    /// Count only transfers the supervising tools have actually committed.
    pub async fn handoff(&self, session_id: Uuid, message_id: Uuid, call_ids: &[String]) -> usize {
        let pending = {
            let launches = self.launches.lock().unwrap_or_else(|p| p.into_inner());
            let mut pending = Vec::new();
            for ((session, message, call), launch) in launches.iter() {
                if *session == session_id
                    && *message == message_id
                    && call_ids.contains(call)
                    && launch.running()
                {
                    let (reply, ack) = oneshot::channel();
                    if launch.requests.try_send(Request::Manual(reply)).is_ok() {
                        pending.push(ack);
                    }
                }
            }
            pending
        };
        let mut moved = 0;
        for ack in pending {
            if ack.await.is_ok() {
                moved += 1;
            }
        }
        moved
    }

    pub(crate) fn register(
        &self,
        ctx: &ToolContext,
        shell: &Arc<ShellEntry>,
        exited: &CancellationToken,
    ) -> Option<Ticket> {
        let key = (ctx.session_id, ctx.message_id, ctx.call_id.clone());
        let (requests, receiver) = mpsc::channel(1);
        let launch = Launch {
            requests,
            cancel: ctx.cancel.clone(),
            exited: exited.clone(),
            shell: Arc::downgrade(shell),
        };
        let mut launches = self.launches.lock().unwrap_or_else(|p| p.into_inner());
        let Entry::Vacant(slot) = launches.entry(key.clone()) else {
            return None;
        };
        if !launch.running() {
            return None;
        }
        slot.insert(launch);
        drop(launches);
        let ticket = Ticket {
            owner: self.clone(),
            key,
            receiver,
        };
        ctx.events.publish(AgentEvent::ToolCallProgress {
            session_id: ctx.session_id,
            call_id: ctx.call_id.clone(),
            delta: "Running in foreground".into(),
        });
        Some(ticket)
    }
}

/// Dropping the tool (including on cancellation) closes all pending replies.
/// The next launch with the same key gets an entirely new channel.
pub(crate) struct Ticket {
    owner: ForegroundShells,
    key: Key,
    receiver: mpsc::Receiver<Request>,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.owner
            .launches
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.key);
    }
}

pub(crate) async fn request(ticket: &mut Option<Ticket>) -> Request {
    if let Some(ticket) = ticket {
        if let Some(reply) = ticket.receiver.recv().await {
            return reply;
        }
    }
    std::future::pending().await
}
