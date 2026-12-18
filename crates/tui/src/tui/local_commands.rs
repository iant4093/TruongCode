//! Host-only slash actions. Do not add their text to provider history.
use super::{Background, Host, NoticeKind, Overlay, UserShell, Uuid};
use crate::runtime::cd;
use opencode_core::{
    provider::ReasoningEffort,
    tool::{ToolContext, ToolError},
};
use std::path::Path;

pub(super) struct VariantDefaults {
    runtime: Option<ReasoningEffort>,
    config: Option<ReasoningEffort>,
}

impl Host {
    /// Cycle the valid recent choices in a stable order. Promoting the target
    /// on each keypress would just alternate between the two newest models.
    pub(super) async fn cycle_model(&mut self, reverse: bool) {
        if self.state.busy || self.active_job.is_some() || self.state.worker_parent.is_some() {
            return;
        }
        let recent = &self.state.recent_models;
        let count = recent.len();
        let start = recent.iter().position(|id| id == &self.runtime.model.id);
        let next = (0..count).find_map(|offset| {
            let index = if reverse {
                (start.unwrap_or(0) + count - 1 - offset) % count
            } else {
                (start.map_or(0, |i| i + 1) + offset) % count
            };
            let id = &recent[index];
            if id == &self.runtime.model.id {
                return None;
            }
            let model = self.runtime.loaded.catalog.model(id)?;
            if model.provider != self.runtime.model.provider
                && self
                    .runtime
                    .loaded
                    .resolve_api_key_for_provider(&model.provider)
                    .is_err()
            {
                return None;
            }
            Some(id.clone())
        });
        if let Some(id) = next {
            self.switch_model(id, false).await;
        } else {
            // A new workspace may only have the current model in history.
            self.state.open_models();
        }
    }

    pub(super) fn open_variants(&mut self) {
        if self.state.busy || self.active_job.is_some() {
            self.state.push_notice(
                NoticeKind::Warning,
                "Wait for this turn to finish before switching reasoning effort.",
            );
            return;
        }
        let config = self.runner.config();
        let mut choices = vec![None];
        choices.extend(config.model.reasoning_efforts().into_iter().map(Some));
        if choices.len() == 1 {
            self.state.push_notice(
                NoticeKind::Info,
                "This model has no adjustable reasoning effort.",
            );
            return;
        }
        let selected = choices
            .iter()
            .position(|&item| item == config.reasoning_effort)
            .unwrap_or_default();
        self.state.overlay = Overlay::Variants {
            model: config.model.id.clone(),
            choices,
            selected,
        };
    }

    pub(super) fn restore_variant(&mut self) {
        if let Some(base) = self.variant_base.take() {
            self.runtime.reasoning_effort = base.runtime;
            self.runtime.loaded.config.reasoning_effort = base.config;
        }
    }

    pub(super) fn set_variant(&mut self, effort: Option<ReasoningEffort>) {
        let config = self.runner.config();
        if self.state.busy
            || self.active_job.is_some()
            || config.session_id != self.session_id
            || self.state.worker_parent.is_some()
        {
            self.state.push_notice(
                NoticeKind::Warning,
                "Change reasoning effort in an idle primary chat.",
            );
            return;
        }
        if effort.is_some_and(|choice| !config.model.reasoning_efforts().contains(&choice)) {
            self.state.push_notice(
                NoticeKind::Warning,
                "Unsupported reasoning effort. Use /variants to see available choices.",
            );
            return;
        }
        let Some(session) = self.current_session_record() else {
            return;
        };
        if session.workspace_path != self.runtime.workspace_key || session.parent_id.is_some() {
            return;
        }
        self.variant_base.get_or_insert(VariantDefaults {
            runtime: self.runtime.reasoning_effort,
            config: self.runtime.loaded.config.reasoning_effort,
        });
        // None means the provider default, even if the config specified an
        // effort. Never write this transient selection back to the file.
        self.runtime.reasoning_effort = effort;
        self.runtime.loaded.config.reasoning_effort = None;
        self.runner = self
            .runtime
            .runner_for_agent(&session, self.active_agent.as_deref());
        if self.runner.mode() != self.state.mode {
            self.runner.set_mode(self.state.mode);
        }
        self.state.composer.clear();
        let label = effort.map_or("Default", ReasoningEffort::label);
        self.state.push_notice(
            NoticeKind::Success,
            format!("Reasoning effort · {label} (until you switch chat, agent or model)"),
        );
    }

