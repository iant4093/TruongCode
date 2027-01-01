//! A draft may go only to the same idle, unchanged primary input that
//! owned the opening gesture. Keep no snapshot of the parent draft.
use super::{
    saved::{Entry, Panel, View},
    Menu,
};
use crate::{
    runtime::aside::{PrivateText, SideHistory},
    tui::{app::EditorField, state::stash::Stamp},
};
use std::sync::{Arc, Weak};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::tui) enum Input {
    Empty,
    Bare(&'static str),
    // A question is never replaceable. An already approved slash send
    // consumes it and binds the resulting empty input instead.
    Question,
}

pub(in crate::tui) struct Field {
    pub input: Input,
    pub editor: EditorField,
    pub stamp: Stamp,
    pub history: Weak<()>,
    pub queue: Uuid,
    pub mini: Option<usize>,
}

#[derive(Clone)]
pub(in crate::tui) struct Target(pub Arc<Field>);

impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Draft {
    pub previous: Option<Box<(Entry, SideHistory)>>,
    pub body: PrivateText,
    pub command: Option<&'static str>,
    pub target: Target,
}

impl Menu {
    pub(in crate::tui) fn leave_handoff(&mut self) {
        let read = self.saved.panel.take().and_then(|panel| {
            let View::Draft(draft) = panel.view else {
                return None;
            };
            let (row, history) = *draft.previous?;
            Some(Panel::new(panel.owner, View::Read { row, history }))
        });
        self.local_view(read);
        self.saved.check_page = self.saved.panel.is_some();
    }
}
