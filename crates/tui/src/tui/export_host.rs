//! Exports never load chat history, invoke an editor or cross a workspace.
//! The final save must correspond to the exact text the user reviewed.
use uuid::Uuid;

use super::{Host, NoticeKind, Overlay};
use crate::tui::{
    editor,
    export::{document, file::Destination, Action, Dialog, Phase, STALE},
};

impl Host {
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
                dialog.destination.write(directory, &name, &snapshot.text)?;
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
