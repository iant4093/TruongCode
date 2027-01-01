//! One private settings view. Only the workbench owns persisted preferences.
//! The child receives a closed set of display values over per-window channels,
//! never a transcript, live event subscription, app state or plugin capability.
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{
    ipc::{Channel, Invoke},
    AppHandle, Manager, Runtime, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

pub(crate) const LABEL: &str = "settings";
pub(crate) const MINIMUM: [u32; 2] = [740, 520];
const CLOSED: &str = "The settings window is closed.";
const FAILED: &str = "Could not reach the settings window. Reopen it from the workbench.";
const INVALID: &str = "Invalid settings window request.";
const DENIED: &str = "This command is unavailable from this window.";
const PREFERENCE_COUNT: usize = 30;

fn valid_value(key: &str, value: &Value) -> bool {
    let one_of = |values: &[&str]| value.as_str().is_some_and(|s| values.contains(&s));
    match key {
        "colorScheme" => one_of(&["dark", "light", "system"]),
        "themePreset" => one_of(&["default", "midnight", "graphite", "warm"]),
        "uiFont" => one_of(&["system", "sans", "serif"]),
        "codeFont" => one_of(&["system", "menlo", "sfmono", "consolas", "courier"]),
        "textRendering" => one_of(&["default", "legibility", "precision", "system"]),
        "zoom" => matches!(value.as_u64(), Some(90 | 100 | 110 | 120)),
        "reduceMotion" => one_of(&["system", "on", "off"]),
        "screenReader" => one_of(&["auto", "on", "off"]),
        "timelineWidth" => one_of(&["focused", "comfortable", "wide"]),
        "turnTokens" => one_of(&["off", "summary", "detailed"]),
        "timelineShell" | "timelineEdits" => one_of(&["expanded", "separate", "grouped", "hidden"]),
        "timelineReasoning" => one_of(&["expanded", "grouped", "hidden"]),
        "timelineWorkers" | "timelineNotices" | "timelineTools" | "timelineCommentary" => {
            one_of(&["separate", "grouped", "hidden"])
        }
        "interfaceLayout" => one_of(&["side", "top", "inbox"]),
        "highReadability"
        | "pinchZoom"
        | "wrapCodeBlocks"
        | "wrapFileLines"
        | "wrapProseLines"
        | "foldUserMessages"
        | "scrollToBottomOnSubmit"
        | "rememberTranscriptPosition"
        | "findPreviews"
        | "inboxNeedsAttentionOnly"
        | "sidebarVisible"
        | "rememberChatPanels" => value.is_boolean(),
        _ => false,
    }
}

fn validate(preferences: &Value, full: bool) -> Result<(), String> {
    if preferences.as_object().is_some_and(|o| {
        !o.is_empty()
            && (!full || o.len() == PREFERENCE_COUNT)
            && o.iter().all(|(key, value)| valid_value(key, value))
    }) {
        Ok(())
    } else {
        Err(INVALID.into())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Tab {
    Layout,
    Appearance,
    Timeline,
}

#[derive(Serialize, Clone)]
pub(crate) struct Update {
    tab: Option<Tab>,
    preferences: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    Change { patch: Value },
    Open { tab: String },
}

impl Action {
    fn validate(&self) -> Result<(), String> {
        match self {
            Self::Change { patch } => validate(patch, false),
            Self::Open { tab }
                if matches!(
                    tab.as_str(),
                    "preferences"
                        | "timeline"
                        | "appearance"
                        | "notifications"
                        | "shortcuts"
                        | "providers"
                        | "models"
                        | "commands"
                        | "agents"
                        | "skills"
                        | "projects"
                        | "worktrees"
                        | "about"
                        | "server"
                        | "permissions"
                        | "mcp"
                        | "secrets"
                ) =>
            {
                Ok(())
            }
            _ => Err(INVALID.into()),
        }
    }
}

#[derive(Clone)]
struct Session {
    tab: Tab,
    preferences: Value,
    actions: Channel<Action>,
    updates: Option<Channel<Update>>,
}

impl Session {
    fn publish(&self, tab: Option<Tab>) -> Result<(), String> {
        if let Some(updates) = &self.updates {
            updates
                .send(Update {
                    tab,
                    preferences: self.preferences.clone(),
                })
                .map_err(|_| FAILED.to_owned())?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Bridge {
    // Serialize creation and retargets. Never hold a blocking lock during a
    // native window operation, which can call back into our event handlers.
    opening: tokio::sync::Mutex<()>,
    live: Mutex<Option<Session>>,
    size: Mutex<Option<(f64, f64)>>,
}

impl Bridge {
    fn session(&self) -> Result<std::sync::MutexGuard<'_, Option<Session>>, String> {
        self.live.lock().map_err(|_| FAILED.to_owned())
    }
    fn forget(&self) {
        // Channel destruction can schedule JavaScript callbacks.
        let old = self.session().ok().and_then(|mut slot| slot.take());
        drop(old);
    }
    fn refresh(&self, preferences: Value) -> Result<(), String> {
        validate(&preferences, true)?;
        let mut slot = self.session()?;
        let session = slot.as_mut().ok_or(CLOSED)?;
        session.preferences = preferences;
        let current = session.clone();
        drop(slot);
        current.publish(None)
    }
    fn subscribe(&self, updates: Channel<Update>) -> Result<(), String> {
        let mut slot = self.session()?;
        let session = slot.as_mut().ok_or(CLOSED)?;
        let old = session.updates.replace(updates);
        let current = session.clone();
        drop(slot);
        drop(old);
        current.publish(Some(current.tab))
    }
    fn forward(
        &self,
        action: Action,
        reveal: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        action.validate()?;
        let open = matches!(action, Action::Open { .. });
        let actions = self.session()?.as_ref().ok_or(CLOSED)?.actions.clone();
        actions.send(action).map_err(|_| FAILED.to_owned())?;
        if open {
            reveal()?;
        }
        Ok(())
    }
}

// Tauri's plugin ACL does not restrict a local webview's custom app
// invocations without an app manifest. Deny other labels before dispatch,
// even if a browser tab ever lands on a local URL. Window plugin commands
// accept arbitrary target labels, so the child uses only its own control API.
fn permitted(view: &str, window: &str, command: &str) -> bool {
    let child = matches!(
        command,
        "subscribe_settings_window" | "settings_window_action" | "settings_window_control"
    );
    // All three local surfaces must choose the same history storage
    // before reading any persisted UI state. No plugin access is shared.
    if command == "history_namespace" {
        return view == window
            && (view == "main" || view == LABEL || crate::chat_window::is_label(view));
    }
    let chat = crate::chat_window::child_command(command);
    view == window
        && ((view == "main" && !child && !chat)
            || (view == LABEL && child)
            || (crate::chat_window::is_label(view) && chat))
}

pub(crate) fn scoped<R: Runtime>(
    dispatch: impl Fn(Invoke<R>) -> bool + Send + Sync + 'static,
) -> impl Fn(Invoke<R>) -> bool + Send + Sync + 'static {
    move |invoke| {
        let source = invoke.message.webview_ref();
        if permitted(
            source.label(),
            source.window().label(),
            invoke.message.command(),
        ) {
            dispatch(invoke)
        } else {
            // Preserve the established diagnostic-specific refusal while
            // rejecting the request before any command arguments are read.
            let reason = match invoke.message.command() {
                "save_diagnostics_capture"
                | "open_diagnostics_capture"
                | "open_diagnostics_replay"
                | "save_diagnostics_replay"
                | "preview_support_log"
                | "save_support_log"
                | "discard_support_log" => crate::diagnostics_capture::MAIN_ONLY,
                _ => DENIED,
            };
            invoke.resolver.reject(reason);
            true
        }
    }
}

pub(crate) fn local_document(url: &tauri::Url) -> bool {
    let address = (url.scheme(), url.host_str(), url.port());
    let local = matches!(
        address,
        ("tauri", Some("localhost"), None) | ("http" | "https", Some("tauri.localhost"), None)
    ) || (cfg!(debug_assertions) && address == ("http", Some("localhost"), Some(1420)));
    local
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.path(), "" | "/" | "/index.html")
        && url.query().is_none()
        && url.fragment().is_none()
}

pub(crate) fn focus<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), String> {
    window.show().map_err(|_| FAILED)?;
    if window.is_minimized().unwrap_or(true) {
        window.unminimize().map_err(|_| FAILED)?;
    }
    window.set_focus().map_err(|_| FAILED.into())
}

fn bounded_size(size: Option<(f64, f64)>) -> (f64, f64) {
    let (width, height) = size
        .filter(|(w, h)| w.is_finite() && h.is_finite())
        .unwrap_or((954., 724.));
    (
        width.clamp(f64::from(MINIMUM[0]), 1600.),
        height.clamp(f64::from(MINIMUM[1]), 1180.),
    )
}

fn create<R: Runtime>(
    app: &AppHandle<R>,
    size: Option<(f64, f64)>,
) -> Result<WebviewWindow<R>, String> {
    let (width, height) = bounded_size(size);
    let ([width, height], [min_width, min_height]) =
        crate::window_placement::child_size(app, [width, height], MINIMUM);
    let builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()))
        .title("TruongCode Settings")
        .incognito(true)
        .inner_size(width, height)
        .min_inner_size(min_width, min_height)
        .center()
        .decorations(!cfg!(windows))
        .transparent(cfg!(windows))
        .shadow(true)
        .theme(Some(tauri::Theme::Dark))
        .disable_drag_drop_handler()
        .on_navigation(local_document)
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .on_download(|_, _| false);
    #[cfg(target_os = "macos")]
    let builder = builder
        .background_color(tauri::window::Color(0x20, 0x20, 0x20, 0xFF))
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(20., 18.));
    let window = builder
        .build()
        .map_err(|_| "Could not open a settings window.".to_owned())?;
    let handle = app.clone();
    window.on_window_event(move |event| {
        let bridge = handle.state::<Bridge>();
        match event {
            WindowEvent::Destroyed => bridge.forget(),
            WindowEvent::CloseRequested { .. } => {
                if let Some(win) = handle.get_webview_window(LABEL) {
                    if let (Ok(false), Ok(size), Ok(scale)) =
                        (win.is_maximized(), win.inner_size(), win.scale_factor())
                    {
                        if scale.is_finite() && scale > 0.0 {
                            let size = size.to_logical::<f64>(scale);
                            if let Ok(mut saved) = bridge.size.lock() {
                                *saved = Some(bounded_size(Some((size.width, size.height))));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    });
    Ok(window)
}

/// Discard both the channel and the standalone view when the main document
/// reloads or exits. Hiding the workbench to the Windows tray is not an exit.
pub(crate) fn disconnect<R: Runtime>(app: &AppHandle<R>) {
    let Some(bridge) = app.try_state::<Bridge>() else {
        return;
    };
    bridge.forget();
    if let Some(child) = app.get_webview_window(LABEL) {
        let _ = child.destroy();
    }
}

#[tauri::command]
pub(crate) async fn open_settings_window<R: Runtime>(
    app: AppHandle<R>,
    tab: Tab,
    preferences: Value,
    actions: Channel<Action>,
) -> Result<(), String> {
    validate(&preferences, true)?;
    let bridge = app.state::<Bridge>();
    let _guard = bridge.opening.lock().await;
    if app.get_webview_window("main").is_none() {
        return Err(CLOSED.into());
    }
    if let Some(window) = app.get_webview_window(LABEL) {
        crate::window_placement::recover_disconnected(&window);
        focus(&window)?;
        let mut slot = bridge.session()?;
        let active = slot.as_mut().ok_or(CLOSED)?;
        active.tab = tab;
        active.preferences = preferences;
        let old = std::mem::replace(&mut active.actions, actions);
        let current = active.clone();
        drop(slot);
        drop(old);
        return current.publish(Some(tab));
    }
    let size = bridge.size.lock().ok().and_then(|s| *s);
    *bridge.session()? = Some(Session {
        tab,
        preferences,
        actions,
        updates: None,
    });
    let child = match create(&app, size) {
        Ok(window) => window,
        Err(error) => {
            bridge.forget();
            return Err(error);
        }
    };
    if app.get_webview_window("main").is_none() || bridge.session()?.is_none() {
        disconnect(&app);
        return Err(CLOSED.into());
    }
    focus(&child).inspect_err(|_| disconnect(&app))
}

#[tauri::command]
pub(crate) async fn sync_settings_window(
    state: tauri::State<'_, Bridge>,
    preferences: Value,
) -> Result<(), String> {
    let _guard = state.opening.lock().await;
    state.refresh(preferences)
}

#[tauri::command]
pub(crate) async fn subscribe_settings_window(
    state: tauri::State<'_, Bridge>,
    updates: Channel<Update>,
) -> Result<(), String> {
    let _guard = state.opening.lock().await;
    state.subscribe(updates)
}

#[tauri::command]
pub(crate) async fn settings_window_action<R: Runtime>(
    app: AppHandle<R>,
    action: Action,
) -> Result<(), String> {
    use crate::window_placement::{reveal_main, Focus};

    let bridge = app.state::<Bridge>();
    let _guard = bridge.opening.lock().await;
    bridge.forward(action, || {
        let main = app.get_webview_window("main").ok_or(CLOSED)?;
        reveal_main(&main, Focus::Required).map_err(|_| FAILED.to_owned())
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Control {
    Drag,
    Minimize,
    ToggleMaximize,
    IsMaximized,
    Close,
}

#[tauri::command]
pub(crate) async fn settings_window_control<R: Runtime>(
    window: WebviewWindow<R>,
    control: Control,
) -> Result<bool, String> {
    if window.label() != LABEL {
        return Err(DENIED.into());
    }
    control_window(window, control)
}

pub(crate) fn control_window<R: Runtime>(
    window: WebviewWindow<R>,
    control: Control,
) -> Result<bool, String> {
    match control {
        Control::Drag => window.start_dragging(),
        Control::Minimize => window.minimize(),
        Control::ToggleMaximize => {
            if window.is_maximized().map_err(|_| FAILED)? {
                window.unmaximize().map_err(|_| FAILED)?;
                return Ok(false);
            }
            window.maximize().map_err(|_| FAILED)?;
            return Ok(true);
        }
        Control::IsMaximized => return window.is_maximized().map_err(|_| FAILED.into()),
        Control::Close => window.close(),
    }
    .map_err(|_| FAILED)?;
    Ok(false)
}

/// For workbench-only events, preserve the native application's listeners
/// and the main view. No child has the event-listen plugin capability.
pub(crate) fn workbench_target(target: &tauri::EventTarget) -> bool {
    use tauri::EventTarget;
    match target {
        EventTarget::App => true,
        EventTarget::Webview { label }
        | EventTarget::WebviewWindow { label }
        | EventTarget::Window { label }
        | EventTarget::AnyLabel { label } => label == "main",
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_delivered_open_reveals_the_workbench() {
        use tauri::ipc::InvokeResponseBody;

        let bridge = Bridge::default();
        let open = || Action::Open {
            tab: "providers".into(),
        };
        let unexpected = || -> Result<(), String> { panic!("unexpected workbench activation") };
        assert_eq!(bridge.forward(open(), unexpected).unwrap_err(), CLOSED);

        let (tx, rx) = std::sync::mpsc::channel();
        *bridge.session().unwrap() = Some(Session {
            tab: Tab::Appearance,
            preferences: Value::Null,
            updates: None,
            actions: Channel::new(move |message| {
                let InvokeResponseBody::Json(json) = message else {
                    panic!("expected a settings action");
                };
                tx.send(serde_json::from_str::<Value>(&json).unwrap())
                    .unwrap();
                Ok(())
            }),
        });
        let change = Action::Change {
            patch: serde_json::json!({"zoom":110}),
        };
        bridge.forward(change, unexpected).unwrap();
        assert_eq!(rx.try_recv().unwrap()["type"], "change");
        let invalid = Action::Open {
            tab: "unknown".into(),
        };
        assert_eq!(bridge.forward(invalid, unexpected).unwrap_err(), INVALID);
        assert!(rx.try_recv().is_err());
        let failure = bridge.forward(open(), || {
            assert_eq!(
                rx.try_recv().unwrap(),
                serde_json::json!({"type":"open","tab":"providers"})
            );
            assert!(bridge.live.try_lock().is_ok());
            Err(FAILED.into())
        });
        assert_eq!(failure.unwrap_err(), FAILED);
        assert!(rx.try_recv().is_err());

        bridge.session().unwrap().as_mut().unwrap().actions =
            Channel::new(|_| Err(tauri::Error::WindowNotFound));
        assert_eq!(bridge.forward(open(), unexpected).unwrap_err(), FAILED);
    }

    #[test]
    fn only_matched_workbench_windows_can_request_the_history_namespace() {
        let chat = "chat-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        for view in ["main", LABEL, chat] {
            assert!(permitted(view, view, "history_namespace"));
            assert!(!permitted(view, "browser", "history_namespace"));
        }
        for view in [
            "browser",
            "chat-abc",
            "chat-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "remote",
            "webview",
        ] {
            assert!(!permitted(view, view, "history_namespace"));
        }
        assert!(!permitted(chat, "main", "history_namespace"));
        assert!(!permitted("main", LABEL, "history_namespace"));
    }

    #[test]
    fn settings_window_rejects_remote_anchors_and_non_app_documents() {
        let accept = |s: &str| local_document(&tauri::Url::parse(s).unwrap());
        for url in [
            "tauri://localhost/index.html",
            "tauri://localhost/",
            "http://tauri.localhost/",
            "https://tauri.localhost/index.html",
        ] {
            assert!(accept(url), "{url}");
        }
        for url in [
            "https://example.org/index.html",
            "https://tauri.localhost.example/",
            "http://localhost:1421/",
            "tauri://user@localhost/",
            "tauri://localhost/other.html",
            "tauri://localhost/?secret",
            "tauri://localhost/#main",
            "file:///index.html",
            "about:blank",
        ] {
            assert!(!accept(url), "{url}");
        }
        assert!(!permitted("settings", "main", "settings_window_action"));
        assert!(!permitted("main", "settings", "bootstrap"));
        assert!(permitted("main", "main", "set_local_feature"));
        for view in [
            "settings",
            "browser",
            "chat-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(!permitted(view, view, "set_local_feature"));
            for command in [
                "check_update_feed",
                "install_native_update",
                "set_compaction",
                "list_mcp_app_views",
                "open_mcp_app_view",
                "pick_local_context",
                "list_local_references",
                "pick_local_reference",
                "get_reference_management",
                "add_global_reference",
                "remove_global_reference",
                "read_user_draft",
                "screen_reader_active",
            ] {
                assert!(!permitted(view, view, command));
                assert!(permitted("main", "main", command));
            }
        }
        assert_eq!(bounded_size(None), (954., 724.));
        assert_eq!(bounded_size(Some((f64::NAN, 400.))), (954., 724.));
        assert_eq!(bounded_size(Some((200., 3000.))), (740., 1180.));
    }
}
