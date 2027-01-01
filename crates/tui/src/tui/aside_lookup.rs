//! Consent to ask for a source, use it once and share it are separate.
//! Only a freshly painted dialog can originate the matching physical key.
use super::*;
use crate::runtime::aside::lookup::LookupReview;

pub(in crate::tui) struct Plan {
    pub request: LookupReview,
    pub guard: crate::runtime::aside::Guard,
}

impl PartialEq for Plan {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::tui) enum Action {
    Toggle,
    Chat,
    Send,
    Run,
}

#[derive(Clone, PartialEq)]
pub(super) struct Ticket {
    action: Action,
    key: KeyEvent,
    phase: Phase,
    paint: Paint,
}

impl Menu {
    pub(in crate::tui) fn lookup_pending(&self) -> bool {
        self.lookup_ticket.is_some()
    }

    pub(in crate::tui) fn receipt(&self) -> Option<&Arc<Review>> {
        match &self.phase {
            Phase::Review(review)
            | Phase::Waiting(review, _)
            | Phase::Answer(review, ..)
            | Phase::Lookup(review, _)
            | Phase::Looking(review, _) => Some(review),
            Phase::Edit | Phase::Failed(_) => None,
        }
    }

    // Once a source is requested, its follow-up still belongs to that
    // same approved question and to its original foreground snapshot.
    pub(in crate::tui) fn owns_paid_question(&self) -> bool {
        match &self.phase {
            Phase::Review(review) => review
                .exploration
                .as_ref()
                .is_some_and(|lookup| !lookup.is_empty()),
            Phase::Waiting(..) | Phase::Lookup(..) | Phase::Looking(..) | Phase::Answer(..) => true,
            Phase::Edit | Phase::Failed(_) => false,
        }
    }

    fn lookup_action(&self, key: KeyEvent) -> Option<Action> {
        if self.selection.is_some()
            || key.kind != KeyEventKind::Press
            || self.saved.panel.is_some()
            || self.saved.pending()
            || self.paint.saved.is_some()
            || self.paint.screen.is_none()
            || !self.paint.visible
        {
            return None;
        }
        let control = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        match (&self.phase, key.code) {
            (Phase::Review(review), KeyCode::Char('l' | 'L'))
                if (plain || key.modifiers == KeyModifiers::SHIFT)
                    && review
                        .exploration
                        .as_ref()
                        .is_none_or(|active| active.is_empty()) =>
            {
                Some(Action::Toggle)
            }
            (Phase::Review(review), KeyCode::Tab) if plain && review.exploration.is_some() => {
                Some(Action::Chat)
            }
            (Phase::Review(review), KeyCode::Char('y' | 'Y'))
                if control && self.paint.complete && review.exploration.is_some() =>
            {
                Some(Action::Send)
            }
            (Phase::Lookup(..), KeyCode::Char('l' | 'L')) if control && self.paint.complete => {
                Some(Action::Run)
            }
            _ => None,
        }
    }

    pub(super) fn lookup_key(&mut self, key: KeyEvent) -> Option<Effect> {
        let action = self.lookup_action(key)?;
        let id = Uuid::new_v4();
        self.lookup_ticket = Some(Ticket {
            action,
            key,
            phase: self.phase.clone(),
            paint: self.paint,
        });
        self.pending = Some(id);
        Some(Effect::AsideLookup(id))
    }

    pub(in crate::tui) fn take_lookup(&mut self, key: KeyEvent, id: Uuid) -> Option<Action> {
        if self.pending != Some(id) {
            return None;
        }
        let requested = self.lookup_ticket.take()?;
        self.pending = None;
        let action = self.lookup_action(key)?;
        (requested.action == action
            && requested.key == key
            && requested.phase == self.phase
            && requested.paint == self.paint)
            .then_some(action)
    }
}
