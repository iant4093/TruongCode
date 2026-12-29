//! Host-only slash actions. Do not add their text to provider history.
use super::{Background, Host, NoticeKind, Overlay, UserShell, Uuid};
use crate::tui::state::RelativeSession;
use opencode_core::{provider::ReasoningEffort, tool::ToolError};

pub(super) enum VariantDefaults {
    // The runner reads this preference from the session repository.
    Saved {
        explicit: bool,
    },
    // An explicit launch flag or a manual override of a project setting.
    Temporary {
        runtime: Option<ReasoningEffort>,
        config: Option<ReasoningEffort>,
        explicit: bool,
    },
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

    fn skills_available(&self) -> bool {
        if !self.primary_route_current() || self.runner.config().model.supports_tools == Some(false)
        {
            return false;
        }
        self.active_agent.as_deref().is_none_or(|agent| {
            self.runtime
                .custom_primary_agent(agent)
                .is_some_and(|primary| {
                    crate::runtime::primary_tool_allowed(
                        &primary.definition.tools,
                        opencode_tools::skill::SKILL_TOOL_NAME,
                    )
                })
        })
    }

    // A runner started before the first skill was added may have no loader.
    // Consult its actual model, agent policy and read permissions, then
    // load fresh definitions without falling back to the boot registry.
    async fn picker_skills(
        &self,
    ) -> Option<std::collections::BTreeMap<String, opencode_integrations::config::SkillDefinition>>
    {
        if !self.skills_available() {
            return Some(Default::default());
        }
        let paths = self.runtime.loaded.paths.clone();
        let policy = self.runner.config().permission_requester.clone();
        let current = self.directory_policy();
        let still_current = self.directory_policy();
        tokio::task::spawn_blocking(move || {
            use opencode_integrations::config::{load_skills, valid_skill_mention_id};
            if !current() {
                return None;
            }
            let mut skills = load_skills(&paths).ok()?;
            if !still_current() {
                return None;
            }
            skills.retain(|id, skill| {
                valid_skill_mention_id(id)
                    && !opencode_tools::skill::skill_denied(policy.as_ref(), id, &skill.path)
            });
            Some(skills)
        })
        .await
        .ok()
        .flatten()
    }

    pub(super) async fn open_skills(&mut self, query: &str) {
        use crate::tui::navigation::{skill_label, SkillMenu};
        if self.active_job.is_none() && (self.runner.is_cancelled() || self.mcp_runner_stale()) {
            self.rebuild_runner();
        }
        let mut menu = SkillMenu::new(&self.state);
        let Some(registry) = self.picker_skills().await else {
            self.state.push_notice(
                NoticeKind::Warning,
                "Could not load skills. Check files and access, then use /reload.",
            );
            return;
        };
        let remote = self.picker_remote_skills();
        if (registry.is_empty() && remote.is_none())
            || !self.skills_available()
            || !menu.current(&self.state)
        {
            self.state.push_notice(
                NoticeKind::Info,
                "No skills available for this agent. Add .opencode/skills/<id>/SKILL.md or check access.",
            );
            return;
        }
        let mut rows = registry
            .values()
            .map(|skill| {
                menu.remember(skill);
                (skill.id.clone(), skill_label(skill))
            })
            .collect();
        menu.append_remote(remote, &mut rows);
        let filter = menu.filter().unwrap_or(query).to_owned();
        self.state.skill_menu = Some(Box::new(menu));
        self.state.overlay = Overlay::Skills {
            rows,
            query: String::new(),
            matches: Vec::new(),
            selected: 0,
        };
        self.state.edit_navigation(Some(&filter));
    }

    // Discovery reads the already negotiated listing only. Bind it to
    // the same chat and agent used for the local skill loader. A server
    // reusing a name after reconnection cannot inherit the selection.
    fn picker_remote_skills(&self) -> Option<crate::tui::navigation::RemoteSkills> {
        let sources = self.runtime.mcp.skill_sources();
        let composer = &self.state.composer;
        if sources.is_empty()
            || self.state.directory_blurred
            || !self.skills_available()
            || !composer.reference_origin()
            || !composer.skill_completion_available(composer.cursor()..composer.cursor())
            || !self
                .prompt_owner(self.session_id)
                .is_some_and(|row| self.visible_copy_owner(&row))
        {
            return None;
        }
        let ids = self
            .runtime
            .mcp_skill_mentions(self.active_agent.as_deref());
        let listing = crate::tui::navigation::RemoteSkills::checked(sources, ids)?;
        (self.runtime.handoff_settings_current()
            && self.runtime.mcp.skill_sources() == listing.sources)
            .then_some(listing)
    }

