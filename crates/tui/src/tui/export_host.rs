//! Export only the displayed conversation to a reviewed local location.
//! The final save must correspond to the exact text the user reviewed.
use crate::runtime::{canonicalize_workspace, strip_verbatim_prefix};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::PermissionAction;
use opencode_tools::path_guard::{guard_workspace_path, protected_component, DenyFilter};
use std::path::PathBuf;
use uuid::Uuid;

use super::{Guard, Host, NoticeKind, Overlay};
use crate::tui::{
    editor,
    export::{document, file::Destination, Action, Dialog, Location, Phase, STALE},
    file_search::workspace_context,
};

const UNAVAILABLE: &str =
    "That location is unavailable for this chat or filename. Review the active location.";

impl Host {
    fn safe_export_path(&self, dialog: &Dialog) -> Option<String> {
        let path = dialog.shown_path().into_os_string().into_string().ok()?;
        let guard = Guard::new(&self.runtime, &self.secret_store).ok()?;
        (guard.automatic(&path)
            && !path
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{00ad}' | '\u{180e}')))
        .then_some(path)
    }

    fn verified_export_path(&self, dialog: &Dialog) -> Option<String> {
        let saved = dialog.saved.as_ref()?;
        if self.active_job.is_some() || self.active_clipboard.is_some() || !self.state.tab_idle() {
            return None;
        }
        let owner = self.prompt_owner(dialog.session)?;
        if !self.visible_copy_owner(&owner) || !self.foreground_owner_matches(&owner) {
            return None;
        }
        let path = self.safe_export_path(dialog)?;
        let root = self.export_root(dialog.destination.location, &dialog.filename().ok()?)?;
        saved
            .current(&root, &dialog.destination, std::path::Path::new(&path))
            .then_some(path)
    }

    /// Only a fresh physical press on the displayed result can request
    /// this path. No transcript or clipboard action is part of saving.
    pub(super) async fn copy_export_path(
        &mut self,
        key: KeyEvent,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) -> bool {
        let Overlay::Export(menu) = &self.state.overlay else {
            return false;
        };
        if !self.state.prompt_available()
            || !matches!(menu.phase, Phase::Saved)
            || !(key.modifiers.is_empty() && matches!(key.code, KeyCode::Char('c' | 'C'))
                || key.modifiers == KeyModifiers::SHIFT && key.code == KeyCode::Char('C'))
        {
            return false;
        }
        if key.kind != KeyEventKind::Press || menu.screen.is_none() || menu.saved.is_none() {
            return true;
        }
        let note = match self.verified_export_path(menu) {
            Some(path) => match send(&path).await {
                Ok("Copied to clipboard.") => "Saved to · Path copied",
                Ok(_) => "Saved to · Path copy requested",
                Err(_) => "Saved to · Clipboard unavailable",
            },
            None => "Saved to · Path copy unavailable",
        };
        if let Overlay::Export(menu) = &mut self.state.overlay {
            menu.copy_note = Some(note);
            menu.saved = None;
            menu.screen = None;
        }
        self.state.suppress_repeat = true;
        true
    }

    fn can_export(&self, session: Uuid) -> bool {
        self.active_job.is_none() && self.state.tab_idle() && self.prompt_owner(session).is_some()
    }

    pub(super) fn export_action(&mut self, session: Uuid, action: Action) {
        if matches!(action, Action::Open { .. } | Action::OpenAt(..)) {
            if !self.state.workspace_idle(session) || !self.can_export(session) {
                self.state.push_notice(NoticeKind::Warning, STALE);
                return;
            }
            let command = if let Action::OpenAt(preset, Some(id)) = action {
                if self.state.export_intent() != Some((preset, id)) {
                    self.state.push_notice(NoticeKind::Warning, STALE);
                    return;
                }
                Some(self.state.composer.text())
            } else if action == (Action::Open { slash: true }) {
                let current = self.state.composer.text();
                if current.trim_end().eq_ignore_ascii_case("/export")
                    && !self.state.composer.has_recall_draft()
                    && self.state.composer.cursor() == self.state.composer.chars().len()
                {
                    Some(current)
                } else {
                    None
                }
            } else {
                None
            };
            match Destination::capture(&self.runtime.loaded.paths.data_dir) {
                Ok(destination) => {
                    let mut dialog = Dialog::new(session, destination, command);
                    if let Action::OpenAt(preset, _) = action {
                        let target = preset.location();
                        if let Err(error) = self.select_export_location(&mut dialog, target) {
                            // Don't silently change an explicit destination.
                            self.state.push_notice(NoticeKind::Warning, error);
                            return;
                        }
                        dialog.project_first = target == Location::Project;
                    }
                    self.state.overlay = Overlay::Export(Box::new(dialog));
                }
                Err(error) => self.state.push_notice(NoticeKind::Warning, error),
            }
            return;
        }
        let Overlay::Export(menu) = &mut self.state.overlay else {
            return;
        };
        if menu.session != session || menu.armed.take() != Some(action) {
            return;
        }
        let mut dialog = menu.clone();
        if !self.can_export(session) {
            self.state.close_overlay();
            self.state.push_notice(NoticeKind::Warning, STALE);
            return;
        }
        if let Err(error) = self.apply_export(&mut dialog, action) {
            if dialog.destination.location != Location::App {
                let Ok(private) = Destination::capture(&self.runtime.loaded.paths.data_dir) else {
                    self.state.close_overlay();
                    self.state.push_notice(NoticeKind::Warning, STALE);
                    return;
                };
                dialog.destination = private;
            }
            dialog.reset(Some(error));
        }
        self.state.overlay = Overlay::Export(dialog);
    }

    fn select_export_location(
        &self,
        dialog: &mut Dialog,
        next: Location,
    ) -> Result<(), &'static str> {
        // An unavailable project must never strand the user at Temporary.
        // A failed change clears every authorization and only offers the
        // original, private location for a new review.
        dialog.reset(None);
        dialog.destination = Destination::capture(&self.runtime.loaded.paths.data_dir)?;
        if next == Location::App {
            return Ok(());
        }
        let name = dialog.filename()?;
        let root = self.export_root(next, &name).ok_or(UNAVAILABLE)?;
        let candidate = Destination::capture_in(&root, next).map_err(|_| UNAVAILABLE)?;
        if matches!(next, Location::Temporary(_)) && !candidate.unclaimed() {
            return Err(UNAVAILABLE);
        }
        dialog.destination = candidate;
        Ok(())
    }

