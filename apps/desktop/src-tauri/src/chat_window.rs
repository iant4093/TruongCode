//! Independent, session-bound readers. No plugin grants, transcript selectors,
//! global event subscriptions or arbitrary window label parameters are exposed.
mod registry;
pub(crate) use registry::Bridge;

use std::sync::Arc;

use opencode_core::{AgentEvent, AgentMode};
use opencode_storage::repository::{ChatWindowHistory, ChatWindowMessage};
use serde::{Deserialize, Serialize};
use tauri::{
    ipc::Channel, AppHandle, Manager, Runtime, State, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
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
    model_id: String,
    mode: AgentMode,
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
        "read_chat_window" | "subscribe_chat_window" | "chat_window_control"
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

fn create<R: Runtime>(app: &AppHandle<R>, label: &str) -> tauri::Result<WebviewWindow<R>> {
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App("index.html".into()))
        .title("TruongCode")
        .incognito(true)
        .visible(false)
        .inner_size(780., 780.)
        .min_inner_size(480., 360.)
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
    let app = app.clone();
    let key = label.to_owned();
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            if let Some(registry) = app.try_state::<Bridge>() {
                registry.remove(&key);
            }
        }
    });
    Ok(window)
}

#[tauri::command]
pub(crate) async fn open_chat_window<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    session_id: Uuid,
    workspace_path: String,
    created_at: i64,
) -> Result<(), String> {
    let bridge = app.state::<Bridge>();
    let _open = bridge.opening.lock().await;
    if app.get_webview_window("main").is_none() {
        return Err(UNAVAILABLE.into());
    }
    let owner = Owner {
        id: session_id,
        workspace: workspace_path,
        created_at,
    };
    state.check_window_origin(&owner).await?;
    if let Some(label) = bridge.find(&owner)? {
        if let Some(child) = app.get_webview_window(&label) {
            return settings_window::focus(&child).map_err(|_| FAILED.to_owned());
        }
        bridge.remove(&label);
    }
    let label = bridge.insert(owner.clone())?;
    let child = match create(&app, &label) {
        Ok(value) => value,
        Err(_) => {
            bridge.remove(&label);
            return Err(FAILED.into());
        }
    };
    // Building a window can yield to workbench navigation or closure.
    if !bridge.contains(&label)
        || state.check_window_origin(&owner).await.is_err()
        || settings_window::focus(&child).is_err()
    {
        bridge.remove(&label);
        let _ = child.destroy();
        return Err(UNAVAILABLE.into());
    }
    Ok(())
}

async fn read<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, Arc<AppRuntime>>,
    updates: Option<Channel<()>>,
) -> Result<Snapshot, String> {
    let bridge = window.state::<Bridge>();
    let (owner, live) = bridge.read(window.label(), updates)?;
    let snapshot = state.chat_window_snapshot(&owner, live).await?;
    if !bridge.contains(window.label()) {
        return Err(UNAVAILABLE.into());
    }
    Ok(snapshot)
}

#[tauri::command]
pub(crate) async fn subscribe_chat_window<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, Arc<AppRuntime>>,
    updates: Channel<()>,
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

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Control {
    Local(settings_window::Control),
    Workbench(Workbench),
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
