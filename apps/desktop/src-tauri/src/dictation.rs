//! One explicit voice input at a time. This is draft editing, never a tool or
//! an agent event. The native device only reports readiness and final text.
//! Dropping it must release the microphone, including on task cancellation.

use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use opencode_tui::runtime::Runtime as Workspace;
use serde::Serialize;
use tauri::{ipc::Channel, AppHandle, Manager, Runtime, State, WebviewWindow};
use tokio::sync::watch;
use tokio::time::{interval, sleep_until, Instant, MissedTickBehavior};
use uuid::Uuid;

use crate::app::AppRuntime;

#[cfg(target_os = "macos")]
#[path = "dictation/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "dictation/windows.rs"]
mod platform;

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::*;

    pub(super) fn open(_target: &Target) -> Result<Unavailable, &'static str> {
        Err("Voice input requires macOS or Windows.")
    }

    pub(super) struct Unavailable;

    #[async_trait]
    impl Device for Unavailable {
        async fn read(&mut self) -> Signal {
            Err(UNAVAILABLE)
        }
        async fn finish(&mut self) -> Result<(), &'static str> {
            Err(UNAVAILABLE)
        }
    }
}

const PREPARE: Duration = Duration::from_secs(45);
const RECORD: Duration = Duration::from_secs(60);
const FINALIZE: Duration = Duration::from_secs(10);
const MAX_TEXT_BYTES: usize = 16 * 1024;
const UNAVAILABLE: &str =
    "Local speech recognition is unavailable. Check your installed speech languages.";
const NOTHING: &str = "No speech was recognized. Try again or check the microphone.";
const BUSY: &str = "Voice input is already active.";
const INACTIVE: &str = "Return to the current chat to start voice input.";

#[derive(Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum DictationEvent {
    Ready,
    Finished { text: String },
    Failed { message: &'static str },
    Cancelled,
}

// None marks the point at which the microphone is actually listening. Only
// fixed, user-facing errors may cross from a backend to the webview.
type Signal = Result<Option<String>, &'static str>;

#[async_trait]
trait Device: Send {
    /// Reads must be cancellation-safe. The timer and stop signal race this.
    async fn read(&mut self) -> Signal;
    async fn finish(&mut self) -> Result<(), &'static str>;
}

pub(crate) struct Target {
    pub(crate) runtime: Weak<Workspace>,
    pub(crate) chat: Option<(Uuid, i64)>,
}

impl Target {
    pub(crate) fn owns(&self, other: &Self) -> bool {
        self.runtime.ptr_eq(&other.runtime) && self.chat == other.chat
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Intent {
    Listen,
    Finish,
    Cancel,
}

struct Active {
    id: Uuid,
    listening: bool,
    control: watch::Sender<Intent>,
}

#[derive(Clone, Default)]
pub(crate) struct Sessions(Arc<Mutex<Option<Active>>>);

struct Ticket {
    id: Uuid,
    sessions: Sessions,
    control: watch::Receiver<Intent>,
}

impl Ticket {
    fn listening(&self) -> bool {
        let Ok(mut slot) = self.sessions.0.lock() else {
            return false;
        };
        let Some(active) = slot.as_mut().filter(|row| row.id == self.id) else {
            return false;
        };
        if *active.control.borrow() != Intent::Listen {
            return false;
        }
        active.listening = true;
        true
    }

    // Cancellation and delivery share this final decision point.
    fn release(&self) -> bool {
        let Ok(mut slot) = self.sessions.0.lock() else {
            return false;
        };
        if slot.as_ref().is_none_or(|row| row.id != self.id) {
            return false;
        }
        *slot = None;
        *self.control.borrow() != Intent::Cancel
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.release();
    }
}

impl Sessions {
    fn claim(&self) -> Result<Ticket, &'static str> {
        let mut active = self.0.lock().map_err(|_| UNAVAILABLE)?;
        if active.is_some() {
            return Err(BUSY);
        }
        let id = Uuid::new_v4();
        let (control, receiver) = watch::channel(Intent::Listen);
        *active = Some(Active {
            id,
            control,
            listening: false,
        });
        Ok(Ticket {
            id,
            sessions: self.clone(),
            control: receiver,
        })
    }

    fn blur(&self) {
        // Do not cancel permission dialogs. Once listening, even a brief
        // switch to another application must relinquish the microphone.
        if let Ok(active) = self.0.lock() {
            if let Some(row) = active.as_ref().filter(|row| row.listening) {
                row.control.send_replace(Intent::Cancel);
            }
        }
    }

    fn stop(&self, id: Option<Uuid>, cancel: bool) -> Result<(), &'static str> {
        let active = self.0.lock().map_err(|_| UNAVAILABLE)?;
        let Some(active) = active.as_ref() else {
            return Ok(());
        };
        if id.is_some_and(|id| id != active.id) {
            return Err("Voice input has changed.");
        }
        active.control.send_if_modified(|intent| {
            let next = if cancel {
                Intent::Cancel
            } else {
                Intent::Finish
            };
            if *intent == Intent::Cancel || *intent == next {
                return false;
            }
            *intent = next;
            true
        });
        Ok(())
    }
}

