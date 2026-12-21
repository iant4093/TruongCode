//! A new paid turn and a steer are different grants. A tab that becomes
//! idle after a steer was reviewed must never inherit that grant.
use super::{
    live::{message, prompt_text},
    primary, safe_text, stale, Action, Dispatch, Host, Reply, Review, SessionRecord, ToolContext,
    ToolError, ToolOutput, PRIVATE, TITLE_LIMIT,
};
use crate::runtime::aside::{settings_current, Guard};
use crate::tui::{
    app::{workspace_host::directory_id, TurnSource},
    editor::ProtectedValues,
    workspace::DirectoryId,
};
use opencode_core::{
    agent::AgentError, normalize_path, permission::engine::PermissionMode, AgentEvent, MessagePart,
    ReasoningEffort,
};
use serde_json::json;
use std::sync::{Arc, Mutex, Weak};
use uuid::Uuid;

struct Foreground(Weak<()>);

impl PartialEq for Foreground {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

#[derive(PartialEq)]
pub(super) struct Start {
    pub(super) stamp: Uuid,
    binding: Binding,
    created: bool,
}

#[derive(PartialEq)]
pub(super) struct Binding {
    foreground: Foreground,
    credentials: Guard,
    origin_created_at: i64,
    directory: DirectoryId,
    generation: u64,
    agent: String,
    model: Arc<opencode_core::ModelSpec>,
    effort: Option<ReasoningEffort>,
}

impl Binding {
    pub(super) fn capture(
        host: &Host,
        origin_created_at: i64,
        path: &std::path::Path,
        agent: &str,
        model: &opencode_core::ModelSpec,
        effort: Option<ReasoningEffort>,
    ) -> Result<Self, ToolError> {
        Ok(Self {
            foreground: Foreground(Arc::downgrade(&host.checkout_owner)),
            credentials: Guard::new(&host.runtime, &host.secret_store).map_err(|_| stale())?,
            origin_created_at,
            directory: directory_id(path).map_err(|_| stale())?,
            generation: host.runtime.mcp.tool_generation(),
            agent: agent.to_owned(),
            model: Arc::new(model.clone()),
            effort,
        })
    }