    fn export_root(&self, location: Location, name: &str) -> Option<PathBuf> {
        if location == Location::App {
            return Some(self.runtime.loaded.paths.data_dir.clone());
        }
        if !self.directory_owner()
            || !self.directory_policy_current()
            || !self.workspace_identity_matches()
            || protected_component(name)
        {
            return None;
        }
        if let Some(agent) = self.active_agent.as_deref() {
            let loaded = &self.runtime.loaded;
            let original = loaded.custom_agent(agent)?;
            let fresh = opencode_integrations::config::load_custom_agents(&loaded.paths).ok()?;
            if fresh.agents.get(agent) != Some(original) {
                return None;
            }
        }
        let project = location == Location::Project;
        let root = if project {
            if self.state.mode.is_read_only()
                || !self.runner.config().tools.iter().any(|tool| {
                    tool.name() == "write"
                        && !tool.is_read_only()
                        && tool.permission_action() == Some(PermissionAction::Edit)
                })
                || matches!(
                    name.to_ascii_lowercase().as_str(),
                    "agents.md" | "claude.md" | "gemini.md" | "package.json" | "opencode.json"
                )
            {
                return None;
            }
            self.runtime.workspace_root.clone()
        } else {
            let temp = std::env::temp_dir();
            if !temp.is_absolute() {
                return None;
            }
            let temp = canonicalize_workspace(&temp).ok()?;
            if temp.starts_with(&self.runtime.workspace_root) {
                return None;
            }
            temp
        };
        let relative = format!("{}/{}", location.folder(), name);
        let path = root.join(&relative);
        if !Guard::new(&self.runtime, &self.secret_store)
            .ok()?
            .automatic(path.to_str()?)
        {
            return None;
        }
        let mut ctx = workspace_context(&self.runner, "export".into());
        let mut filters = Vec::new();
        for owner in [
            ctx.permission_requester.clone(),
            self.runtime.permission_engine.clone(),
        ] {
            ctx.permission_requester = owner;
            for action in [
                PermissionAction::Read,
                PermissionAction::Glob,
                PermissionAction::Edit,
            ] {
                let filter = DenyFilter::new(&ctx, action).ok()?;
                if filter.selection_blocked(&path, &path) {
                    return None;
                }
                filters.push(filter);
            }
        }
        if project {
            // Resolve only after checking relative names and ancestors for
            // both saved project rules and the current agent. An alias is
            // not an alternative way to pick a different destination.
            let target = guard_workspace_path(&ctx, &relative).ok()?;
            if strip_verbatim_prefix(target.canonical.clone()) != path
                || filters.iter().any(|filter| filter.blocked(&target))
            {
                return None;
            }
        }
        Some(root)
    }

    fn apply_export(&mut self, dialog: &mut Dialog, action: Action) -> Result<(), &'static str> {
        if let Action::ChangeLocation(_, reverse) = action {
            if !matches!(dialog.phase, Phase::Options)
                || dialog.row != crate::tui::export::Row::Location
            {
                return Err(STALE);
            }
            let next = dialog
                .destination
                .location
                .next(reverse ^ dialog.project_first);
            return self.select_export_location(dialog, next);
        }
        let name = dialog.filename()?;
        let root = self
            .export_root(dialog.destination.location, &name)
            .ok_or(UNAVAILABLE)?;
        let directory = root.as_path();
        dialog.destination.check(directory, &name)?;
        let stored = self
            .secret_store
            .redaction_values(&self.runtime.workspace_root)
            .map_err(|_| "Could not check stored secrets. Nothing was written.")?;
        let protected = editor::protected_values(&self.runtime.loaded, stored)?;
        if protected.contains(&name) {
            return Err("Choose a filename without a saved credential.");
        }
        let snapshot = document(&self.state, dialog.format, &protected)?;
        match (&dialog.phase, action) {
            (Phase::Options, Action::Review(_)) => {
                dialog.error = None;
                dialog.phase = Phase::Review(snapshot);
            }
            (Phase::Review(expected), Action::Save(_)) if expected == &snapshot => {
                let saved = dialog.destination.write(directory, &name, &snapshot.text)?;
                dialog.saved = saved.filter(|_| self.safe_export_path(dialog).is_some());
                if dialog.command.as_ref().is_some_and(|command| {
                    !self.state.composer.has_recall_draft()
                        && self.state.composer.text() == *command
                        && self.state.composer.cursor() == self.state.composer.chars().len()
                }) {
                    self.state.composer.clear();
                }
                dialog.command = None;
                dialog.phase = Phase::Saved;
            }
            _ => return Err(STALE),
        }
        Ok(())
    }
}
