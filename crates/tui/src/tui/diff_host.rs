//! Capture the current chat's existing tool diffs only after explicit review.
use super::{excerpt_host::reference_protection, Host, NoticeKind, Overlay, Uuid};

impl Host {
    pub(super) fn open_diff(&mut self, ticket: Uuid) {
        if !matches!(&self.state.overlay,Overlay::Diff(menu) if menu.pending == Some(ticket)) {
            return;
        }
        if self
            .state
            .displayed_diff()
            .is_none_or(|menu| self.prompt_owner(menu.session()).is_none())
        {
            self.state.close_overlay();
            self.state
                .push_notice(NoticeKind::Warning, "The chat changed. Reopen the review.");
            return;
        }
        let Ok(protected) = reference_protection(&self.runtime, &self.secret_store) else {
            self.state.close_overlay();
            self.state.push_notice(
                NoticeKind::Warning,
                "Could not verify credentials. Changes are hidden.",
            );
            return;
        };
        if let Overlay::Diff(menu) = &mut self.state.overlay {
            menu.pending = None;
            menu.collect(&self.state.transcript, &protected);
        }
    }
}
