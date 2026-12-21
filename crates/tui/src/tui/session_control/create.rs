//! Session settings are resolved under the active workspace and shown to the
//! user before any new chat or per-chat preference can be written.
use super::{
    announce, excerpt_host, idle, live, origin, safe_text, stale, Action, AgentMode, Dispatch,
    Host, NewSession, Reply, Review, SessionRecord, SessionTool, Step, ToolContext, ToolError,
    PRIVATE, TITLE_LIMIT,
};
use crate::{
    runtime::{NewChatModel, ReviewedDirectory},
    tui::editor::ProtectedValues,
};
use opencode_core::{
    normalize_path, permission::engine::PermissionMode, PermissionAction, PermissionEffect,
    ReasoningEffort,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    title: Option<String>,
    directory: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    prompt: Option<String>,
    #[serde(skip)]
    folder: Option<Arc<ReviewedDirectory>>,
}

#[derive(PartialEq)]
pub(super) struct Selection {
    title: String,
    mode: AgentMode,
    agent: String,
    model: NewChatModel,
    folder: Option<Arc<ReviewedDirectory>>,
    binding: idle::Binding,
    prompt: Option<String>,
}

fn private() -> ToolError {
    ToolError::InvalidInput(PRIVATE.into())
}

pub(super) fn check_directory(
    host: &Host,
    ctx: &ToolContext,
    value: &str,
) -> Result<(), ToolError> {
    if !safe_text(value, 1024) {
        return Err(private());
    }
    origin(host, ctx)?;
    let runtime = &host.runtime;
    let protected =
        excerpt_host::reference_protection(runtime, &host.secret_store).map_err(|_| stale())?;
    // Even a read-only permission dialog can reveal a secret path.
    let resolved = normalize_path(&ctx.resolve_path(value));
    for name in [value, &resolved] {
        if !safe_text(name, 4096)
            || protected.contains_diff_value(name)
            || !runtime.can_forward_verbatim(name)
        {
            return Err(private());
        }
    }
    Ok(())
}

impl Input {
    pub(super) async fn resolve(
        &mut self,
        tool: &SessionTool,
        ctx: &ToolContext,
    ) -> Result<(), ToolError> {
        let Some(name) = self
            .directory
            .as_deref()
            .or_else(|| (ctx.working_dir != ctx.workspace_root).then_some("."))
        else {
            return Ok(());
        };
        if name.len() > 4096 {
            return Err(private());
        }
        tool.exchange(ctx, |tx| Step::CheckDirectory(name.to_owned(), tx))
            .await?;
        self.folder = Some(Arc::new(ReviewedDirectory::review(ctx, name).await?));
        Ok(())
    }

