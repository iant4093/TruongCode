//! Independent, session-bound chat windows. No plugin grants, transcript selectors,
//! global event subscriptions or arbitrary window label parameters are exposed.
mod close;
mod history;
mod registry;
pub(crate) use registry::Bridge;

use std::sync::Arc;

use opencode_core::{AgentEvent, AgentMode};
use opencode_storage::repository::{ChatWindowHistory, ChatWindowMessage};
use serde::{Deserialize, Serialize};
use tauri::{
    ipc::Channel, AppHandle, Manager, Runtime, State, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use uuid::Uuid;

use crate::{settings_window, AppRuntime};

pub(crate) const UNAVAILABLE: &str = "This chat is no longer available in this window.";
const FAILED: &str = "Could not open the chat window. Try again from the workbench.";

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Owner {
    pub(crate) id: Uuid,
    pub(crate) workspace: String,
    pub(crate) created_at: i64,
}

#[derive(Serialize)]
pub(crate) struct Snapshot {
    session_id: Uuid,
    created_at: i64,
    title: String,
    pub(crate) model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    send_token: Option<Uuid>,
    pub(crate) mode: AgentMode,
    busy: bool,
    truncated: bool,
    messages: Vec<ChatWindowMessage>,
}

impl Snapshot {
    pub(crate) fn new(history: ChatWindowHistory, busy: bool) -> Self {
        fn label(text: String) -> String {
            text[..text.floor_char_boundary(text.len().min(512))]
                .chars()
                .filter(|c| {
                    !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
                .collect()
        }
        let row = history.session;
        Self {
            session_id: row.id,
            created_at: row.created_at,
            title: label(row.title),
            model_id: label(row.model_id),
            agent: None,
            send_token: None,
            mode: row.mode,
            busy,
            truncated: history.truncated,
            messages: history.messages,
        }
    }
}

pub(crate) fn child_command(command: &str) -> bool {
    matches!(
        command,
        "read_chat_window" | "subscribe_chat_window" | "chat_window_control" | "chat_window_prompt"
    )
}

pub(crate) fn is_label(view: &str) -> bool {
    view.strip_prefix("chat-").is_some_and(|id| {
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn create<R: Runtime>(
    app: &AppHandle<R>,
    label: &str,
    frame: Option<crate::window_placement::Frame>,
) -> tauri::Result<WebviewWindow<R>> {
    use crate::window_placement::{child_size, CHAT_MINIMUM};

    let ([width, height], [min_width, min_height]) = child_size(app, [780.; 2], CHAT_MINIMUM);
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App("index.html".into()))
        .title("TruongCode")
        .incognito(true)
        .visible(false)
        .inner_size(width, height)
        .min_inner_size(min_width, min_height)
        .center()
        .decorations(!cfg!(windows))
        .transparent(cfg!(windows))
        .shadow(true)
        .theme(Some(tauri::Theme::Dark))
        .disable_drag_drop_handler()
        .on_navigation(settings_window::local_document)
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .on_download(|_, _| false);
    #[cfg(target_os = "macos")]
    let builder = builder
        .background_color(tauri::window::Color(0x20, 0x20, 0x20, 0xff))
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(20., 18.));
    let window = builder.build()?;
    if let Some(frame) = frame {
        crate::window_placement::restore_chat(&window, frame);
        app.state::<Bridge>()
            .observe_frame(label, Some(frame), false);
    }
    let chat = window.clone();
    window.on_window_event(move |event| history::on_event(&chat, event));
    Ok(window)
}

pub(crate) enum Opening<'a> {
    Displayed,
    Restored(&'a opencode_storage::closed_windows::ClosedChatWindow),
    Fresh(&'a crate::app::chat_window::FreshWindow),
}

/// Main only. No label, destination, agent or prompt can be passed by
/// the caller. A fresh chat uses the normal window's reviewed send route.
#[tauri::command]
pub(crate) async fn new_chat_window<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    source: crate::app::QueueTarget,
    mode: AgentMode,
) -> Result<crate::dto::SessionDto, String> {
    let bridge = app.state::<Bridge>();
    let _open = bridge.opening.try_lock().map_err(|_| FAILED)?;
    if app.get_webview_window("main").is_none() {
        return Err(UNAVAILABLE.into());
    }
    bridge.check_capacity()?;
    let new = state.fresh_window(source, mode).await?;
    let owner = Owner {
        id: new.session.id,
        workspace: new.session.workspace_path.clone(),
        created_at: new.session.created_at,
    };
    // A failed opening can only leave an ordinary empty chat. Use the
    // existing guarded cleanup instead of deleting a possibly adopted row.
    show(&app, &state, owner, Opening::Fresh(&new)).await?;
    Ok(crate::dto::SessionDto::from(&new.session))
}

#[tauri::command]
pub(crate) async fn open_chat_window<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    session_id: Uuid,
    workspace_path: String,
    created_at: i64,
) -> Result<(), String> {
    let owner = Owner {
        id: session_id,
        workspace: workspace_path,
        created_at,
    };
    let bridge = app.state::<Bridge>();
    let _open = bridge.opening.lock().await;
    let id = owner.id;
    let pending = if let Some(db) = state.window_repository() {
        tokio::task::spawn_blocking(move || {
            let row = db
                .recent_chat_windows()
                .ok()?
                .into_iter()
                .find(|r| r.session_id == id)?;
            Some((db, row.receipt))
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };
    let _ = show(&app, &state, owner, Opening::Displayed).await?;
    if let Some((db, receipt)) = pending {
        history::consume(&app, db, receipt).await;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn reopen_chat_window<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    receipt: Option<Uuid>,
) -> Result<(), String> {
    history::reopen(&app, &state, receipt).await
}

/// A fresh window returns its native handle for rollback. Refocusing a
/// previously open one must never close it if receipt consumption fails.
async fn show<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppRuntime,
    owner: Owner,
    opening: Opening<'_>,
) -> Result<Option<WebviewWindow<R>>, String> {
    let bridge = app.state::<Bridge>();
    if app.get_webview_window("main").is_none() {
        return Err(UNAVAILABLE.into());
    }
    state.check_window_origin(&owner, &opening).await?;
    if let Some(label) = bridge.find(&owner)? {
        if let Some(child) = app.get_webview_window(&label) {
            crate::window_placement::recover_disconnected(&child);
            settings_window::focus(&child).map_err(|_| FAILED.to_owned())?;
            return Ok(None);
        }
        bridge.remove(&label);
    }
    let frame = match opening {
        Opening::Restored(row) => row.placement.as_ref(),
        _ => None,
    }
    .and_then(|text| serde_json::from_str::<crate::window_placement::Frame>(text).ok())
    .filter(|f| f.valid());
    let label = bridge.insert(owner.clone())?;
    let child = match create(app, &label, frame) {
        Ok(value) => value,
        Err(_) => {
            bridge.remove(&label);
            return Err(FAILED.into());
        }
    };
    if state.check_window_origin(&owner, &opening).await.is_err()
        || !bridge.contains(&label)
        || settings_window::focus(&child).is_err()
    {
        bridge.remove(&label);
        let _ = child.destroy();
        return Err(UNAVAILABLE.into());
    }
    history::capture(&child);
    Ok(Some(child))
}

async fn read<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, Arc<AppRuntime>>,
    updates: Option<Channel<Option<Uuid>>>,
) -> Result<Snapshot, String> {
    let bridge = window.state::<Bridge>();
    let reading = bridge.read(window.label(), updates)?;
    let (mut snapshot, review) = state
        .chat_window_snapshot(&reading.owner, reading.live)
        .await?;
    snapshot.send_token = bridge.offer(window.label(), &reading.lifetime, review)?;
    Ok(snapshot)
}

#[tauri::command]
pub(crate) async fn subscribe_chat_window<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, Arc<AppRuntime>>,
    updates: Channel<Option<Uuid>>,
) -> Result<Snapshot, String> {
    read(window, state, Some(updates)).await
}

#[tauri::command]
pub(crate) async fn read_chat_window<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, Arc<AppRuntime>>,
) -> Result<Snapshot, String> {
    read(window, state, None).await
}

/// Accept exactly the two reviewed fields. Reject unknown routing,
/// attachments and command arguments before taking a single-use offer.
#[tauri::command]
pub(crate) async fn chat_window_prompt<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, Arc<AppRuntime>>,
    request: tauri::ipc::Request<'_>,
) -> Result<(), String> {
    let tauri::ipc::InvokeBody::Json(serde_json::Value::Object(fields)) = request.body() else {
        return Err(UNAVAILABLE.into());
    };
    let Some(text) = fields.get("text").and_then(|v| v.as_str()) else {
        return Err(UNAVAILABLE.into());
    };
    if fields.len() != 2 || text.len() > 64 * 1024 || !crate::app::chat_window::external_text(text)
    {
        return Err(UNAVAILABLE.into());
    }
    let token = fields
        .get("token")
        .and_then(|v| v.as_str())
        .and_then(|s| {
            let parsed = Uuid::parse_str(s).ok()?;
            (parsed.to_string() == s).then_some(parsed)
        })
        .ok_or(UNAVAILABLE)?;
    let bridge = window.state::<Bridge>();
    let (review, lifetime, lease) = bridge.reserve(window.label(), token)?;
    let result = state
        .send_window_prompt(review, lifetime, text.to_owned())
        .await;
    drop(lease);
    result
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Control {
    Local(settings_window::Control),
    Workbench(Workbench),
    Close(close::Reply),
}

#[derive(Deserialize)]
pub(crate) enum Workbench {
    #[serde(rename = "workbench")]
    Focus,
}

#[tauri::command]
pub(crate) async fn chat_window_control<R: Runtime>(
    window: WebviewWindow<R>,
    control: Control,
) -> Result<bool, String> {
    if !window.state::<Bridge>().contains(window.label()) {
        return Err(UNAVAILABLE.into());
    }
    match control {
        Control::Close(reply) => close::answer(&window, reply),
        Control::Local(action) => {
            settings_window::control_window(window, action).map_err(|_| UNAVAILABLE.into())
        }
        Control::Workbench(Workbench::Focus) => {
            crate::window_placement::reveal(window.app_handle())?;
            Ok(true)
        }
    }
}

pub(crate) fn observe<R: Runtime>(app: &AppHandle<R>, event: &AgentEvent) {
    if let Some(bridge) = app.try_state::<Bridge>() {
        bridge.observe(event);
    }
}

// The non-running mock runtime otherwise destroys both close and destroy
// directly, without the operating system's CloseRequested callback.
#[cfg(test)]
pub(crate) fn request_close<R: Runtime>(window: &WebviewWindow<R>) {
    let mut prevented = false;
    close::request(window, || prevented = true);
    assert!(prevented);
}

pub(crate) fn refresh<R: Runtime>(app: &AppHandle<R>, id: Uuid) {
    if let Some(bridge) = app.try_state::<Bridge>() {
        bridge.update(id, None);
    }
}

pub(crate) fn disconnect<R: Runtime>(app: &AppHandle<R>) {
    let Some(bridge) = app.try_state::<Bridge>() else {
        return;
    };
    for label in bridge.clear() {
        if let Some(child) = app.get_webview_window(&label) {
            let _ = child.destroy();
        }
    }
}
