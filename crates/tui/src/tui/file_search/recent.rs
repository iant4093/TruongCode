//! Guard the two Ctrl+D presses against an unpainted or changed /cd row.
//! The host owns the physical paths. This menu holds only the on-screen
//! identity until the selection, presentation or search generation changes.
use super::{AppState, Effect, Menu, Overlay, Status, Target, Uuid};
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(3);

#[derive(PartialEq, Eq)]
struct Row {
    target: Target,
    index: usize,
    label: String,
}

#[derive(Default)]
pub(super) struct Recents {
    indices: Vec<usize>,
    shown: Option<Box<Row>>,
    deadline: Option<Instant>,
}

pub(in crate::tui) enum Pick {
    Fill { expand: bool },
    Forget { deadline: Instant },
    Worker,
}

impl Menu {
    pub(in crate::tui) fn recent_rows(&mut self, indices: Vec<usize>) {
        self.recents = Recents {
            indices,
            ..Default::default()
        };
    }

    pub(in crate::tui) fn is_recent(&self, index: usize) -> bool {
        self.guarded
            && self.directory
            && matches!(self.status, Status::Ready | Status::Partial)
            && self.recents.indices.contains(&index)
    }

    pub(in crate::tui) fn forget_deadline(&self) -> Option<Instant> {
        self.recents.deadline
    }

    pub(in crate::tui) fn cancel_forget(&mut self) {
        self.recents.deadline = None;
        if matches!(self.pick.as_ref(), Some((.., Pick::Forget { .. }))) {
            self.pick = None;
        }
    }

    pub(super) fn clear_recent_view(&mut self) {
        self.cancel_forget();
        self.recents.shown = None;
    }
}

impl AppState {
    fn recent_row(&self) -> Option<Row> {
        let Overlay::Files {
            query,
            selected,
            matches,
            ..
        } = &self.overlay
        else {
            return None;
        };
        if !query.is_empty() || !self.file_menu.is_recent(*selected) {
            return None;
        }
        Some(Row {
            target: self.file_target()?,
            index: *selected,
            label: matches.get(*selected)?.path.clone(),
        })
    }

    pub(in crate::tui) fn confirming_forget(&self) -> bool {
        self.file_menu
            .recents
            .deadline
            .is_some_and(|until| Instant::now() < until)
            && self
                .recent_row()
                .is_some_and(|row| self.file_menu.recents.shown.as_deref() == Some(&row))
    }

    /// Some(true) means both the complete path and the confirmation
    /// were painted. A clipped hint must never authorize the next key.
    pub(in crate::tui) fn bind_recent(&mut self, painted: Option<bool>) {
        let row = painted.and_then(|_| self.recent_row());
        if painted != Some(true) || self.file_menu.recents.shown.as_deref() != row.as_ref() {
            self.file_menu.cancel_forget();
        }
        self.file_menu.recents.shown = row.map(Box::new);
    }

    pub(in crate::tui) fn forget_recent(&mut self, now: Instant) -> Vec<Effect> {
        self.suppress_repeat = true;
        if self.file_menu.needs_frame {
            return Vec::new();
        }
        let Some(row) = self
            .recent_row()
            .filter(|row| self.file_menu.recents.shown.as_deref() == Some(row))
        else {
            self.file_menu.clear_recent_view();
            return Vec::new();
        };
        let Some(deadline) = self
            .file_menu
            .recents
            .deadline
            .take()
            .filter(|end| now < *end)
        else {
            self.file_menu.forgot_recent = false;
            self.file_menu.recents.deadline = Some(now + WINDOW);
            self.file_menu.needs_frame = true;
            return Vec::new();
        };
        let id = Uuid::new_v4();
        self.file_menu.pick = Some((
            id,
            row.target,
            row.index,
            row.label,
            Pick::Forget { deadline },
        ));
        vec![Effect::ChooseWorkspaceFile(id)]
    }
}