    pub(super) fn review(
        &self,
        host: &Host,
        ctx: &ToolContext,
        source: &SessionRecord,
        job: u64,
        protected: &ProtectedValues,
    ) -> Result<Review, ToolError> {
        let runtime = &host.runtime;
        if !runtime.handoff_settings_current() {
            return Err(stale());
        }
        let title = self.title.as_deref().unwrap_or("New handoff");
        let requested = self.model.as_deref().unwrap_or(&runtime.model.id);
        let primary = self.agent.as_deref().unwrap_or("build");
        let (agent, mode) = match primary {
            "plan" => ("build", AgentMode::Plan),
            "explore" => ("build", AgentMode::Explore),
            agent => (agent, AgentMode::Build),
        };
        let safe = |s: &str, max| {
            safe_text(s, max)
                && !protected.contains_diff_value(s)
                && runtime.can_forward_verbatim(s)
        };
        if !safe(title, TITLE_LIMIT) || !safe(requested, 256) || !safe(primary, 64) {
            return Err(private());
        }
        let folder = self.folder.as_deref();
        if let Some(dir) = folder {
            dir.recheck(ctx)?;
        }
        let relative = folder.map_or(".", ReviewedDirectory::relative);
        if !safe(relative, 4096) {
            return Err(private());
        }
        let target = if self.prompt.is_some() {
            host.new_tab_runtime(mode)
        } else {
            host.replacement_tab_runtime(mode)
        }
        .map_err(|_| stale())?;
        let model = target.handoff_model(agent, requested)?;
        if !safe(&model.stored, 256)
            || !safe(&model.effective.id, 256)
            || !safe(&model.effective.provider, 256)
        {
            return Err(private());
        }
        let effort = model.effort.map_or("default", ReasoningEffort::as_str);
        let (action, details) = if let Some(text) = self.prompt.as_deref() {
            let payload = live::message(source.id, text);
            if !live::prompt_text(text)
                || protected.contains_diff_value(&payload)
                || !runtime.can_forward_verbatim(&payload)
            {
                return Err(private());
            }
            if runtime.permission_engine.mode() != PermissionMode::Interactive
                || runtime
                    .permission_engine
                    .evaluate(PermissionAction::Subagent, "session://start/new")
                    == PermissionEffect::Deny
                || !matches!(mode, AgentMode::Plan | AgentMode::Build)
                || target
                    .select_tab_model(&model.stored)
                    .map_err(|_| stale())?
                    .exact_primary_model(agent)
                    != Some(&model.effective)
            {
                return Err(ToolError::InvalidInput("An initial prompt needs an interactive Build, Plan or custom primary tab with the selected model available. Omit prompt to create a different chat.".into()));
            }
            (format!("Create a new {mode:?} chat and start a paid turn in a separate tab."),format!(
                "\nIt can use its permitted tools. Your draft stays unsent.\nForward this text once?\n{}",json!(payload)))
        } else {
            (
                format!("Create an empty {mode:?} chat. No prompt will be sent."),
                String::new(),
            )
        };
        let description=format!(
            "Workspace: {}\nFrom chat {}\n{action}\nTitle: {}\nPrimary agent: {}\nBase model: {}\nModel: {} / {} (effort: {effort})\nWorking directory: {}{details}",
            json!(runtime.workspace_key),source.id,json!(title),json!(agent),json!(model.stored),
            json!(model.effective.provider),json!(model.effective.id),json!(relative)
        );
        let path = if relative == "." {
            runtime.workspace_root.clone()
        } else {
            runtime.workspace_root.join(relative)
        };
        let binding = idle::Binding::capture(
            host,
            source.created_at,
            &path,
            agent,
            &model.effective,
            model.effort,
        )?;
        if protected.contains_diff_value(&description)
            || !runtime.can_forward_verbatim(&description)
        {
            return Err(private());
        }
        Ok(Review {
            job,
            owner_created_at: source.created_at,
            action: Action::Create(Box::new(self.clone())),
            resource: "session://create".into(),
            target: None,
            description,
            dispatch: Dispatch::Create(Box::new(Selection {
                title: title.to_owned(),
                mode,
                agent: agent.to_owned(),
                model,
                folder: self.folder.clone(),
                binding,
                prompt: self.prompt.clone(),
            })),
        })
    }
}

impl Selection {
    pub(super) fn apply(self, host: &mut Host, ctx: &ToolContext, reply: Reply) {
        let row = match self.save(host, ctx) {
            Ok(row) => row,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let output = announce(&host.runtime, &row, "Created");
        let Some(text) = self.prompt else {
            let _ = reply.send(Ok(output));
            return;
        };
        let id = row.id;
        let Some(stamp) = host
            .runtime
            .repository
            .review_empty_prompt(&row)
            .ok()
            .flatten()
        else {
            let _ = reply.send(Err(idle::created_error(id)));
            return;
        };
        if ctx.cancel.is_cancelled()
            || reply.is_closed()
            || host
                .runtime
                .permission_engine
                .evaluate(PermissionAction::Subagent, &format!("session://start/{id}"))
                == PermissionEffect::Deny
            || !host.state.tabs.register_handoff(&row)
        {
            let _ = reply.send(Err(idle::created_error(id)));
            return;
        }
        self.binding.initial(stamp).launch(
            host,
            ctx,
            Action::Prompt {
                session_id: id,
                text,
                queue: false,
            },
            Some(row),
            reply,
        );
    }

    fn save(&self, host: &Host, ctx: &ToolContext) -> Result<SessionRecord, ToolError> {
        let runtime = &host.runtime;
        let new = NewSession::new(&runtime.workspace_key, &self.model.stored)
            .with_title(&self.title)
            .with_mode(self.mode);
        if let Some(folder) = self.folder.as_deref() {
            folder.recheck(ctx)?;
        }
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let agent = (self.agent != "build").then_some(self.agent.as_str());
        let relative = self.folder.as_deref().map(ReviewedDirectory::relative);
        let repo = &runtime.repository;
        let row = if runtime.loaded.config.project_effort {
            repo.create_session_with_settings(&new, agent, relative)
        } else {
            repo.create_session_with_effort(
                &new,
                agent,
                relative,
                &self.model.effective.id,
                self.model.effort,
            )
        }
        .map_err(|_| stale())?;
        Ok(row)
    }
}