    pub(super) fn initial(self, stamp: Uuid) -> Start {
        Start {
            binding: self,
            stamp,
            created: true,
        }
    }
}

pub(super) fn review(
    host: &Host,
    source: &SessionRecord,
    job: u64,
    id: Uuid,
    text: &str,
    protected: &ProtectedValues,
    after_turn: bool,
) -> Result<Review, ToolError> {
    let runtime = &host.runtime;
    let row = primary(runtime, id)?;
    let waiting = after_turn && host.live_tabs.contains_key(&id);
    if id == source.id
        || runtime.permission_engine.mode() != PermissionMode::Interactive
        || !settings_current(&runtime.loaded)
        || !host.live_tab_target(&row)
        || !waiting
            && (host.live_tabs.contains_key(&id) || host.state.tabs.running.contains_key(&id))
        || !host.state.tabs.find(id).is_some_and(|t| t.owns(&row))
        || host.state.followups.waiting(id)
        || runtime.model.retirement_notice().is_some()
    {
        return Err(ToolError::InvalidInput(
            "Choose another open primary chat here with no pending queue.".into(),
        ));
    }
    let repo = &runtime.repository;
    let stamp = repo
        .review_prompt(&row)
        .map_err(|_| stale())?
        .ok_or_else(stale)?;
    let path =
        crate::runtime::cd::current(repo, id, &runtime.workspace_root, &runtime.workspace_root)?;
    let directory = normalize_path(&path);
    let next = if waiting {
        host.replacement_tab_runtime(row.mode)
    } else {
        host.new_tab_runtime(row.mode)
    }
    .map_err(|_| stale())?
    .select_tab_model(&row.model_id)
    .map_err(|_| stale())?;
    let selection = repo.get_session_agent(id).map_err(|_| stale())?;
    let agent = selection.as_deref().unwrap_or("build");
    let model = next.exact_primary_model(agent).ok_or_else(stale)?;
    if selection.is_some() && next.custom_primary_agent(agent).is_none()
        || next.handoff_model(agent, &row.model_id)?.effective != *model
    {
        return Err(stale());
    }
    let effort = next.chat_effort(Some(&row), agent, model);
    let payload = message(source.id, text);
    let safe = |s: &str, limit| {
        safe_text(s, limit) && !protected.contains(s) && runtime.can_forward_verbatim(s)
    };
    if !prompt_text(text)
        || protected.contains(&payload)
        || !runtime.can_forward_verbatim(&payload)
        || !safe(agent, 64)
        || !safe(&row.model_id, 256)
        || !safe(&model.id, 256)
        || !safe(&model.provider, 256)
        || !safe(&directory, 4096)
        || !row.title.is_empty() && !safe(&row.title, TITLE_LIMIT)
    {
        return Err(ToolError::InvalidInput(PRIVATE.into()));
    }
    let label = effort.map_or_else(|| "provider default".into(), |e| format!("{e:?}"));
    let (recipient, delay) = if after_turn {
        ("running", "Wait up to 90 seconds for this turn to finish successfully. Switching tabs, a pending question or a new permission request cancels delivery.\n")
    } else {
        ("idle", "")
    };
    let description = format!(
        "Workspace: {}\nFrom chat {}\nTo {recipient} chat {} {}\nPrimary agent: {}\nBase model: {}\nModel: {} / {} ({:?}, effort: {label})\nWorking directory: {}\n{delay}Start a new paid turn in that tab? It can use its existing history and permitted tools. Any draft stays unsent.\nForward this text?\n{}",
        json!(runtime.workspace_key),
        source.id, id, json!(row.title),json!(agent),json!(row.model_id),
        json!(model.provider), json!(model.id), row.mode,
        json!(directory),json!(payload),
    );
    if protected.contains(&description) || !runtime.can_forward_verbatim(&description) {
        return Err(ToolError::InvalidInput(PRIVATE.into()));
    }
    if !repo.chat_window_review_matches(id, stamp).unwrap_or(false) {
        return Err(stale());
    }
    Ok(Review {
        job,
        owner_created_at: source.created_at,
        action: Action::Prompt {
            session_id: id,
            text: text.to_owned(),
            queue: after_turn,
        },
        resource: format!("session://start/{id}"),
        target: Some(row),
        description,
        dispatch: Dispatch::Idle(Start {
            stamp,
            created: false,
            binding: Binding::capture(host, source.created_at, &path, agent, model, effort)?,
        }),
    })
}

pub(super) fn created_error(id: Uuid) -> ToolError {
    ToolError::InvalidInput(format!("Created chat {id}, but could not confirm its first prompt. Check the chat before retrying."))
}

// Once the new row exists, even an early failure or task cancellation
// must not tell the caller that the approved creation never took place.
struct Receipt {
    channel: Option<Reply>,
    created: Option<Uuid>,
}
impl Drop for Receipt {
    fn drop(&mut self) {
        if let Some(tx) = self.channel.take() {
            let _ = tx.send(Err(self.created.map_or_else(stale, created_error)));
        }
    }
}

impl Start {
    fn open(&self, host: &Host, row: &SessionRecord) -> Result<Box<Host>, ToolError> {
        let peer = host.new_tab_host(Some(row)).map_err(|_| stale())?;
        if !peer.live_owner_matches(row)
            || !peer.state.tab_idle()
            || peer.state.has_files()
            || peer.mcp_runner_stale()
            || peer.runner_mcp_generation != self.binding.generation
            || peer.runtime.permission_engine.mode() != PermissionMode::Interactive
            || peer.runner.config().reasoning_effort != self.binding.effort
            || peer.runner.config().model != *self.binding.model
            || peer.state.active_agent_label() != self.binding.agent
            || peer.runtime.exact_primary_model(&self.binding.agent)
                != Some(self.binding.model.as_ref())
            || primary(&peer.runtime, row.id)? != *row
            || !peer
                .runtime
                .repository
                .chat_window_review_matches(row.id, self.stamp)
                .unwrap_or(false)
        {
            return Err(stale());
        }
        Ok(peer)
    }

