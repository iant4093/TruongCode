//! `AgentEvent` bridge from the in-process runtime event bus to the desktop
//! frontend.
//!
//! The host subscribes to [`opencode_core::EventBus`] with
//! [`opencode_core::EventBus::subscribe`] and spawns [`spawn_event_bridge`]
//! once per runtime. Every event is forwarded synchronously through an
//! [`EventSink`]: production wires [`TauriEventSink`], which emits the Tauri
//! event [`AGENT_EVENT_NAME`] (`"agent-event"`) with the serialized
//! [`AgentEvent`] payload. Nothing is buffered in JavaScript and no HTTP
//! sidecar is involved.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use opencode_core::event::AgentEvent;
use opencode_core::permission::PermissionRequest;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;

/// Tauri event name for every forwarded [`AgentEvent`].
pub const AGENT_EVENT_NAME: &str = "agent-event";

/// Destination for runtime events.
///
/// Production uses [`TauriEventSink`]; tests record events in memory so the
/// bridge can be asserted without a webview.
pub trait EventSink: Send + Sync {
    /// Forward one event (synchronous and non-blocking).
    fn emit(&self, event: &AgentEvent);

    /// Invalidate a session-specific projection after a direct local write.
    fn refresh_session(&self, _id: uuid::Uuid) {}
}

