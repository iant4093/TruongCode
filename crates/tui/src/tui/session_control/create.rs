//! Session settings are resolved under the active workspace and shown to the
//! user before any new chat or per-chat preference can be written.
use super::{
    announce, excerpt_host, origin, safe_text, stale, Action, AgentMode, Dispatch, Host,
    NewSession, Review, SessionRecord, SessionTool, Step, ToolContext, ToolError, ToolOutput,
    PRIVATE, TITLE_LIMIT,
};
use crate::{
    runtime::{aside::Guard, NewChatModel, ReviewedDirectory},
    tui::editor::ProtectedValues,
};
use opencode_core::{normalize_path, ReasoningEffort};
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
    credentials: Guard,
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
        let target = host.replacement_tab_runtime(mode).map_err(|_| stale())?;
        let model = target.handoff_model(agent, requested)?;
        if !safe(&model.stored, 256)
            || !safe(&model.effective.id, 256)
            || !safe(&model.effective.provider, 256)
        {
            return Err(private());
        }
        let effort = model.effort.map_or("default", ReasoningEffort::as_str);
        let description=format!(
            "Workspace: {}\nFrom chat {}\nCreate an empty {mode:?} chat. No prompt will be sent.\nTitle: {}\nPrimary agent: {}\nBase model: {}\nModel: {} / {} (effort: {effort})\nWorking directory: {}",
            json!(runtime.workspace_key),source.id,json!(title),json!(agent),json!(model.stored),
            json!(model.effective.provider),json!(model.effective.id),json!(relative)
        );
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
                credentials: Guard::new(runtime, &host.secret_store).map_err(|_| stale())?,
            })),
        })
    }
}

impl Selection {
    pub(super) fn save(self, host: &Host, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let runtime = &host.runtime;
        let new = NewSession::new(&runtime.workspace_key, &self.model.stored)
            .with_title(self.title)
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
        Ok(announce(runtime, &row, "Created"))
    }
}
