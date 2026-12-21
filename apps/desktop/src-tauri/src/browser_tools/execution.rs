//! WebView2 and WKWebView both return immediate script values. A guest
//! Promise must settle in its own document before its value can be encoded.

use std::future::Future;
use std::time::Duration;

use opencode_core::{ToolContext, ToolError};
use serde_json::Value;
use tokio::time::{sleep_until, Instant};
use uuid::Uuid;

use super::{js_string, tool_error};
use crate::browser::{BrowserManager, BrowserTarget, BrowserToolError, BROWSER_EVAL_TIMEOUT};

const START: &str = r#"((key, script) => {
  const failure = error => {
    try { return JSON.stringify({ok: false, error: String(error?.message ?? error).slice(0, 1000)}); }
    catch { return '{"ok":false,"error":"The script rejected."}'; }
  };
  const success = value => {
    try {
      const encoded = JSON.stringify({ok: true, value: value === undefined ? null : value});
      if (encoded.length <= 512000) return encoded;
      // Bound retained and transferred data even if a page returns a huge tree.
      const prefix = encoded.slice(0, 24000).replace(/[\ud800-\udbff]$/, '');
      return JSON.stringify({ok:true, value:prefix + '\n… [truncated]'});
    } catch (error) { return failure(error); }
  };
  try {
    const value = (0, eval)(script);
    if (value == null || typeof value.then !== 'function') return success(value);
    const box = { result: null };
    Object.defineProperty(globalThis, key, { configurable: true, value: box });
    setTimeout(() => {
      if (globalThis[key] === box) delete globalThis[key];
      box.result = null;
    }, 16000);
    const settle = result => {
      if (globalThis[key] === box) box.result = result;
    };
    Promise.resolve(value).then(
      v => { if (globalThis[key] === box) settle(success(v)); },
      e => { if (globalThis[key] === box) settle(failure(e)); }
    );
    return '{"pending":true}';
  } catch (error) { return failure(error); }
})"#;

const READ: &str = r#"(key => {
  const box = globalThis[key];
  if (!box) return '{"ok":false,"error":"The page changed before the script finished."}';
  if (box.result === null) return '{"pending":true}';
  const result = box.result;
  delete globalThis[key];
  box.result = null;
  return result;
})"#;

struct PendingEvaluation<'a> {
    manager: &'a BrowserManager,
    target: &'a BrowserTarget,
    key: Uuid,
    armed: bool,
}

impl Drop for PendingEvaluation<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.manager.discard_evaluation(self.target, self.key);
        }
    }
}

pub(super) async fn cancellable<T>(
    ctx: &ToolContext,
    future: impl Future<Output = T>,
) -> Result<T, ToolError> {
    tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
        result = future => Ok(result),
    }
}

/// One deadline covers the script callbacks and every delay, even when a
/// single native callback would otherwise consume the full 15-second limit.
pub(super) async fn poll_until<T, F, Fut>(
    ctx: &ToolContext,
    timeout: Duration,
    interval: Duration,
    mut poll: F,
) -> Result<Option<T>, ToolError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<T>, ToolError>>,
{
    let deadline = Instant::now() + timeout;
    cancellable(ctx, async {
        while Instant::now() < deadline {
            let answer = tokio::select! {
                biased;
                _ = sleep_until(deadline) => return Err(tool_error(BrowserToolError::Timeout)),
                result = poll() => result?,
            };
            if answer.is_some() {
                return Ok(answer);
            }
            sleep_until(deadline.min(Instant::now() + interval)).await;
        }
        Ok(None)
    })
    .await?
}

pub(super) async fn evaluate(
    ctx: &ToolContext,
    manager: &BrowserManager,
    target: &BrowserTarget,
    script: &str,
) -> Result<Value, ToolError> {
    let key = Uuid::new_v4();
    let js_key = format!("'__tcEval_{key}'");
    let start = format!("{START}({js_key}, {})", js_string(script)?);
    let read = format!("{READ}({js_key})");
    let mut pending = PendingEvaluation {
        manager,
        target,
        key,
        armed: false,
    };
    let mut first = Some(start.as_str());
    let result = poll_until(ctx, BROWSER_EVAL_TIMEOUT, Duration::from_millis(75), || {
        // Never run the user script a second time. Subsequent calls only
        // collect the result from the original document.
        pending.armed = true;
        let command = first.take().unwrap_or(&read);
        async move {
            let value = manager
                .eval_reviewed(target, command)
                .await
                .map_err(tool_error)?;
            manager.confirm_document(target).map_err(tool_error)?;
            Ok((value.get("pending") != Some(&Value::Bool(true))).then_some(value))
        }
    })
    .await;
    match result {
        Ok(Some(value)) => {
            pending.armed = false;
            Ok(value)
        }
        Ok(None) | Err(ToolError::Timeout(_)) => Err(ToolError::Timeout(
            "No script result within 15 seconds. The script may still be running. Check the page before retrying.".to_owned(),
        )),
        Err(error) => Err(error),
    }
}

/// A click or key can navigate before its completion callback. Missing
/// acknowledgement does not establish either success or failure.
pub(super) fn action_result(result: Result<Value, BrowserToolError>) -> Result<Value, ToolError> {
    match result {
        Err(BrowserToolError::Timeout) => Err(ToolError::Timeout(
            "The page did not confirm the action. Check the current page before retrying."
                .to_owned(),
        )),
        other => other.map_err(tool_error),
    }
}