/// [`EventSink`] that emits each event as the `"agent-event"` Tauri event.
///
/// Generic over the Tauri runtime (defaulting to the real `Wry` runtime) so
/// the mock runtime can exercise the same emitter path in tests.
pub struct TauriEventSink<R: tauri::Runtime = tauri::Wry> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> TauriEventSink<R> {
    /// Create a sink bound to the running Tauri application handle.
    pub fn new(app: tauri::AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> EventSink for TauriEventSink<R> {
    fn refresh_session(&self, id: uuid::Uuid) {
        crate::chat_window::refresh(&self.app, id);
    }
    fn emit(&self, event: &AgentEvent) {
        use tauri::Emitter;
        crate::diagnostics_capture::support::observe(&self.app, event);
        crate::chat_window::observe(&self.app, event);
        if let Err(error) = self.app.emit_filter(
            AGENT_EVENT_NAME,
            event,
            crate::settings_window::workbench_target,
        ) {
            tracing::warn!(
                %error,
                event = AGENT_EVENT_NAME,
                "failed to emit a runtime event to the desktop frontend"
            );
        }
    }
}

/// Shared list of permission prompts currently awaiting an answer.
///
/// Populated from the live event stream (T14): the desktop modal and the
/// remote HTTP API both answer the same engine request through
/// [`crate::AppRuntime::reply_permission`], and the resolved event removes it.
pub type PendingPermissions = Arc<Mutex<Vec<PermissionRequest>>>;

/// Event sink wrapper that records pending permission prompts before
/// forwarding every event to the real sink (the Tauri webview or test sink).
///
/// The desktop frontend's own pending queue is unchanged; this is an
/// additional host-side record used only by the opt-in remote control server.
pub struct PermissionCaptureSink {
    inner: Arc<dyn EventSink>,
    pending: PendingPermissions,
}

impl PermissionCaptureSink {
    pub fn new(inner: Arc<dyn EventSink>, pending: PendingPermissions) -> Self {
        Self { inner, pending }
    }
}

impl EventSink for PermissionCaptureSink {
    fn refresh_session(&self, id: uuid::Uuid) {
        self.inner.refresh_session(id);
    }
    fn emit(&self, event: &AgentEvent) {
        match event {
            AgentEvent::PermissionRequested { request } => {
                if let Ok(mut pending) = self.pending.lock() {
                    if !pending.iter().any(|entry| entry.id == request.id) {
                        pending.push(request.clone());
                    }
                }
            }
            AgentEvent::PermissionResolved { request_id, .. } => {
                if let Ok(mut pending) = self.pending.lock() {
                    pending.retain(|entry| entry.id != *request_id);
                }
            }
            _ => {}
        }
        self.inner.emit(event);
    }
}

/// Handle to the running bridge task for one runtime.
///
/// Dropping the handle does not stop the bridge; call [`BridgeHandle::stop`]
/// (or shut the runtime down through [`crate::AppRuntime::shutdown`]).
pub struct BridgeHandle {
    task: JoinHandle<()>,
    control: mpsc::Sender<BridgeControl>,
    finish: Arc<FinishGate>,
}

/// A turn has its own bridge. Only its owning session must wait for the
/// desktop task to finish bookkeeping. Nested workers may finish earlier.
#[derive(Default)]
struct FinishGate {
    pending: Mutex<Option<(uuid::Uuid, oneshot::Receiver<()>)>>,
}

impl FinishGate {
    async fn forward(&self, sink: &dyn EventSink, event: AgentEvent) {
        if let AgentEvent::TurnFinished { session_id, .. } = &event {
            let pending = self
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take_if(|(owner, _)| owner == session_id);
            // Drop the lock before awaiting. A cancelled task also drops
            // its sender, so shutdown can still flush the bridge.
            if let Some((_, release)) = pending {
                let _ = release.await;
            }
        }
        sink.emit(&event);
    }
}

/// Control messages for the bridge task (T64: deterministic flush before stop).
enum BridgeControl {
    /// Forward every event already queued in the broadcast channel, then ack.
    Flush(oneshot::Sender<()>),
}

impl BridgeHandle {
    /// Register before the runner starts. Drop the sender after removing
    /// the running-session reservation so a follow-up can start immediately.
    pub(crate) fn defer_finish(&self, owner: uuid::Uuid) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        *self
            .finish
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((owner, rx));
        tx
    }

    /// Flush events already published into the broadcast channel, then abort
    /// the bridge task and wait until it is gone.
    ///
    /// T64 retires a background turn's runtime as soon as the turn task exits.
    /// `TurnFinished` (and the last deltas/tool events) are published just
    /// before that, but the bridge task may not have forwarded them yet; the
    /// flush makes sure they still reach the frontend before the bridge dies.
    /// The flush is bounded so a stuck sink can never hang retirement.
    pub async fn stop(self) {
        let (ack_tx, ack_rx) = oneshot::channel();
        if self
            .control
            .send(BridgeControl::Flush(ack_tx))
            .await
            .is_ok()
        {
            let _ = tokio::time::timeout(Duration::from_millis(750), ack_rx).await;
        }
        self.task.abort();
        let _ = self.task.await;
    }
}

/// Spawn the task that drains `receiver` and forwards every event to `sink`.
///
/// Obtain `receiver` with [`opencode_core::EventBus::subscribe`] **before**
/// any event that must not be missed (for example before creating a session).
/// The broadcast channel buffers events for the receiver, so events published
/// between `subscribe` and the first poll of this task are forwarded in order
/// rather than lost.
pub fn spawn_event_bridge(
    mut receiver: broadcast::Receiver<AgentEvent>,
    sink: Arc<dyn EventSink>,
) -> BridgeHandle {
    let (control_tx, mut control_rx) = mpsc::channel::<BridgeControl>(1);
    let finish = Arc::new(FinishGate::default());
    let gate = Arc::clone(&finish);
    let task = tokio::spawn(async move {
        let mut control_open = true;
        loop {
            tokio::select! {
                biased;
                control = control_rx.recv(), if control_open => {
                    match control {
                        Some(BridgeControl::Flush(ack)) => {
                            // Drain everything already published (including events
                            // that arrived while the control message was processed).
                            loop {
                                match receiver.try_recv() {
                                    Ok(event) => gate.forward(sink.as_ref(), event).await,
                                    Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                                        tracing::warn!(
                                            skipped,
                                            "agent event stream lagged; some events were dropped"
                                        );
                                    }
                                    Err(
                                        broadcast::error::TryRecvError::Empty
                                        | broadcast::error::TryRecvError::Closed,
                                    ) => break,
                                }
                            }
                            let _ = ack.send(());
                        }
                        None => control_open = false,
                    }
                }
                message = receiver.recv() => {
                    match message {
                        Ok(event) => gate.forward(sink.as_ref(), event).await,
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            tracing::warn!(
                                skipped,
                                "agent event stream lagged; some events were dropped"
                            );
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });
    BridgeHandle {
        task,
        control: control_tx,
        finish,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use opencode_core::event::{AgentEvent, EventBus, TurnStopReason};
    use uuid::Uuid;

    use super::test_support::{wait_for_event, RecordingSink};
    use super::{spawn_event_bridge, EventSink};

    #[tokio::test]
    async fn owning_finish_waits_for_cleanup_without_delaying_workers_or_reordering_titles() {
        let bus = EventBus::new(16);
        let sink = Arc::new(RecordingSink::new());
        let bridge = spawn_event_bridge(bus.subscribe(), sink.clone());
        let owner = Uuid::new_v4();
        let release = bridge.defer_finish(owner);
        let finished = |session_id| AgentEvent::TurnFinished {
            session_id,
            steps: 1,
            reason: TurnStopReason::Completed,
        };
        let child = finished(Uuid::new_v4());
        let parent = finished(owner);
        let title = AgentEvent::SessionUpdated {
            session_id: owner,
            title: Some("Reviewed".into()),
            updated_at: 1,
        };
        for event in [&child, &parent, &title] {
            assert_eq!(bus.publish(event.clone()), 1);
        }
        // Observe the bridge taking the owner's event, with no sleeps or
        // assumption about how quickly the runner or the bridge gets polled.
        tokio::time::timeout(Duration::from_secs(5), async {
            while bridge.finish.pending.lock().unwrap().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("bridge reached owner finish");
        assert_eq!(sink.events(), vec![child.clone()]);
        drop(release);
        bridge.stop().await;
        assert_eq!(sink.events(), vec![child, parent, title]);
    }

    #[tokio::test]
    async fn finish_released_before_publish_is_still_delivered_on_flush() {
        let bus = EventBus::new(16);
        let sink = Arc::new(RecordingSink::new());
        let bridge = spawn_event_bridge(bus.subscribe(), sink.clone());
        let session_id = Uuid::new_v4();
        drop(bridge.defer_finish(session_id));
        let event = AgentEvent::TurnFinished {
            session_id,
            steps: 1,
            reason: TurnStopReason::Cancelled,
        };
        assert_eq!(bus.publish(event.clone()), 1);
        bridge.stop().await;
        assert_eq!(sink.events(), vec![event]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bridge_forwards_every_event_in_order() {
        let bus = EventBus::new(16);
        let receiver = bus.subscribe();
        let sink = Arc::new(RecordingSink::new());
        let event_sink: Arc<dyn EventSink> = sink.clone();
        let bridge = spawn_event_bridge(receiver, event_sink);

        let session_id = Uuid::new_v4();
        let updated = AgentEvent::SessionUpdated {
            session_id,
            title: Some("Bridge test".to_owned()),
            updated_at: 42,
        };
        let finished = AgentEvent::TurnFinished {
            session_id,
            steps: 1,
            reason: TurnStopReason::Completed,
        };
        assert_eq!(bus.publish(updated.clone()), 1);
        assert_eq!(bus.publish(finished.clone()), 1);

        let seen = wait_for_event(
            &sink,
            |event| matches!(event, AgentEvent::TurnFinished { .. }),
            Duration::from_secs(5),
        )
        .await
        .expect("turn_finished forwarded");
        assert_eq!(seen, finished);
        assert_eq!(sink.events(), vec![updated, finished]);

        bridge.stop().await;
    }

    /// T64: retiring a background runtime right after its turn finished must
    /// still deliver the final events (`TurnFinished`) that were published just
    /// before `stop`; the bridge flushes queued events before aborting.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_flushes_events_published_just_before_it() {
        let bus = EventBus::new(32);
        let receiver = bus.subscribe();
        let sink = Arc::new(RecordingSink::new());
        let event_sink: Arc<dyn EventSink> = sink.clone();
        let bridge = spawn_event_bridge(receiver, event_sink);

        let session_id = Uuid::new_v4();
        let mut expected = Vec::new();
        for index in 0..8u32 {
            let event = AgentEvent::TextDelta {
                session_id,
                message_id: Uuid::new_v4(),
                delta: format!("chunk {index}"),
            };
            bus.publish(event.clone());
            expected.push(event);
        }
        let finished = AgentEvent::TurnFinished {
            session_id,
            steps: 1,
            reason: TurnStopReason::Completed,
        };
        bus.publish(finished.clone());
        expected.push(finished);

        bridge.stop().await;
        assert_eq!(sink.events(), expected);
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! In-memory sink and polling helpers shared by the bridge and runtime tests.

    use std::sync::Mutex;
    use std::time::Duration;

    use opencode_core::event::AgentEvent;
    use tokio::time::Instant;

    use super::{EventSink, AGENT_EVENT_NAME};

    /// [`EventSink`] that records every forwarded event in arrival order.
    #[derive(Default)]
    pub(crate) struct RecordingSink {
        events: Mutex<Vec<AgentEvent>>,
    }

    impl RecordingSink {
        /// Create an empty recording sink.
        pub(crate) fn new() -> Self {
            Self::default()
        }

        /// Snapshot of the events recorded so far.
        pub(crate) fn events(&self) -> Vec<AgentEvent> {
            match self.events.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }
    }

    impl EventSink for RecordingSink {
        fn emit(&self, event: &AgentEvent) {
            match self.events.lock() {
                Ok(mut guard) => guard.push(event.clone()),
                Err(poisoned) => poisoned.into_inner().push(event.clone()),
            }
        }
    }

    /// The Tauri event name is part of the frontend contract.
    #[test]
    fn tauri_event_name_is_agent_event() {
        assert_eq!(AGENT_EVENT_NAME, "agent-event");
    }

    /// Poll the recording sink until an event matching `predicate` arrives.
    pub(crate) async fn wait_for_event(
        sink: &RecordingSink,
        predicate: impl Fn(&AgentEvent) -> bool,
        timeout: Duration,
    ) -> Option<AgentEvent> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(event) = sink.events().into_iter().find(|event| predicate(event)) {
                return Some(event);
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

#[cfg(test)]
mod capture_tests {
    use std::sync::{Arc, Mutex};

    use opencode_core::event::AgentEvent;
    use opencode_core::permission::{PermissionAction, PermissionDecision, PermissionRequest};
    use uuid::Uuid;

    use super::{EventSink, PermissionCaptureSink};
    use crate::bridge::test_support::RecordingSink;

    #[tokio::test]
    async fn capture_sink_tracks_requested_and_resolved_permissions() {
        let inner = Arc::new(RecordingSink::new());
        let pending = Arc::new(Mutex::new(Vec::new()));
        let sink = PermissionCaptureSink::new(inner.clone(), Arc::clone(&pending));
        let id = Uuid::new_v4();
        let session_id = Uuid::new_v4();
        let request = PermissionRequest {
            id,
            session_id,
            action: PermissionAction::Edit,
            target: "src/main.rs".to_owned(),
            description: Some("Edit the entry point".to_owned()),
        };
        sink.emit(&AgentEvent::PermissionRequested {
            request: request.clone(),
        });
        // Duplicate events do not duplicate the pending list.
        sink.emit(&AgentEvent::PermissionRequested {
            request: request.clone(),
        });
        let waiting = pending.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].id, id);
        assert_eq!(waiting[0].target, "src/main.rs");
        sink.emit(&AgentEvent::PermissionResolved {
            request_id: id,
            decision: PermissionDecision::Deny,
        });
        assert!(pending.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
        // The real sink still saw every event in order.
        assert_eq!(inner.events().len(), 3);
    }
}
