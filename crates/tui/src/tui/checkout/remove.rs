//! Removal is a separate use of the same single-owner checkout dialog.
//! A reset or stale frame cannot convert a refusal into an approval.
use super::*;
use crate::{tui::workspace::WorkspaceRow, worktrees::ReviewedWorktreeRemove};

#[derive(PartialEq)]
pub(in crate::tui) struct Review {
    pub plan: ReviewedWorktreeRemove,
    pub source: SessionRecord,
    pub epoch: u64,
}
impl Eq for Review {}

/// This state can ask Git for a fresh review. It never owns a removal plan.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Changes {
    pub source: SessionRecord,
    pub epoch: u64,
    pub examples: Vec<String>,
    pub rechecked: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Prompt {
    pub row: WorkspaceRow,
    pub review: Option<Arc<Review>>,
    pub changes: Option<Box<Changes>>,
}

impl AppState {
    pub(in crate::tui) fn inspect_removal(&mut self) -> Vec<Effect> {
        let ready = self.can_create_checkout();
        let Overlay::Workspaces(menu) = &mut self.overlay else {
            return vec![];
        };
        if menu.list != WorkspaceList::Worktrees
            || menu.projects.is_some()
            || menu.filter_rejected
            || menu.checkout.is_some()
            || menu.review.is_some()
            || self.session_id != Some(menu.session)
        {
            return vec![];
        }
        let Some(row) = menu
            .selection()
            .filter(|row| Some(*row) == menu.visible_folder.as_deref())
            .cloned()
        else {
            return vec![];
        };
        if !ready || row.current || row.target.repository.is_none() {
            menu.scope_error = Some("Select an unused managed worktree in an idle Build chat.");
            return vec![];
        }
        self.suppress_repeat = true;
        menu.invalidate();
        let ticket = Uuid::new_v4();
        menu.checkout = Some(Box::new(Form {
            removal: Some(Box::new(Prompt {
                row,
                review: None,
                changes: None,
            })),
            ticket: Some(ticket),
            ..Form::default()
        }));
        vec![Effect::Workspace {
            session: menu.session,
            action: WorkspaceAction::Checkout(ticket),
        }]
    }

    pub(super) fn removal_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Overlay::Workspaces(menu) = &mut self.overlay else {
            return vec![];
        };
        let Some(form) = menu.checkout.as_mut() else {
            return vec![];
        };
        if key.modifiers.is_empty() && matches!(key.code, KeyCode::Up | KeyCode::Down) {
            menu.checkout = None;
            self.move_overlay_selection(if key.code == KeyCode::Down { 1 } else { -1 });
        } else if key.kind == KeyEventKind::Press
            && matches!(key.code, KeyCode::Char('d' | 'D'))
            && form.ticket.is_none()
            && form.visible
            && form.error.is_none()
        {
            let Some(prompt) = form.removal.as_deref() else {
                return vec![];
            };
            // A recheck cannot consume a confirmation, even on a repeat.
            let allowed = match (&prompt.review, &prompt.changes) {
                (Some(_), None) => key.modifiers == KeyModifiers::CONTROL,
                (None, Some(_)) => {
                    matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT)
                }
                _ => false,
            };
            if !allowed {
                return vec![];
            }
            self.suppress_repeat = true;
            let ticket = Uuid::new_v4();
            form.ticket = Some(ticket);
            return vec![Effect::Workspace {
                session: menu.session,
                action: WorkspaceAction::Checkout(ticket),
            }];
        }
        vec![]
    }
}
