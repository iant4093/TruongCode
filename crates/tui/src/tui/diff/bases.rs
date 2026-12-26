//! An explicit, read-only comparison base. Opening this list never changes
//! the current review. Confirm only a complete, painted label with its original
//! workspace, session and agent still attached.
use super::{
    files::Filter, AppState, Effect, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, Menu, Overlay,
    ReviewSource, Uuid,
};
use crate::worktrees::WorkspaceDirectory;
use opencode_storage::{git_review::GitReviewBase, repository::SessionRecord};
use std::sync::Arc;

#[derive(PartialEq)]
pub(super) struct Owner {
    pub(super) session: SessionRecord,
    pub(super) agent: Option<String>,
    pub(super) pin: WorkspaceDirectory,
}

impl Owner {
    pub(super) fn current(&self, session: &SessionRecord, agent: &Option<String>) -> bool {
        self.pin.is_current() && &self.session == session && &self.agent == agent
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Base {
    owner: Arc<Owner>,
    pub(in crate::tui) value: GitReviewBase,
}

impl Base {
    pub(in crate::tui) fn current(
        &self,
        session: &SessionRecord,
        agent: &Option<String>,
        pin: &WorkspaceDirectory,
    ) -> bool {
        self.owner.current(session, agent) && &self.owner.pin == pin
    }

    pub(in crate::tui) fn label(&self) -> String {
        let name = self.value.reference();
        if let Some(short) = name.strip_prefix("refs/heads/") {
            format!("Local · {short}")
        } else {
            format!("Remote · {}", name.trim_start_matches("refs/remotes/"))
        }
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct OptionRow {
    pub(in crate::tui) label: String,
    pub(in crate::tui) resolved: bool,
    base: Option<Base>,
}

#[derive(Clone, Default, PartialEq)]
pub(in crate::tui) struct Picker {
    pub(in crate::tui) items: Vec<OptionRow>,
    pub(in crate::tui) filter: Filter,
}

impl Menu {
    pub(in crate::tui) fn requested_source(&self) -> ReviewSource {
        if self.bases.is_some() {
            match self.choice.unwrap_or(self.source) {
                ReviewSource::Committed => ReviewSource::Committed,
                _ => ReviewSource::Branch,
            }
        } else {
            self.source
        }
    }

    pub(in crate::tui) fn base_label(&self) -> Option<String> {
        self.base.as_ref().map(Base::label).or_else(|| {
            self.automatic
                .as_deref()
                .map(|(_, name)| format!("Automatic · {name}"))
        })
    }

    pub(in crate::tui) fn install_bases(
        &mut self,
        session: SessionRecord,
        agent: Option<String>,
        pin: WorkspaceDirectory,
        bases: Vec<GitReviewBase>,
    ) {
        let Some(picker) = &mut self.bases else {
            return;
        };
        self.loading = None;
        let owner = Arc::new(Owner {
            session,
            agent,
            pin,
        });
        picker.items.push(OptionRow {
            label: "Automatic".into(),
            resolved: false,
            base: None,
        });
        for value in bases {
            let base = Base {
                owner: owner.clone(),
                value,
            };
            picker.items.push(OptionRow {
                label: base.label(),
                resolved: self.base.is_none()
                    && self
                        .automatic
                        .as_deref()
                        .is_some_and(|(revision, _)| revision.matches_base(&base.value)),
                base: Some(base),
            });
        }
        picker.filter = Filter {
            query: String::new(),
            matches: (0..picker.items.len()).collect(),
            cursor: picker
                .items
                .iter()
                .position(|row| row.base == self.base)
                .unwrap_or(0),
        };
    }
}

impl AppState {
    pub(in crate::tui) fn diff_base_key(&mut self, key: KeyEvent) -> Option<Vec<Effect>> {
        let picking = self.displayed_diff()?.bases.is_some();
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        if picking
            && (plain && key.code == KeyCode::F(7)
                || key.modifiers == KeyModifiers::CONTROL
                    && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            return None;
        }
        let idle = self.tab_idle();
        let Overlay::Diff(menu) = &mut self.overlay else {
            return None;
        };
        if !picking {
            if !press
                || !(plain && key.code == KeyCode::Char('B')
                    || key.modifiers == KeyModifiers::SHIFT
                        && matches!(key.code, KeyCode::Char('b' | 'B')))
                || menu.filter.is_some()
                || menu.confirm.is_some()
                || menu.help
                || menu.pending.is_some()
                || menu.loading.is_some()
            {
                return None;
            }
            if !idle || menu.page == 0 || menu.visible_choice != menu.choice {
                return Some(Vec::new());
            }
            let ticket = Uuid::new_v4();
            menu.invalidate_files();
            menu.bases = Some(Picker::default());
            menu.pending = Some(ticket);
            self.suppress_repeat = true;
            return Some(vec![Effect::Diff(ticket)]);
        }
        if plain && press && key.code == KeyCode::Esc {
            menu.pending = None;
            menu.loading = None;
            menu.bases = None;
            menu.invalidate_files();
            self.suppress_repeat = true;
            return Some(Vec::new());
        }
        let picker = menu.bases.as_mut()?;
        let painted = std::mem::take(&mut menu.painted);
        if plain && press && key.code == KeyCode::Enter && idle {
            let Some(item) = picker
                .filter
                .confirmed(&painted)
                .and_then(|i| picker.items.get(i))
            else {
                return Some(Vec::new());
            };
            let selected = item.base.clone();
            let source = menu.requested_source();
            return Some(self.change_diff_source(source, selected));
        }
        if !picker.items.is_empty() {
            picker.filter.key(
                key,
                menu.page,
                picker.items.iter().map(|row| row.label.as_str()),
            );
        }
        Some(Vec::new())
    }
}
