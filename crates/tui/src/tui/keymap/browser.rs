//! A read-only view of the shortcuts available to this terminal.
//! Only names, labels and validated key strokes can enter the list.
use super::{Action, Keymap, Scope, Stroke};
use crate::tui::state::{AppState, HelpScroll};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers as Mods};

impl Action {
    // Scoped defaults never enter the normal composer parser. The fixed
    // plain-key equivalents stay available on less capable terminals.
    pub(super) fn browser_keys(self) -> Option<&'static str> {
        Some(match self {
            Self::KeysLayout => "ctrl+alt+shift+k",
            Self::KeysPending => "ctrl+alt+shift+p",
            Self::KeysPrevious => "ctrl+alt+left,ctrl+alt+[",
            Self::KeysNext => "ctrl+alt+right,ctrl+alt+]",
            Self::KeysUp => "ctrl+alt+up,ctrl+alt+p",
            Self::KeysDown => "ctrl+alt+down,ctrl+alt+n",
            Self::KeysPageUp => "ctrl+alt+pageup",
            Self::KeysPageDown => "ctrl+alt+pagedown",
            Self::KeysHome => "ctrl+alt+home",
            Self::KeysEnd => "ctrl+alt+end",
            _ => return None,
        })
    }
}

impl Keymap {
    fn browser_action(&self, key: KeyEvent) -> Option<Action> {
        let stroke = Stroke::pressed(key, false);
        if let Some(action) = self.bound_in(stroke, Scope::KeyBrowser) {
            return Some(action);
        }
        if !key.modifiers.contains(Mods::CONTROL | Mods::ALT) {
            return None;
        }
        Action::ALL.iter().copied().find(|a| {
            a.scope() == Scope::KeyBrowser
                && self.get(*a).is_none()
                && self.active(*a).iter().any(|k| k.matches(stroke))
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    All,
    Changed,
    Prefix,
    Session,
    Model,
    Draft,
    Review,
    Other,
    Unassigned,
}
impl Group {
    const ORDER: [Self; 9] = [
        Self::All,
        Self::Changed,
        Self::Prefix,
        Self::Session,
        Self::Model,
        Self::Draft,
        Self::Review,
        Self::Other,
        Self::Unassigned,
    ];

    fn category(action: Action) -> Self {
        match action.id().split('.').next() {
            Some("input" | "prompt" | "queued_prompt") => Self::Draft,
            Some("model" | "agent" | "variant" | "provider") => Self::Model,
            _ if action.review() => Self::Review,
            Some("session") => Self::Session,
            _ => Self::Other,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All keys",
            Self::Changed => "Changes",
            Self::Prefix => "Prefix",
            Self::Session => "Chat and tabs",
            Self::Model => "Models and agents",
            Self::Draft => "Draft",
            Self::Review => "Diff",
            Self::Other => "Workspace and app",
            Self::Unassigned => "Unbound",
        }
    }

    fn next(self, forward: bool) -> Self {
        let groups = Self::ORDER;
        let current = groups
            .iter()
            .position(|&group| group == self)
            .unwrap_or_default();
        groups[(current + if forward { 1 } else { groups.len() - 1 }) % groups.len()]
    }
}

#[derive(Clone, Copy, Debug)]
pub(in crate::tui) struct Browser {
    group: Group,
    pub(in crate::tui) detailed: bool,
    previous: usize,
    before_prefix: Option<(Group, usize)>,
}

pub(in crate::tui) struct Entry {
    pub(in crate::tui) key: String,
    pub(in crate::tui) name: &'static str,
    pub(in crate::tui) id: &'static str,
    pub(in crate::tui) status: &'static str,
}
impl Browser {
    pub(in crate::tui) fn label(self) -> &'static str {
        self.group.label()
    }

    pub(in crate::tui) fn entries(self, state: &AppState) -> Vec<Entry> {
        let map = &state.keymap;
        let prefix = state.leader_label();
        let mut rows = Vec::new();
        for &action in Action::ALL {
            let mut strokes = map.active(action);
            if prefix == "Unbound" {
                strokes.retain(|s| !s.leader);
            }
            let prefix_only = self.group == Group::Prefix;
            if prefix_only {
                strokes.retain(|s| s.leader);
            }
            let key = if action == Action::Leader {
                prefix.clone()
            } else if strokes.is_empty() {
                "Unbound".to_owned()
            } else {
                strokes
                    .iter()
                    .map(|s| s.label(&prefix))
                    .collect::<Vec<_>>()
                    .join(" / ")
            };
            let assigned = key != "Unbound";
            let status = if let Some(binding) = map.get(action) {
                if binding.keys.is_empty() {
                    "Disabled"
                } else if !assigned {
                    "Inactive"
                } else {
                    "Custom"
                }
            } else if !assigned && action.defaults() != "none" {
                "Inactive"
            } else if map.changed(action) {
                "Partly replaced"
            } else {
                ""
            };
            let show = match self.group {
                Group::All | Group::Prefix => assigned,
                Group::Changed => !status.is_empty(),
                Group::Unassigned => !assigned,
                group => Group::category(action) == group,
            };
            if show {
                rows.push(Entry {
                    key,
                    name: action.label(),
                    id: action.id(),
                    status,
                });
            }
        }
        rows
    }
}

impl HelpScroll {
    pub(in crate::tui) fn toggle_browser(&mut self) {
        if let Some(browser) = self.browser.take() {
            self.offset = browser.previous;
        } else {
            self.browser = Some(Browser {
                group: if self.leader {
                    Group::Prefix
                } else {
                    Group::All
                },
                detailed: false,
                previous: self.offset,
                before_prefix: None,
            });
            self.offset = 0;
        }
        self.max = usize::MAX;
    }
}

impl AppState {
    // The filter owns typed text, even keys that would normally toggle
    // layout. An open browser never dispatches a command in its list.
    pub(in crate::tui) fn browse_help_key(&mut self, key: KeyEvent) -> bool {
        if self.help_scroll.browser.is_some()
            && self.keymap.bound(Stroke::pressed(key, false)) == Some(Action::BrowseKeys)
            && !matches!(
                key.code,
                KeyCode::Tab
                    | KeyCode::PageUp
                    | KeyCode::PageDown
                    | KeyCode::Home
                    | KeyCode::End
                    | KeyCode::Left
                    | KeyCode::Right
                    | KeyCode::Up
                    | KeyCode::Down
            )
        {
            self.close_overlay();
            return true;
        }
        if key.modifiers.is_empty() && key.code == KeyCode::Tab {
            self.help_scroll.toggle_browser();
            return true;
        }
        let scroll = &mut self.help_scroll;
        let Some(browser) = scroll.browser.as_mut() else {
            return false;
        };
        let action = match (key.code, key.modifiers) {
            (KeyCode::Left, Mods::NONE) => Action::KeysPrevious,
            (KeyCode::Right, Mods::NONE) => Action::KeysNext,
            (KeyCode::Char(' '), Mods::NONE) => Action::KeysLayout,
            _ => match self.keymap.browser_action(key) {
                Some(action) => action,
                None => return false,
            },
        };
        match action {
            Action::KeysUp => scroll.back(1),
            Action::KeysDown => scroll.advance(1),
            Action::KeysPageUp => scroll.back(scroll.page),
            Action::KeysPageDown => scroll.advance(scroll.page),
            Action::KeysHome => scroll.offset = 0,
            Action::KeysEnd => scroll.offset = scroll.max,
            Action::KeysPrevious | Action::KeysNext => {
                browser.group = browser.group.next(action == Action::KeysNext);
                browser.before_prefix = None;
                scroll.offset = 0;
                scroll.max = usize::MAX;
            }
            Action::KeysLayout => {
                browser.detailed = !browser.detailed;
                scroll.offset = 0;
                scroll.max = usize::MAX;
            }
            Action::KeysPending => {
                if browser.group == Group::Prefix {
                    (browser.group, scroll.offset) =
                        browser.before_prefix.take().unwrap_or((Group::All, 0));
                } else {
                    browser.before_prefix = Some((browser.group, scroll.offset));
                    browser.group = Group::Prefix;
                    scroll.offset = 0;
                }
                scroll.max = usize::MAX;
            }
            _ => return false,
        }
        true
    }
}