pub(crate) fn cancel<R: Runtime>(handle: &AppHandle<R>) {
    if let Some(sessions) = handle.try_state::<Sessions>() {
        let _ = sessions.stop(None, true);
    }
}

pub(crate) fn window_event<R: Runtime>(handle: &AppHandle<R>, event: &tauri::WindowEvent) {
    match event {
        tauri::WindowEvent::Destroyed | tauri::WindowEvent::CloseRequested { .. } => cancel(handle),
        tauri::WindowEvent::Focused(false) => {
            if let Some(sessions) = handle.try_state::<Sessions>() {
                sessions.blur();
            }
        }
        _ => {}
    }
}

fn foreground<R: Runtime>(window: &WebviewWindow<R>, require_focus: bool) -> bool {
    window.label() == "main"
        && window.is_visible().is_ok_and(|v| v)
        && window.is_minimized().is_ok_and(|v| !v)
        && (!require_focus || window.is_focused().is_ok_and(|v| v))
}

#[tauri::command]
pub(crate) async fn begin_dictation<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, Arc<AppRuntime>>,
    sessions: State<'_, Sessions>,
    expected_workspace: String,
    events: Channel<DictationEvent>,
) -> Result<Uuid, String> {
    let app = Arc::clone(state.inner());
    let Some(target) = app.dictation_target(&expected_workspace).await else {
        return Err(INACTIVE.to_owned());
    };
    if !foreground(&window, true) {
        return Err(INACTIVE.to_owned());
    }
    let ticket = sessions.claim()?;
    let id = ticket.id;
    let device = platform::open(&target)?;
    tauri::async_runtime::spawn(async move {
        // An OS permission prompt can temporarily hold focus during preparation.
        let current = |listening| {
            let (window, app, workspace, target) = (&window, &app, &expected_workspace, &target);
            async move {
                foreground(window, listening)
                    && app
                        .dictation_target(workspace)
                        .await
                        .is_some_and(|next| target.owns(&next))
            }
        };
        let outcome = capture(device, ticket.control.clone(), current, || {
            ticket.listening() && events.send(DictationEvent::Ready).is_ok()
        })
        .await;
        let _ = events.send(if ticket.release() {
            outcome
        } else {
            DictationEvent::Cancelled
        });
    });
    Ok(id)
}

#[tauri::command]
pub(crate) fn end_dictation(
    sessions: State<'_, Sessions>,
    id: Uuid,
    cancel: bool,
) -> Result<(), String> {
    sessions.stop(Some(id), cancel).map_err(str::to_owned)
}

#[derive(PartialEq, Eq)]
enum Phase {
    Preparing,
    Listening,
    Finishing,
}

fn transcript(text: String) -> DictationEvent {
    use DictationEvent::*;
    let clean = text.trim();
    if clean.is_empty() {
        Failed { message: NOTHING }
    } else if text.len() > MAX_TEXT_BYTES
        || clean.chars().any(|c| c.is_control() && !c.is_whitespace())
    {
        Failed {
            message: "The speech result could not be inserted. Try a shorter phrase.",
        }
    } else {
        Finished {
            text: clean.to_owned(),
        }
    }
}

async fn capture<F: Future<Output = bool>>(
    mut device: impl Device,
    mut control: watch::Receiver<Intent>,
    current: impl Fn(bool) -> F,
    ready: impl Fn() -> bool,
) -> DictationEvent {
    use DictationEvent::*;
    let mut phase = Phase::Preparing;
    let mut deadline = Instant::now() + PREPARE;
    let mut checks = interval(Duration::from_millis(250));
    checks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            changed = control.changed() => {
                if changed.is_err() || *control.borrow_and_update() != Intent::Finish ||
                    phase == Phase::Preparing {
                    return Cancelled;
                }
            }
            _ = sleep_until(deadline) => match phase {
                Phase::Preparing => return Failed { message: "Voice input took too long to start. Check microphone permissions." },
                Phase::Finishing => return Failed { message: "Speech recognition took too long. Try a shorter phrase." },
                Phase::Listening => {}
            },
            _ = checks.tick() => {
                if !current(phase != Phase::Preparing).await { return Cancelled; }
                continue;
            }
            update = device.read() => match update {
                Err(message) => return Failed { message },
                Ok(None) if phase == Phase::Preparing => {
                    if !current(true).await || *control.borrow() != Intent::Listen || !ready() { return Cancelled; }
                    phase = Phase::Listening;
                    deadline = Instant::now() + RECORD;
                    continue;
                }
                Ok(Some(text)) if phase != Phase::Preparing => {
                    if !current(true).await || *control.borrow() == Intent::Cancel { return Cancelled; }
                    return transcript(text);
                }
                _ => return Failed { message: UNAVAILABLE },
            },
        }
        if phase == Phase::Listening {
            phase = Phase::Finishing;
            deadline = Instant::now() + FINALIZE;
            if let Err(message) = device.finish().await {
                return Failed { message };
            }
        }
    }
}

#[cfg(test)]
mod tests;