    pub(super) fn show_status(&mut self) {
        let config = self.runner.config();
        let model = if self.state.worker_parent.is_none() {
            format!(
                "{} · effort {}",
                config.model.id,
                config
                    .reasoning_effort
                    .map_or("Default", ReasoningEffort::label)
            )
        } else {
            format!("{} · view-only", self.state.model_id)
        };
        let totals = &self.state.tokens;
        let usage = if self.state.mini_replay.is_some() {
            "Displayed usage"
        } else {
            "Session usage"
        };
        let message = format!(
            "{} · {} · {}\n{}\n{} · {} in · {} out · {} cache read · {} cache write · ${:.5}",
            self.session_id,
            self.state.mode.as_str(),
            self.state.active_agent.as_deref().unwrap_or("default"),
            model,
            usage,
            totals.input_tokens,
            totals.output_tokens,
            totals.cache_read_tokens,
            totals.cache_write_tokens,
            totals.cost_usd
        );
        self.state.follow_latest();
        self.state.selected_tool = None;
        self.state.push_notice(NoticeKind::Info, message);
    }

    pub(super) fn start_directory_change(&mut self, session: Uuid, path: Option<String>) {
        if self.state.busy
            || self.active_job.is_some()
            || self.session_id != session
            || self.state.session_id != Some(session)
            || self.state.worker_parent.is_some()
            || self.state.user_shell != UserShell::Off
            || self.state.pending_permission.is_some()
            || self.state.pending_question.is_some()
            || self.state.pending_secret.is_some()
        {
            return;
        }
        let Some(row) = self.current_session_record() else {
            return;
        };
        if row.parent_id.is_some() || row.workspace_path != self.runtime.workspace_key {
            return;
        }
        if self.runner.is_cancelled() {
            self.rebuild_runner();
        }
        let config = self.runner.config();
        if config.session_id != session
            || self.runner.is_cancelled()
            || !config.tools.iter().any(|t| t.name() == "cd")
        {
            self.state.push_notice(
                NoticeKind::Warning,
                "The active agent does not expose the cd tool.",
            );
            return;
        }
        let repo = self.runtime.repository.clone();
        let working_dir =
            match cd::current(&repo, session, &config.workspace_root, &config.working_dir) {
                Ok(dir) => dir,
                Err(_) if path.as_ref().is_none_or(|p| Path::new(p).is_absolute()) => {
                    config.workspace_root.clone()
                }
                Err(_) => {
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "The current directory is unavailable. Use /cd --reset.",
                    );
                    return;
                }
            };
        let ctx = ToolContext {
            session_id: session,
            message_id: Uuid::new_v4(),
            call_id: format!("local-{}", Uuid::new_v4()),
            workspace_root: config.workspace_root.clone(),
            working_dir,
            agent_mode: self.runner.mode(),
            cancel: config.cancel.child_token(),
            file_tracker: config.file_tracker.clone(),
            snapshots: config.snapshots.clone(),
            lsp_client: config.lsp_client.clone(),
            permission_requester: config.permission_requester.clone(),
            events: config.events.clone(),
        };
        self.state.composer.clear();
        self.state.user_shell = UserShell::ChangingDirectory;
        self.state.followups.pause();
        self.state.busy = true;
        self.state.cancelling = false;
        self.state.follow_latest();
        self.job_seq = self.job_seq.wrapping_add(1);
        let job_id = self.job_seq;
        self.active_job = Some(job_id);
        let sender = self.bg_tx.clone();
        tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
                result = cd::manual(&repo, path, &ctx) => result,
            };
            let (kind, text) = match result {
                Ok(output) => (NoticeKind::Success, output.content),
                Err(ToolError::Cancelled) => (NoticeKind::Warning, "Directory change cancelled.".into()),
                Err(ToolError::PermissionDenied{..}) => (NoticeKind::Warning, "Directory access denied.".into()),
                Err(_) => (
                    NoticeKind::Warning,
                    "Could not change directory. Choose an existing directory inside this workspace.".into(),
                ),
            };
            let _ = sender.send(Background::UserShell {
                job_id,
                session,
                kind,
                text,
            });
        });
    }
}