    pub(super) fn launch(
        self,
        host: &mut Host,
        ctx: &ToolContext,
        action: Action,
        target: Option<SessionRecord>,
        reply: Reply,
    ) {
        let (
            Action::Prompt {
                session_id: id,
                text,
                ..
            },
            Some(row),
        ) = (action, target)
        else {
            let _ = reply.send(Err(stale()));
            return;
        };
        let reply = Receipt {
            channel: Some(reply),
            created: self.created.then_some(id),
        };
        let Ok(mut peer) = self.open(host, &row) else {
            return;
        };
        let payload = message(ctx.session_id, &text);
        let cancelled = ctx.cancel.clone();
        let runtime = &peer.runtime;
        let repo = runtime.repository.clone();
        let root = runtime.workspace_root.clone();
        let mcp = runtime.mcp.clone();
        let events = runtime.events.clone();
        let history = runtime.snapshot_history.clone();
        let manager = runtime.snapshot_manager.clone();
        let source_id = host.session_id;
        let secret_store = peer.secret_store.clone();
        let reply = Mutex::new(Some((reply, runtime.loaded.clone())));
        // The caller only gets a success receipt for a persisted prompt.
        // Closing the caller first cancels the proposal. After persistence,
        // the two running chats have fully independent cancellation.
        let source = TurnSource::Reviewed(Box::new(move |prompt| {
            let failed = || {
                AgentError::Storage("The chat changed before delivery. No prompt was sent.".into())
            };
            let (mut receipt, loaded) = reply
                .lock()
                .map_err(|_| failed())?
                .take()
                .ok_or_else(failed)?;
            let [MessagePart::Text { text }] = prompt.parts.as_slice() else {
                return Err(failed());
            };
            // Another process can disable handoffs, archive the origin
            // or rotate a secret while a long transcript is loading.
            let credentials =
                Guard::snapshot(&loaded, &root, &secret_store).map_err(|_| failed())?;
            let path =
                crate::runtime::cd::current(&repo, id, &root, &root).map_err(|_| failed())?;
            if !loaded.config.terminal_session_control
                || !settings_current(&loaded)
                || credentials != self.binding.credentials
                || !credentials.safe(text)
                || self.binding.foreground.0.strong_count() == 0
                || !repo.unarchived_session_owners(&[source_id],false).is_ok_and(|owners| {
                    matches!(owners.as_slice(), [(owner,path,created)] if *owner==source_id && path==&row.workspace_path && *created==self.binding.origin_created_at)
                })
                || directory_id(&path).ok()!=Some(self.binding.directory)
                || mcp.tool_generation()!=self.binding.generation
                || cancelled.is_cancelled()
                || receipt.channel.as_ref().is_none_or(Reply::is_closed)
                || !repo.append_reviewed_prompt(&row,self.stamp,prompt).map_err(|_|failed())? {
                return Err(failed());
            }
            history.invalidate_redo(&manager, id);
            events.publish(AgentEvent::ExternalPrompt {
                session_id: id,
                message_id: prompt.id,
                workspace_path: row.workspace_path.clone(),
                text: text.clone(),
            });
            if let Some(tx) = receipt.channel.take() {
                let mut result = ToolOutput::text(if self.created {
                    format!("Created chat {id} and started its initial turn.")
                } else {
                    format!("Started a new turn in chat {id}.")
                });
                result.metadata = json!({"session_id":id});
                let _ = tx.send(Ok(result));
            }
            Ok(())
        }));
        peer.start_turn(payload, source);
        host.state.tabs.running.insert(id, peer.activity());
        host.live_tabs.insert(id, peer);
    }
}
