//! Exports never load chat history, invoke an editor or cross a workspace.
//! The final save must correspond to the exact text the user reviewed.
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use uuid::Uuid;

use super::{Guard, Host, NoticeKind, Overlay};
use crate::tui::{
    editor,
    export::{document, file::Destination, Action, Dialog, Phase, STALE},
};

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
        saved
            .current(
                &self.runtime.loaded.paths.data_dir,
                &dialog.destination,
                std::path::Path::new(&path),
            )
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
        if let Action::Open { slash } = action {
            if !self.state.workspace_idle(session) || !self.can_export(session) {
                self.state.push_notice(NoticeKind::Warning, STALE);
                return;
            }
            let command = if slash {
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
                    self.state.overlay =
                        Overlay::Export(Box::new(Dialog::new(session, destination, command)));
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
            dialog.reset(Some(error));
        }
        self.state.overlay = Overlay::Export(dialog);
    }

    fn apply_export(&mut self, dialog: &mut Dialog, action: Action) -> Result<(), &'static str> {
        let directory = &self.runtime.loaded.paths.data_dir;
        let name = dialog.filename()?;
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
