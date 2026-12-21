//! A Workbench-only receipt, never a session selector in the child.
use std::path::Path;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime, WindowEvent};
use uuid::Uuid;

use super::{AppRuntime, Arc, Bridge, Owner, FAILED, UNAVAILABLE};
use crate::{settings_window, window_placement};

const EMPTY: &str = "No recent chat windows to reopen.";

#[derive(Clone, Serialize)]
struct Notice {
    receipt: Uuid,
}

pub(super) fn capture<R: Runtime>(app: &AppHandle<R>, label: &str, closing: bool) {
    let bridge = app.state::<Bridge>();
    let last = bridge.frame(label);
    let frame = app
        .get_webview_window(label)
        .and_then(|w| window_placement::capture(&w, last));
    bridge.observe_frame(label, frame, closing);
}

pub(super) fn on_event<R: Runtime>(app: &AppHandle<R>, label: &str, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { .. } => capture(app, label, true),
        WindowEvent::Moved(_)
        | WindowEvent::Resized(_)
        | WindowEvent::ScaleFactorChanged { .. } => capture(app, label, false),
        WindowEvent::Destroyed => {
            let Some((owner, frame)) = app.state::<Bridge>().dismissed(label) else {
                return;
            };
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = record(&app, owner, frame).await;
            });
        }
        _ => {}
    }
}

async fn record<R: Runtime>(
    app: &AppHandle<R>,
    owner: Owner,
    frame: Option<window_placement::Frame>,
) -> Result<(), String> {
    let bridge = app.state::<Bridge>();
    let _lock = bridge.opening.lock().await;
    if app.get_webview_window("main").is_none() || bridge.find(&owner)?.is_some() {
        return Ok(());
    }
    let db = app
        .try_state::<Arc<AppRuntime>>()
        .and_then(|runtime| runtime.window_repository())
        .ok_or(UNAVAILABLE)?;
    let placement = frame
        .filter(|f| f.valid())
        .and_then(|f| serde_json::to_string(&f).ok());
    let receipt = tokio::task::spawn_blocking(move || {
        db.remember_chat_window(
            owner.id,
            &owner.workspace,
            owner.created_at,
            placement.as_deref(),
        )
    })
    .await
    .map_err(|_| FAILED)?
    .map_err(|_| FAILED)?;
    if let Some(receipt) = receipt {
        let _ = app.emit_filter(
            "chat-window-closed",
            Notice { receipt },
            settings_window::workbench_target,
        );
    }
    Ok(())
}

pub(super) async fn consume<R: Runtime>(
    app: &AppHandle<R>,
    db: opencode_storage::repository::SqliteRepository,
    receipt: Uuid,
) -> bool {
    if !matches!(
        tokio::task::spawn_blocking(move || db.consume_chat_window(receipt)).await,
        Ok(Ok(true))
    ) {
        return false;
    }
    let _ = app.emit_filter(
        "chat-window-reopened",
        Notice { receipt },
        settings_window::workbench_target,
    );
    true
}

pub(super) async fn reopen<R: Runtime>(
    app: &AppHandle<R>,
    runtime: &AppRuntime,
    receipt: Option<Uuid>,
) -> Result<(), String> {
    let bridge = app.state::<Bridge>();
    let _lock = bridge.opening.lock().await;
    let db = runtime.window_repository().ok_or(UNAVAILABLE)?;
    let reader = db.clone();
    let row = tokio::task::spawn_blocking(move || {
        reader.recent_chat_windows().map(|rows| {
            rows.into_iter().find(|candidate| {
                receipt.is_none_or(|id| candidate.receipt == id)
                    && Path::new(&candidate.workspace_path).is_dir()
            })
        })
    })
    .await
    .map_err(|_| FAILED)?
    .map_err(|_| FAILED)?
    .ok_or(if receipt.is_some() {
        UNAVAILABLE
    } else {
        EMPTY
    })?;
    let owner = Owner {
        id: row.session_id,
        workspace: row.workspace_path.clone(),
        created_at: row.created_at,
    };
    let opened = super::show(app, runtime, owner, Some(&row)).await?;
    if !consume(app, db, row.receipt).await {
        if let Some(child) = opened {
            bridge.remove(child.label());
            let _ = child.destroy();
        }
        return Err(UNAVAILABLE.into());
    }
    Ok(())
}