    pub(super) async fn insert_checked_skill(&mut self, ticket: Uuid, index: usize) {
        let Some(menu) = self
            .state
            .skill_menu
            .as_ref()
            .filter(|m| m.ticket == ticket && m.focused)
        else {
            return;
        };
        let Overlay::Skills {
            matches,
            selected,
            rows,
            ..
        } = &self.state.overlay
        else {
            return;
        };
        if matches.get(*selected) != Some(&index) {
            return;
        }
        let Some((id, label)) = rows.get(index) else {
            return;
        };
        let id = id.clone();
        let valid = menu.current(&self.state)
            && self.picker_skills().await.is_some_and(|skills| {
                if let Some((expected, server)) = menu.remote_row(index) {
                    &id == expected
                        && *label == format!("MCP {server}")
                        && menu.pointer.complete(&self.state)
                        && self.picker_remote_skills() == menu.remote
                } else {
                    skills.get(&id).is_some_and(|skill| {
                        menu.unchanged(index, skill)
                            && crate::tui::navigation::skill_label(skill) == *label
                    })
                }
            })
            && self.skills_available()
            && menu.current(&self.state)
            && (menu.remote_row(index).is_none()
                || menu
                    .remote
                    .as_ref()
                    .is_some_and(|listing| self.runtime.mcp.skill_sources() == listing.sources));
        if valid {
            self.state.insert_skill(id);
        } else {
            self.state.close_overlay();
            self.state.suppress_repeat = true;
            self.state.push_notice(
                NoticeKind::Warning,
                "Skill or access changed. Reopen /skills.",
            );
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

    // A launch suffix is scoped to this chat, including explicit #default.
    pub(crate) fn remember_launch_variant(
        &mut self,
        runtime: Option<ReasoningEffort>,
        config: Option<ReasoningEffort>,
    ) {
        self.runtime.explicit_variant = true;
        self.variant_base = Some(VariantDefaults::Temporary {
            runtime,
            config,
            explicit: false,
        });
    }

    pub(super) fn restore_variant(&mut self) {
        match self.variant_base.take() {
            Some(VariantDefaults::Temporary {
                runtime,
                config,
                explicit,
            }) => {
                self.runtime.reasoning_effort = runtime;
                self.runtime.loaded.config.reasoning_effort = config;
                self.runtime.explicit_variant = explicit;
            }
            Some(VariantDefaults::Saved { explicit }) => self.runtime.explicit_variant = explicit,
            None => {}
        }
    }

    // An explicit in-program runtime preference resumes when we leave this
    // chat. Until then the repository owns the current selection.
    fn use_saved_variant(&mut self) {
        self.variant_base = Some(VariantDefaults::Saved {
            explicit: self.runtime.explicit_variant,
        });
        self.runtime.explicit_variant = false;
    }

    fn temporary_variant(&mut self, effort: Option<ReasoningEffort>) {
        if !matches!(self.variant_base, Some(VariantDefaults::Temporary { .. })) {
            self.variant_base = Some(VariantDefaults::Temporary {
                runtime: self.runtime.reasoning_effort,
                config: self.runtime.loaded.config.reasoning_effort,
                explicit: self.runtime.explicit_variant,
            });
        }
        self.runtime.explicit_variant = true;
        self.runtime.reasoning_effort = effort;
        self.runtime.loaded.config.reasoning_effort = None;
    }

    // Rebuilding a workspace can read selections. It must never save a
    // temporary override or turn a project default into a chat preference.
    pub(super) fn reload_variant(&mut self, previous: &Host) -> bool {
        match previous.variant_base {
            Some(VariantDefaults::Temporary { .. }) => {
                let effort = previous.runtime.reasoning_effort;
                let model = &self.runner.config().model;
                if self.session_id != previous.session_id
                    || self.active_agent != previous.active_agent
                    || model.id != previous.runner.config().model.id
                    || effort.is_some_and(|choice| !model.reasoning_efforts().contains(&choice))
                {
                    return false;
                }
                let Some(session) = self.prompt_owner(self.session_id) else {
                    return false;
                };
                self.temporary_variant(effort);
                self.runner = self
                    .runtime
                    .runner_for_agent(&session, self.active_agent.as_deref());
            }
            Some(VariantDefaults::Saved { .. }) => self.use_saved_variant(),
            None => {}
        }
        true
    }

    /// The model and its effort have already committed together. A
    /// project preference always keeps the override in the current tab.
    pub(super) fn activate_picked_effort(&mut self, effort: Option<ReasoningEffort>) {
        if self.runtime.loaded.config.project_effort {
            self.temporary_variant(effort);
        } else {
            self.restore_variant();
            self.use_saved_variant();
        }
    }

    pub(super) fn set_variant(&mut self, effort: Option<ReasoningEffort>, clear_draft: bool) {
        if self.state.overlay.is_modal() || !self.model_owner(self.session_id) {
            self.state.push_notice(
                NoticeKind::Warning,
                "Change reasoning effort in an idle primary chat.",
            );
            return;
        }
        let Some(session) = self.prompt_owner(self.session_id) else {
            return;
        };
        let config = self.runner.config();
        let effective = match self.active_agent.as_deref() {
            Some(name) => self
                .runtime
                .custom_primary_agent(name)
                .map(|entry| &entry.model),
            None => Some(&self.runtime.model),
        };
        if session.model_id != self.runtime.model.id || effective != Some(&config.model) {
            self.state.push_notice(
                NoticeKind::Warning,
                "The active model changed. Reopen this chat.",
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
        let scope = if self.runtime.loaded.config.project_effort {
            self.temporary_variant(effort);
            "temporary project override"
        } else {
            let agent = self.active_agent.as_deref().unwrap_or("build");
            if self
                .runtime
                .repository
                .set_session_effort(&session, agent, &config.model.id, effort)
                .is_err()
            {
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Could not save reasoning effort. Reopen this chat and try again.",
                );
                return;
            }
            // Restore the runtime's real defaults before resolving the saved
            // choice so command workers and model overrides cannot inherit it.
            self.restore_variant();
            self.use_saved_variant();
            "saved for this chat and agent"
        };
        self.runner = self
            .runtime
            .runner_for_agent(&session, self.active_agent.as_deref());
        if clear_draft {
            self.state.composer.clear();
        }
        let label = effort.map_or("Default", ReasoningEffort::label);
        self.state.push_notice(
            NoticeKind::Success,
            format!("Reasoning effort · {label} ({scope})"),
        );
    }

    pub(super) fn show_status(&mut self) {
        if self.state.session_id != Some(self.session_id)
            || self.state.active_agent != self.active_agent
            || self.state.workspace_root != self.runtime.workspace_root
        {
            return;
        }
        self.state.bind_usage(&self.runner);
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
        let model = if self.state.auto_approve {
            format!(
                "{model} · Auto-approval enabled for this workspace. Explicit denials still apply."
            )
        } else {
            model
        };
        let message = format!(
            "{} · {} · {}\n{model}\n{}{}\n/status history · inspect steps and jump to replies",
            self.session_id,
            self.state.mode.as_str(),
            self.state.active_agent.as_deref().unwrap_or("default"),
            self.state.usage_details(),
            self.mcp_status_summary(),
        );
        self.state.follow_latest();
        self.state.selected_tool = None;
        self.state.push_notice(NoticeKind::Info, message);
    }

    // The session may have changed while a read prompt was waiting. Do
    // not let cancellation recovery write the old mode back into that row.
    pub(super) fn directory_runner_owner(&mut self) -> Option<super::SessionRecord> {
        let row = self.prompt_owner(self.session_id)?;
        if !self.directory_owner() || !self.directory_policy_current() {
            return None;
        }
        if self.runner.is_cancelled() {
            if self.prompt_owner(self.session_id)? != row {
                return None;
            }
            self.refresh_reviewed_runner(&row);
        }
        self.local_owner().filter(|current| *current == row)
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
        if !self.state.owns_directory_argument(path.as_deref()) {
            self.state.push_notice(
                NoticeKind::Warning,
                "Type /cd directly and add a path, or choose a directory and press Enter.",
            );
            return;
        }
        let Some(row) = self.directory_runner_owner() else {
            self.state.push_notice(
                NoticeKind::Warning,
                "The active chat changed. Reopen it before changing directory.",
            );
            return;
        };
        let Ok(path) = self.directory_argument(session, path) else {
            self.state.push_notice(
                NoticeKind::Warning,
                "The selected directory changed. Choose it again or enter a different path.",
            );
            return;
        };
        let change = match self.runtime.prepare_directory_change(
            &self.runner,
            &row,
            self.active_agent.as_deref(),
            path,
        ) {
            Ok(_) if !self.workspace_identity_matches() => {
                self.state.push_notice(
                    NoticeKind::Warning,
                    "The project changed. Reopen it before changing directory.",
                );
                return;
            }
            Ok(change) => {
                self.directory_access = change.access;
                change.execute
            }
            Err(error) => {
                self.state.push_notice(NoticeKind::Warning, error);
                return;
            }
        };
        self.state.composer.clear();
        self.directory_redo = self.reserve_turn_redo().map(Box::new);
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
