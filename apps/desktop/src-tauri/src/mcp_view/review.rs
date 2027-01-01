//! The top-level document is the trusted static shell. Its opaque child
//! cannot run native commands. Title changes signal only a local integer.
//! In particular, no input from the app is interpolated into JavaScript.
use super::{destroy, AppHandle, Manager, Runtime, Views, UNAVAILABLE};
use crate::app::mcp_apps::review::{Decision, Details, Review};
use std::sync::Arc;
use tauri::WebviewWindow;
use uuid::Uuid;

fn sequence(title: &str) -> Option<u16> {
    let number = title.strip_prefix("TruongCode · MCP App · Review ")?;
    let seq = number.parse::<u16>().ok()?;
    ((1..=192).contains(&seq) && seq.to_string() == number).then_some(seq)
}

fn finish<R: Runtime>(window: &WebviewWindow<R>, seq: u16, code: i32) -> bool {
    window
        .eval(format!("window.__tcReview.finish({seq},{code})"))
        .is_ok()
}

pub(super) fn title<R: Runtime>(window: WebviewWindow<R>, title: String) {
    let Some(review) = window.try_state::<Views>().and_then(|views| {
        views
            .current(window.label(), |view| view.review.clone())
            .flatten()
    }) else {
        return;
    };
    if title == "TruongCode · MCP App · Closed" {
        review.revoke();
        return;
    }
    let Some(seq) = sequence(&title) else { return };
    if !review.begin(seq) {
        return;
    }
    let reply = window.clone();
    let read = window.eval_with_callback(format!("window.__tcReview.take({seq})"), move |packet| {
        let review = review.clone();
        let reply = reply.clone();
        tauri::async_runtime::spawn(async move {
            let code = review.receive(seq, packet).await;
            if !finish(&reply, seq, code) {
                review.revoke();
            }
        });
    });
    if read.is_err() {
        let _ = finish(&window, seq, -32000);
    }
}

pub(super) fn live<R: Runtime>(app: &AppHandle<R>) -> Result<(String, Arc<Review>), String> {
    let views = app.try_state::<Views>().ok_or(UNAVAILABLE)?;
    let slot = views.0.lock().map_err(|_| UNAVAILABLE)?;
    let view = slot.as_ref().ok_or(UNAVAILABLE)?;
    Ok((view.label.clone(), view.review.clone().ok_or(UNAVAILABLE)?))
}

pub(crate) async fn inspect<R: Runtime>(app: &AppHandle<R>, id: Uuid) -> Result<Details, String> {
    live(app)?.1.inspect(id).await
}

pub(crate) async fn decide<R: Runtime>(
    app: AppHandle<R>,
    id: Uuid,
    action: Decision,
    context_id: Option<Uuid>,
) -> Result<(), String> {
    let (label, review) = live(&app)?;
    // The job, including native retirement and the one RPC response, must
    // outlive cancellation of the workbench's invoke promise.
    tokio::spawn(async move {
        let (result, reply) = review.resolve(id, action, context_id).await;
        if let Some((seq, code)) = reply {
            if let Some(window) = app.get_webview_window(&label) {
                let _ = finish(&window, seq, code);
            }
        }
        if reply.is_some() && review.delivering() {
            // Give the already-queued postMessage a chance to reach the
            // iframe. No further proposals are admitted after reservation.
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            if let Some(views) = app.try_state::<Views>() {
                let _ = destroy(&app, views.retire(Some(&label)));
            }
        }
        result
    })
    .await
    .map_err(|_| UNAVAILABLE.to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wakeup_accepts_only_bounded_canonical_sequence_numbers() {
        for value in 1..=192 {
            assert_eq!(
                sequence(&format!("TruongCode · MCP App · Review {value}")),
                Some(value)
            );
        }
        for value in [
            "",
            "0",
            "019",
            "-1",
            "+1",
            "193",
            "1 ",
            "1;alert(0)",
            "4294967296",
        ] {
            assert_eq!(
                sequence(&format!("TruongCode · MCP App · Review {value}")),
                None
            );
        }
        assert_eq!(sequence("Review 1"), None);
    }
}
