//! Host-only slash actions. Do not add their text to provider history.
use super::{Background, Host, NoticeKind, Overlay, UserShell, Uuid};
use crate::tui::state::RelativeSession;
use opencode_core::{provider::ReasoningEffort, tool::ToolError};

pub(super) struct VariantDefaults {
    runtime: Option<ReasoningEffort>,
    config: Option<ReasoningEffort>,
}

impl Host {
    /// Look up direct family members in the displayed workspace only. A
    /// finished worker may update its title, so order by creation, not use.
    pub(super) async fn open_relative(&mut self, session: Uuid, relative: RelativeSession) {
        if self.active_job.is_some()
            || self.session_id != session
            || self.state.session_id != Some(session)
            || !self.state.relative_available()
        {
            return;
        }
        let Ok(rows) = self
            .runtime
            .repository
            .list_sessions_for_workspace(&self.runtime.workspace_key, None)
        else {
            self.state
                .push_notice(NoticeKind::Warning, "Could not list workers for this chat.");
            return;
        };
        let Some(current) = rows
            .iter()
            .find(|row| row.id == session && row.parent_id == self.state.worker_parent)
        else {
            self.state.push_notice(
                NoticeKind::Warning,
                "The active chat changed. Reopen it from /sessions.",
            );
            return;
        };
        let target = match relative {
            RelativeSession::Parent => current.parent_id,
            RelativeSession::FirstChild => rows
                .iter()
                .filter(|row| row.parent_id == Some(session))
                .min_by_key(|row| (row.created_at, row.id))
                .map(|row| row.id),
            RelativeSession::PreviousSibling | RelativeSession::NextSibling => {
                let Some(parent) = current.parent_id else {
                    self.state
                        .push_notice(NoticeKind::Info, "Open the first worker with /child.");
                    return;
                };
                let mut siblings: Vec<_> = rows
                    .iter()
                    .filter(|row| row.parent_id == Some(parent))
                    .collect();
                siblings.sort_unstable_by_key(|row| (row.created_at, row.id));
                siblings
                    .iter()
                    .position(|row| row.id == session)
                    .map(|index| {
                        let count = siblings.len();
                        let step = if relative == RelativeSession::NextSibling {
                            1
                        } else {
                            count - 1
                        };
                        siblings[(index + step) % count].id
                    })
            }
        };
        let Some(target) = target
            .filter(|id| *id != session)
            .and_then(|id| rows.iter().find(|row| row.id == id))
        else {
            let message = match relative {
                RelativeSession::Parent => "The parent is unavailable in this workspace.",
                RelativeSession::FirstChild => "This chat has no workers yet.",
                _ => "This is the only worker in this chat.",
            };
            self.state.push_notice(NoticeKind::Info, message);
            return;
        };
        let repo = &self.runtime.repository;
        let Ok(messages) = super::load_replay(repo, target, self.options.mini_replay) else {
            self.state
                .push_notice(NoticeKind::Warning, "Could not load this chat.");
            return;
        };
        // Revalidate both sides before installing a view. A worker moved or
        // deleted by another client must never become a writable primary.
        if ![current, target].into_iter().all(|expected| {
            matches!(repo.get_session(expected.id), Ok(Some(ref row)) if row == expected)
        }) {
            self.state.push_notice(NoticeKind::Warning, "These chats changed. Reopen them from /sessions.");
            return;
        }
        self.activate_session(target.clone(), &messages).await;
    }

    pub(super) async fn open_skills(&mut self, query: &str) {
        use opencode_integrations::config::{load_skills, validate_skill_id_format};

        if !self
            .runner
            .config()
            .tools
            .iter()
            .any(|tool| tool.name() == "skill")
        {
            self.state.push_notice(
                NoticeKind::Info,
                "No skills available for this agent. Add .opencode/skills/<id>/SKILL.md and restart.",
            );
            return;
        }

        // Match LiveSkillTool's global/project precedence and last-known-good fallback.
        let paths = self.runtime.loaded.paths.clone();
        let live = tokio::task::spawn_blocking(move || load_skills(&paths)).await;
        let registry = match &live {
            Ok(Ok(skills)) => skills,
            _ => &self.runtime.loaded.skills,
        };
        let rows = registry
            .values()
            .filter_map(|skill| {
                // Handwritten directory names do not pass through the manager's
                // slug validation. Never paste arbitrary filenames into a prompt.
                validate_skill_id_format(&skill.id).ok()?;
                let label = [
                    &skill.name[..],
                    skill.description.as_deref().unwrap_or_default(),
                ]
                .into_iter()
                .filter(|field| !field.is_empty() && *field != skill.id)
                .collect::<Vec<_>>()
                .join(" · ")
                .chars()
                .filter(|ch| !ch.is_control())
                .take(256)
                .collect();
                Some((skill.id.clone(), label))
            })
            .collect::<Vec<_>>();
        if rows.is_empty() {
            self.state
                .push_notice(NoticeKind::Info, "No skills with mentionable IDs found.");
            return;
        }
        self.state.overlay = Overlay::Skills {
            rows,
            query: String::new(),
            matches: Vec::new(),
            selected: 0,
        };
        self.state.edit_navigation(Some(query));
    }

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

    // The CLI has already applied the explicit #effort, including #default.
    // Keep it through a reload with the same scope as a manual /variants.
    pub(crate) fn remember_launch_variant(
        &mut self,
        runtime: Option<ReasoningEffort>,
        config: Option<ReasoningEffort>,
    ) {
        self.variant_base = Some(VariantDefaults { runtime, config });
    }

    pub(super) fn restore_variant(&mut self) {
        if let Some(base) = self.variant_base.take() {
            self.runtime.reasoning_effort = base.runtime;
            self.runtime.loaded.config.reasoning_effort = base.config;
        }
    }

    pub(super) fn set_variant(&mut self, effort: Option<ReasoningEffort>, clear_draft: bool) {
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
        if clear_draft {
            self.state.composer.clear();
        }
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
        let change = match self
            .runtime
            .prepare_directory_change(&self.runner, session, path)
        {
            Ok(change) => change,
            Err(error) => {
                self.state.push_notice(NoticeKind::Warning, error);
                return;
            }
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
            let (kind, text) = match change.await {
                Ok(dir) => (NoticeKind::Success, format!("Working directory from the next step: {dir}")),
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
