//! A preview is a short-lived capability of the last completed turn in
//! the displayed main chat. There is no document cache or cross-session
//! resolver. The idle runtime often uses a different server connection.
use super::{
    load_config, AppRuntime, BridgeHandle, Inner, Message, MessagePart, PermissionAction,
    PermissionEffect, Role, RunningTurn, Runtime,
};
use crate::mcp_view;
use opencode_integrations::mcp::McpAppLink;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Weak,
};
use tokio::{
    sync::{oneshot, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

mod requests;
pub(crate) mod review;

const LIFETIME: Duration = Duration::from_secs(10 * 60);
const EXPIRED: &str = "This MCP App preview is no longer available. Run the tool again.";

/// The ordinary chat WebView only receives these public routing fields.
/// The app-only data is delivered directly to the isolated renderer.
#[derive(serde::Serialize)]
pub(crate) struct Link {
    id: Uuid,
    session_id: Uuid,
    message_id: Uuid,
    call_id: String,
    tool: String,
    server: String,
    remaining_ms: u64,
}

struct Owner {
    session: Uuid,
    created_at: i64,
    turn: Uuid,
    document: u64,
    expires: Instant,
    display: Weak<Runtime>,
    source: Arc<Runtime>,
    valid: AtomicBool,
    opening: Mutex<()>,
}

pub(super) struct Lease {
    owner: Arc<Owner>,
    // Dropping this sender wakes retirement immediately on a display change.
    _release: oneshot::Sender<()>,
    dismiss: Option<Box<dyn FnOnce() + Send>>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.owner.valid.store(false, Ordering::Release);
        if let Some(dismiss) = self.dismiss.take() {
            dismiss();
        }
    }
}

impl Lease {
    pub(super) fn owns(&self, state: &Inner) -> bool {
        let owner = &self.owner;
        !state.retired
            && !state.pending_turns.contains(&owner.session)
            && !state.running.contains_key(&owner.session)
            && state
                .runtime
                .as_ref()
                .is_some_and(|runtime| owner.display.ptr_eq(&Arc::downgrade(runtime)))
            && state.session.as_ref().is_some_and(|session| {
                session.id == owner.session
                    && session.created_at == owner.created_at
                    && session.parent_id.is_none()
                    && session.workspace_path == owner.source.workspace_key
            })
            && owner.expires > Instant::now()
    }

    pub(super) fn document(&self) -> u64 {
        self.owner.document
    }
}

pub(super) struct Release {
    expires: Instant,
    receiver: oneshot::Receiver<()>,
}

pub(super) fn retain(state: &mut Inner, turn: &RunningTurn, completed: bool) -> Option<Release> {
    if !completed || turn.command_parent.is_some() || !turn.runtime.loaded.config.mcp_app_views {
        return None;
    }
    let display = state.runtime.as_ref()?;
    if !display.loaded.config.mcp_app_views
        || turn.runtime.workspace_key != display.workspace_key
        || turn.runtime.mcp.app_views(turn.session_id).is_empty()
    {
        return None;
    }
    let (release, receiver) = oneshot::channel();
    let expires = Instant::now() + LIFETIME;
    let lease = Lease {
        owner: Arc::new(Owner {
            session: turn.session_id,
            created_at: state.session.as_ref()?.created_at,
            turn: turn.id,
            document: turn.document,
            expires,
            display: Arc::downgrade(display),
            source: turn.runtime.clone(),
            valid: AtomicBool::new(true),
            opening: Mutex::new(()),
        }),
        _release: release,
        dismiss: None,
    };
    if !lease.owns(state) {
        return None;
    }
    state.mcp_preview = Some(lease);
    Some(Release { expires, receiver })
}

/// Normal title and event forwarding grace has already elapsed. Stop the
/// bridge and LSP on time. Never keep more than one finished turn for views.
pub(super) async fn retire(
    state: Weak<Mutex<Inner>>,
    id: Uuid,
    bridge: Option<BridgeHandle>,
    runtime: Arc<Runtime>,
    release: Release,
) {
    if let Some(bridge) = bridge {
        bridge.stop().await;
    }
    runtime.lsp.shutdown().await;
    let _ = tokio::time::timeout_at(release.expires, release.receiver).await;
    if let Some(state) = state.upgrade() {
        let mut state = state.lock().await;
        if state
            .mcp_preview
            .as_ref()
            .is_some_and(|lease| lease.owner.turn == id)
        {
            state.mcp_preview = None;
        }
    }
    runtime.mcp.shutdown().await;
}

impl Owner {
    fn current(&self, app: &AppRuntime) -> bool {
        self.valid.load(Ordering::Acquire)
            && self.expires > Instant::now()
            && self.document == app.review_window.load(Ordering::Acquire)
    }

    fn paired(&self, link: &McpAppLink, call: &Message, result: &Message) -> bool {
        if call.role != Role::Assistant
            || result.role != Role::Tool
            || call.session_id != link.session_id
            || result.session_id != link.session_id
        {
            return false;
        }
        let mut calls = call.parts.iter().filter_map(|part| match part {
            MessagePart::ToolCall {
                call_id,
                name,
                arguments,
            } if call_id == &link.call_id => Some((name, arguments)),
            _ => None,
        });
        let mut results = result.parts.iter().filter(
            |part| matches!(part,MessagePart::ToolResult{call_id,..} if call_id==&link.call_id),
        );
        let (
            Some((name, args)),
            Some(MessagePart::ToolResult {
                name: returned,
                output,
                is_error: false,
                truncated: false,
                images,
                ..
            }),
        ) = (calls.next(), results.next())
        else {
            return false;
        };
        calls.next().is_none()
            && results.next().is_none()
            && name == &link.tool
            && returned == name
            && images.is_empty()
            && self.source.mcp.app_view_matches(link, args, output)
    }

    /// Explicit activation approves one read of a known result. Neither
    /// persisted denies nor a newer project restriction can be bypassed.
    fn eligible(&self) -> Option<Vec<McpAppLink>> {
        let runtime = &self.source;
        let display = self.display.upgrade()?;
        let config = load_config(&runtime.loaded.paths).ok()?;
        if !config.mcp_app_views
            || config.permissions != runtime.loaded.config.permissions
            || config.permissions != display.loaded.config.permissions
        {
            return None;
        }
        let links = runtime.mcp.app_views(self.session);
        if links.is_empty() {
            return Some(links);
        }
        // Multiple calls from one model step share a result row. Retain just
        // the current exchange while checking that step.
        let mut last: Option<(Message, Message)> = None;
        Some(
            links
                .into_iter()
                .filter(|link| {
                    let Some(server) = config.mcp_server(&link.server) else {
                        return false;
                    };
                    let Some(target) = runtime.mcp.app_view_target(link) else {
                        return false;
                    };
                    [runtime, &display].into_iter().all(|rt| {
                        server.enabled
                            && rt.loaded.config.mcp_server(&link.server) == Some(server)
                            && rt
                                .permission_engine
                                .evaluate(PermissionAction::Read, &target)
                                != PermissionEffect::Deny
                            && rt
                                .permission_engine
                                .evaluate(PermissionAction::Mcp, &link.tool)
                                != PermissionEffect::Deny
                    }) && {
                        if last
                            .as_ref()
                            .is_none_or(|(call, _)| call.id != link.message_id)
                        {
                            last = runtime
                                .repository
                                .current_tool_exchange(
                                    &runtime.workspace_key,
                                    self.session,
                                    self.created_at,
                                    link.message_id,
                                )
                                .ok()
                                .flatten();
                        }
                        last.as_ref()
                            .is_some_and(|(call, result)| self.paired(link, call, result))
                    }
                })
                .collect(),
        )
    }

    async fn links(self: &Arc<Self>) -> Option<Vec<McpAppLink>> {
        let owner = self.clone();
        tokio::task::spawn_blocking(move || owner.eligible())
            .await
            .ok()?
    }
}

impl AppRuntime {
    async fn preview_owner(&self, session: Uuid) -> Option<Arc<Owner>> {
        let state = self.inner.lock().await;
        let lease = state.mcp_preview.as_ref()?;
        (lease.owner.session == session
            && lease.owns(&state)
            && lease.owner.current(self)
            && !state.transitioning
            && !state.display_switching
            && !state.busy)
            .then(|| lease.owner.clone())
    }

    pub(crate) async fn list_mcp_app_views(&self, session: Uuid) -> Vec<Link> {
        let Some(owner) = self.preview_owner(session).await else {
            return Vec::new();
        };
        let links = owner.links().await.unwrap_or_default();
        if !self
            .preview_owner(session)
            .await
            .is_some_and(|live| Arc::ptr_eq(&live, &owner))
        {
            return Vec::new();
        }
        let remaining_ms = owner
            .expires
            .saturating_duration_since(Instant::now())
            .as_millis() as u64;
        links
            .into_iter()
            .map(|link| Link {
                id: link.id,
                session_id: link.session_id,
                message_id: link.message_id,
                call_id: link.call_id,
                tool: link.tool,
                server: link.server,
                remaining_ms,
            })
            .collect()
    }

    pub(crate) async fn open_mcp_app_view<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        session: Uuid,
        id: Uuid,
    ) -> Result<(), String> {
        self.open_app_preview(app, session, id, None).await
    }

    pub(crate) async fn open_app_preview<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        session: Uuid,
        id: Uuid,
        notices: Option<tauri::ipc::Channel<review::Notice>>,
    ) -> Result<(), String> {
        let owner = self.preview_owner(session).await.ok_or(EXPIRED)?;
        let _flight = owner
            .opening
            .try_lock()
            .map_err(|_| "A preview is already opening.")?;
        let link = owner
            .links()
            .await
            .and_then(|links| links.into_iter().find(|item| item.id == id))
            .ok_or(EXPIRED)?;
        if !self
            .preview_owner(session)
            .await
            .is_some_and(|live| Arc::ptr_eq(&live, &owner))
        {
            return Err(EXPIRED.into());
        }
        let document = owner
            .source
            .mcp
            .read_app_view(&link)
            .await
            .map_err(|_| EXPIRED)?;
        if !owner
            .links()
            .await
            .is_some_and(|links| links.contains(&link))
            || !self
                .preview_owner(session)
                .await
                .is_some_and(|live| Arc::ptr_eq(&live, &owner))
        {
            return Err(EXPIRED.into());
        }
        let review = notices.map(|channel| review::Review::new(self, &owner, link, channel));
        let label = mcp_view::open(
            app,
            mcp_view::Payload {
                html: document.html,
                input: document.input,
                result: document.result,
            },
            &|| owner.current(self),
            review,
        )?;
        let mut state = self.inner.lock().await;
        let handle = app.clone();
        if !state.transitioning && !state.display_switching && owner.current(self) {
            if let Some(lease) = state
                .mcp_preview
                .as_mut()
                .filter(|lease| Arc::ptr_eq(&lease.owner, &owner))
            {
                lease.dismiss = Some(Box::new(move || mcp_view::dismiss(&handle, &label)));
                return Ok(());
            }
        }
        mcp_view::dismiss(app, &label);
        Err(EXPIRED.into())
    }
}
