//! Open the chosen review only for the current primary chat.
use super::{excerpt_host::reference_protection, Host, NoticeKind, Overlay, Uuid};

impl Host {
    pub(super) fn refresh_turn_diff(&mut self) {
        if let Some(ticket) = self.state.refresh_turn_ticket() {
            self.open_diff(ticket);
        }
    }

    pub(super) fn open_diff(&mut self, ticket: Uuid) {
        if !matches!(&self.state.overlay,Overlay::Diff(menu) if menu.pending == Some(ticket)) {
            return;
        }
        let Some(owner) = self
            .state
            .displayed_diff()
            .and_then(|menu| self.prompt_owner(menu.session()))
        else {
            self.state.close_overlay();
            self.state
                .push_notice(NoticeKind::Warning, "The chat changed. Reopen the review.");
            return;
        };
        let Ok(protected) = reference_protection(&self.runtime, &self.secret_store) else {
            self.state.close_overlay();
            self.state.push_notice(
                NoticeKind::Warning,
                "Could not verify credentials. Changes are hidden.",
            );
            return;
        };
        if let Overlay::Diff(menu) = &mut self.state.overlay {
            if menu.preferred || menu.prefer_chat {
                let (saved, chat) = crate::tui::display::live::saved_diff_preferences(
                    &self.runtime.loaded.paths.data_dir,
                    &self.runtime.workspace_root,
                );
                if menu.preferred {
                    menu.check_preference(self.state.view.diff_source, saved);
                }
                // Apply once. Changing sources or refreshing the last turn
                // must not reopen a pane the user just closed.
                if std::mem::take(&mut menu.prefer_chat) {
                    menu.chat.enabled = chat && self.state.view.diff_chat;
                }
            }
        }
        if let Some(source) = self
            .state
            .displayed_diff()
            .map(|menu| menu.requested_source())
            .filter(|source| *source != opencode_storage::review::ReviewSource::Session)
        {
            return self.open_git_diff(ticket, source, protected);
        }
        let Some(menu) = self.state.displayed_diff() else {
            return;
        };
        let rows = menu.review_rows(&self.state.transcript);
        let mut keys = crate::tui::state::diff::Menu::saved_keys(rows).peekable();
        let saved = if keys.peek().is_some() && self.primary_route_current() {
            self.runtime.review_saved_changes(&owner, keys)
        } else {
            Vec::new()
        };
        if let Overlay::Diff(menu) = &mut self.state.overlay {
            menu.pending = None;
            menu.collect(&self.state.transcript, &protected, &saved);
        }
    }
}
