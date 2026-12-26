//! One local support file on explicit request. The event bridge supplies
//! counters only. There is no event buffer, disk log reader, or telemetry.

use super::{
    decode, local_file, persist_private, DiagnosticCapture, Host, MAIN_ONLY, MAX_BYTES, PICKER,
};
use opencode_core::{AgentEvent, TurnStopReason};
use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, Runtime, State, Webview};
use tauri_plugin_dialog::DialogExt;
use uuid::Uuid;

const EXPIRED: &str = "Refresh the support log and review it again.";
const SAVE_FAILED: &str = "Choose a new .json file in a writable folder.";
const TTL: Duration = Duration::from_secs(300);

#[derive(Default, Clone, Copy, Serialize)]
struct Counts {
    turns_completed: u32,
    turns_cancelled: u32,
    turns_failed: u32,
    turns_at_step_limit: u32,
    tool_results: u32,
    tool_errors: u32,
    tool_previews: u32,
    context_compactions: u32,
    retry_network: u32,
    retry_rate_limit: u32,
    retry_server: u32,
    retry_other: u32,
    #[serde(skip_serializing_if = "is_zero")]
    tool_cancellations: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn increment(value: &mut u32) {
    *value = value.saturating_add(1)
}

impl Counts {
    fn record(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::TurnFinished { reason, .. } => increment(match reason {
                TurnStopReason::Completed => &mut self.turns_completed,
                TurnStopReason::Cancelled => &mut self.turns_cancelled,
                TurnStopReason::Error => &mut self.turns_failed,
                TurnStopReason::MaxSteps => &mut self.turns_at_step_limit,
            }),
            AgentEvent::ToolCallCompleted {
                is_error,
                cancelled,
                truncated,
                ..
            } => {
                increment(&mut self.tool_results);
                if *cancelled && *is_error {
                    increment(&mut self.tool_cancellations);
                } else if *is_error {
                    increment(&mut self.tool_errors);
                }
                if *truncated {
                    increment(&mut self.tool_previews);
                }
            }
            AgentEvent::ContextCompacted { .. } => increment(&mut self.context_compactions),
            AgentEvent::ProviderRetry { status, .. } => increment(match status {
                None => &mut self.retry_network,
                Some(429) => &mut self.retry_rate_limit,
                Some(500..=599) => &mut self.retry_server,
                _ => &mut self.retry_other,
            }),
            _ => {}
        }
    }
}

pub(crate) fn observe<R: Runtime>(app: &AppHandle<R>, event: &AgentEvent) {
    // No locks or work for streaming content or tool preparation.
    if !matches!(
        event,
        AgentEvent::TurnFinished { .. }
            | AgentEvent::ToolCallCompleted { .. }
            | AgentEvent::ContextCompacted { .. }
            | AgentEvent::ProviderRetry { .. }
    ) {
        return;
    }
    if let Some(log) = app.try_state::<Log>() {
        if let Ok(mut counts) = log.counts.lock() {
            counts.record(event);
        }
    }
}

#[derive(Serialize)]
struct Report {
    format: &'static str,
    architecture: &'static str,
    debug_build: bool,
    uptime_minutes: u32,
    capture: DiagnosticCapture,
    events: Counts,
}

#[derive(Serialize, Clone)]
pub struct Preview {
    ticket: Uuid,
    contents: String,
}

pub(crate) struct Log {
    launch: Instant,
    counts: Mutex<Counts>,
    reviewed: Mutex<Option<(Instant, Preview)>>,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            launch: Instant::now(),
            counts: Mutex::default(),
            reviewed: Mutex::default(),
        }
    }
}

impl Log {
    fn preview(&self, capture: &str) -> Result<Preview, &'static str> {
        let capture = decode(capture.as_bytes())?;
        if !matches!(capture.runtime, Host::Desktop) {
            return Err(super::INVALID);
        }
        let report = Report {
            format: "truongcode.support.v1",
            architecture: match std::env::consts::ARCH {
                "aarch64" => "arm64",
                "x86_64" => "x64",
                _ => "other",
            },
            debug_build: cfg!(debug_assertions),
            uptime_minutes: u32::try_from(self.launch.elapsed().as_secs() / 60).unwrap_or(u32::MAX),
            capture,
            events: *self.counts.lock().map_err(|_| EXPIRED)?,
        };
        let contents = serde_json::to_string_pretty(&report).map_err(|_| EXPIRED)?;
        if contents.len() as u64 > MAX_BYTES {
            return Err(EXPIRED);
        }
        let preview = Preview {
            ticket: Uuid::new_v4(),
            contents,
        };
        *self.reviewed.lock().map_err(|_| EXPIRED)? = Some((Instant::now(), preview.clone()));
        Ok(preview)
    }

    fn discard(&self, id: Uuid) {
        if let Ok(mut current) = self.reviewed.lock() {
            current.take_if(|(_, p)| p.ticket == id);
        }
    }

    fn check(&self, id: Uuid, now: Instant) -> Result<(), &'static str> {
        let entry = self.reviewed.lock().map_err(|_| EXPIRED)?;
        let (created, preview) = entry.as_ref().ok_or(EXPIRED)?;
        if preview.ticket != id || now.saturating_duration_since(*created) >= TTL {
            return Err(EXPIRED);
        }
        Ok(())
    }

    fn save(&self, id: Uuid, path: &std::path::Path) -> Result<(), &'static str> {
        if !local_file(path, "json") {
            return Err(SAVE_FAILED);
        }
        let mut entry = self.reviewed.lock().map_err(|_| EXPIRED)?;
        let (_, preview) = entry
            .as_ref()
            .filter(|(at, p)| p.ticket == id && at.elapsed() < TTL)
            .ok_or(EXPIRED)?;
        persist_private(path, preview.contents.as_bytes()).map_err(|_| SAVE_FAILED)?;
        *entry = None;
        Ok(())
    }
}

fn primary<R: Runtime>(view: &Webview<R>) -> Result<(), String> {
    if view.label() != "main" || view.window().label() != "main" {
        return Err(MAIN_ONLY.into());
    }
    Ok(())
}

#[tauri::command]
pub async fn preview_support_log<R: Runtime>(
    webview: Webview<R>,
    log: State<'_, Log>,
    capture: String,
) -> Result<Preview, String> {
    primary(&webview)?;
    log.preview(&capture).map_err(String::from)
}

#[tauri::command]
pub async fn discard_support_log<R: Runtime>(
    webview: Webview<R>,
    log: State<'_, Log>,
    ticket: Uuid,
) -> Result<(), String> {
    primary(&webview)?;
    log.discard(ticket);
    Ok(())
}

#[tauri::command]
pub async fn save_support_log<R: Runtime>(
    webview: Webview<R>,
    ticket: Uuid,
) -> Result<bool, String> {
    primary(&webview)?;
    tokio::task::spawn_blocking(move || {
        let _lock = PICKER.try_lock().map_err(|_| SAVE_FAILED)?;
        let log = webview.try_state::<Log>().ok_or(EXPIRED)?;
        log.check(ticket, Instant::now())?;
        let Some(file) = webview
            .dialog()
            .file()
            .set_parent(&webview.window())
            .set_title("Export support log to a new file")
            .set_file_name("TruongCode-support.json")
            .add_filter("Support log", &["json"])
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = file.into_path().map_err(|_| SAVE_FAILED)?;
        log.save(ticket, &path)?;
        Ok(true)
    })
    .await
    .map_err(|_| SAVE_FAILED)?
}

#[cfg(test)]
mod tests;
