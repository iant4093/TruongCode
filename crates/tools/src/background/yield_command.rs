//! A short foreground wait on one supervised process. Its deadline starts at
//! launch, and the same process and output buffers continue after yielding.

use super::{
    add_metadata, handed_off, render_shell, KillReason, ShellEntry, KILL_WAIT_MS,
    MAX_BACKGROUND_TIMEOUT_MS, MAX_OUTPUT_MAX_BYTES, MAX_WAIT_TIMEOUT_MS,
};
use crate::handoff::{request, ForegroundShells};
use opencode_core::{ToolContext, ToolError, ToolOutput};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub(crate) fn validate(window: u64, timeout: u64, background: bool) -> Result<(), ToolError> {
    if background {
        return Err(ToolError::InvalidInput(
            "Use either yield_ms or background: true.".into(),
        ));
    }
    if !(1..=MAX_WAIT_TIMEOUT_MS).contains(&window)
        || window >= timeout
        || timeout > MAX_BACKGROUND_TIMEOUT_MS
    {
        return Err(ToolError::InvalidInput(format!(
            "yield_ms must be 1–{MAX_WAIT_TIMEOUT_MS} and less than timeout_ms (maximum {MAX_BACKGROUND_TIMEOUT_MS})."
        )));
    }
    Ok(())
}

// The runner can drop a tool future directly on Stop, without ever polling
// the cancellation branch below. Before handoff this is a foreground command.
struct Foreground<'a> {
    entry: &'a ShellEntry,
    handed_off: bool,
}

impl Foreground<'_> {
    fn stop(&self) {
        self.entry.claim_notice();
        self.entry.request_kill(KillReason::Killed);
    }
}

impl Drop for Foreground<'_> {
    fn drop(&mut self) {
        if !self.handed_off {
            self.stop();
        }
    }
}

pub(crate) async fn wait(
    entry: Arc<ShellEntry>,
    spawned: ToolOutput,
    window: u64,
    ctx: &ToolContext,
    handoffs: Option<&ForegroundShells>,
    exited: CancellationToken,
) -> Result<ToolOutput, ToolError> {
    let mut guard = Foreground {
        entry: &entry,
        handed_off: false,
    };
    let mut ticket = handoffs.and_then(|host| host.register(ctx, &entry, &exited));
    let timer = tokio::time::sleep(Duration::from_millis(window));
    tokio::pin!(timer);
    let completed = loop {
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => {
                drop(ticket);
                guard.stop();
                let _ = tokio::time::timeout(
                    Duration::from_millis(KILL_WAIT_MS),
                    entry.wait_for_completion(),
                ).await;
                return Err(ToolError::Cancelled);
            }
            _ = entry.wait_for_completion() => break true,
            _ = &mut timer => break entry.completion().is_some(),
            reply = request(&mut ticket) => {
                if reply.is_closed() || ctx.cancel.is_cancelled() || exited.is_cancelled()
                    || entry.kill_reason().is_some() {
                    continue;
                }
                // This exact process is already supervised. End only the
                // inline wait, retaining the original total deadline.
                guard.handed_off = true;
                drop(ticket);
                let steered = reply.is_steer();
                reply.acknowledge();
                return Ok(add_metadata(handed_off(spawned, steered),
                    json!({"yielded":true,"yield_ms":window})));
            }
        }
    };
    drop(ticket);

    let mut result = if completed {
        if !entry.claim_notice() {
            // A competing mixed wait or bash_wait may have won the result.
            return Ok(ToolOutput::text(format!(
                "Shell {} finished. Its completion was already reported.",
                entry.id()
            )));
        }
        let mut result = render_shell(&entry, MAX_OUTPUT_MAX_BYTES, None, "");
        result.metadata["timeout_ms"] = spawned.metadata["timeout_ms"].clone();
        result.metadata["workdir"] = spawned.metadata["workdir"].clone();
        result
    } else {
        spawned
    };
    if !completed {
        result.content.insert_str(
            0,
            &format!("Still running after {window} ms. The original deadline remains in effect.\n"),
        );
    }
    guard.handed_off = true;
    Ok(add_metadata(
        result,
        json!({"background":!completed,"yielded":!completed,"yield_ms":window}),
    ))
}
