//! Keyboard-only shortcut editing. Recording and saving require separate,
//! complete frames. A captured event never goes back into normal input.
use super::{Action, Keymap, Stroke, TranscriptDisplay};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers as Mods};
use std::path::Path;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Replace,
    Add,
    Remove,
    Clear,
    Reset,
}

impl Operation {
    fn title(self) -> &'static str {
        match self {
            Self::Replace => "Replace shortcut",
            Self::Add => "Add shortcut",
            Self::Remove => "Remove last shortcut",
            Self::Clear => "Disable shortcuts",
            Self::Reset => "Restore defaults",
        }
    }
}

#[derive(Clone, PartialEq)]
enum Phase {
    Find,
    Record { operation: Operation, chord: bool },
    Review { operation: Operation, next: Keymap },
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Editor {
    base: Keymap,
    view: TranscriptDisplay,
    owner: Option<Uuid>,
    phase: Phase,
    query: String,
    selected: usize,
    note: Option<String>,
}

pub(in crate::tui) enum Decision {
    Stay,
    Leave,
    Save,
}

pub(in crate::tui) enum Page<'a> {
    Find {
        query: &'a str,
        selected: usize,
        rows: Vec<(&'static str, String, bool)>,
        note: Option<&'a str>,
    },
    Record {
        name: &'static str,
        operation: &'static str,
        prefix: String,
        chord: bool,
        busy: bool,
        modal_keys: Option<(String, &'static str)>,
        find_hint: Option<&'static str>,
    },
    Review {
        operation: &'static str,
        lines: Vec<String>,
        opt_in: bool,
    },
}

impl Editor {
    pub(in crate::tui) fn new(keys: &Keymap, view: TranscriptDisplay, owner: Option<Uuid>) -> Self {
        Self {
            base: keys.clone(),
            view,
            owner,
            phase: Phase::Find,
            query: String::new(),
            selected: 0,
            note: None,
        }
    }

    pub(in crate::tui) fn current(
        &self,
        keys: &Keymap,
        view: TranscriptDisplay,
        owner: Option<Uuid>,
    ) -> bool {
        self.owner.is_some() && self.owner == owner && self.view == view && &self.base == keys
    }

    pub(in crate::tui) fn interrupt(&mut self) {
        if self.phase != Phase::Find {
            self.note = Some("Edit cancelled".into());
            self.phase = Phase::Find;
        }
    }

    fn label(&self, map: &Keymap, action: Action) -> String {
        let prefix = map.prefix(self.view);
        if action == Action::Leader {
            prefix
        } else {
            map.label_for(action, &prefix)
        }
    }

    fn matches(&self) -> Vec<Action> {
        if self.query.is_empty() {
            return Action::ALL.to_owned();
        }
        let query = self.query.trim().to_ascii_lowercase();
        let named = Action::from_id(&query);
        let mut matches: Vec<_> = Action::ALL
            .iter()
            .copied()
            .filter(|a| {
                if Some(*a) == named {
                    return true;
                }
                let haystack = format!("{} {} {}", a.id(), a.label(), self.label(&self.base, *a))
                    .to_ascii_lowercase();
                query
                    .split_ascii_whitespace()
                    .all(|part| haystack.contains(part))
            })
            .collect();
        // Exact and leading command names rank before matches embedded
        // in a selection command (e.g. Draft start vs Select to draft start).
        matches.sort_by_key(|action| {
            let name = action.label().to_ascii_lowercase();
            if name == query || Some(*action) == named {
                0
            } else if name.starts_with(&query) || action.id().starts_with(&query) {
                1
            } else {
                2
            }
        });
        matches
    }

    pub(in crate::tui) fn page(&self) -> Page<'_> {
        let matches = self.matches();
        let selected = matches.get(self.selected).copied();
        match (&self.phase, selected) {
            (Phase::Record { operation, chord }, Some(action)) => Page::Record {
                name: action.label(),
                operation: operation.title(),
                chord: *chord,
                busy: action.enter_steer(),
                modal_keys: Stroke::modal_keys(action).map(|(note, keys)| {
                    (
                        keys.map(|key| key.label("")).collect::<Vec<_>>().join(", "),
                        note,
                    )
                }),
                find_hint: match action {
                    Action::FindNext => {
                        Some("Enter can cycle matches instead of jumping. Tab will jump.")
                    }
                    Action::FindPrevious => Some("Shift+Enter always selects the previous match."),
                    _ => None,
                },
                prefix: if action == Action::Leader
                    || matches!(
                        action.scope(),
                        super::Scope::Queue
                            | super::Scope::Autocomplete
                            | super::Scope::Picker
                            | super::Scope::Workers
                            | super::Scope::Jobs
                            | super::Scope::TerminalMenu
                            | super::Scope::Worktree
                            | super::Scope::WorktreeName
                            | super::Scope::Permission
                            | super::Scope::Aside
                            | super::Scope::Sessions
                            | super::Scope::Models
                            | super::Scope::Stash
                            | super::Scope::Mcp
                    ) {
                    String::new()
                } else {
                    self.base.prefix(self.view)
                },
            },
            (Phase::Review { operation, next }, Some(action)) => {
                let mut lines = vec![
                    action.label().to_owned(),
                    format!("Current · {}", self.label(&self.base, action)),
                    format!("New · {}", self.label(next, action)),
                ];
                if action == Action::Leader {
                    lines.push("Changes all shortcuts that use the prefix.".to_owned());
                }
                // Include other commands whose effective keys will change.
                // A prefix edit affects every chord, so compare the keys
                // themselves, independent of the displayed prefix label.
                for &other in Action::ALL {
                    if other != action
                        && (next.active(other) != self.base.active(other)
                            || other == Action::Leader
                                && next.prefix(self.view) != self.base.prefix(self.view))
                    {
                        lines.push(format!(
                            "{} · {} → {}",
                            other.label(),
                            self.label(&self.base, other),
                            self.label(next, other)
                        ));
                    }
                }
                if action == Action::BusySteer {
                    lines.push(if next.busy_enter_steers() {
                        "When “Enter steers this turn” is visible, Enter sends your typed line to the active turn. This can incur model costs."
                    } else {
                        "Enter keeps your draft during a turn. Use Ctrl+S to steer explicitly."
                    }.to_owned());
                } else if action == Action::QueuedSteer {
                    lines.push(if next.queued_enter_steers() {
                        "With an empty draft, Enter sends the first queued line to the active turn when “Enter steers queued” and the full text are visible. This can incur model costs."
                    } else {
                        "With an empty draft, Enter pauses and reviews the queue."
                    }.to_owned());
                } else if action == Action::McpToggle {
                    lines.push("MCP manager only. Enter also opens the review. A separate Ctrl+Y is required to connect or disconnect.".to_owned());
                } else if action == Action::ModelConnect {
                    lines.push("Only in the model picker. Review the highlighted provider before connecting.".to_owned());
                } else if action == Action::StashDelete {
                    lines.push("Only in the memory stash. Press again after reviewing the draft. Delete also works.".to_owned());
                } else if action == Action::ModelFavorite {
                    lines.push("Only in the model picker. Your current model stays selected. F5 refreshes favorites.".to_owned());
                } else if action == Action::SessionPin {
                    lines.push(
                        "Only in Sessions. F2 renames, F3 archives or restores, and F5 refreshes."
                            .to_owned(),
                    );
                } else if action == Action::AsideFullscreen {
                    lines.push(
                        "Only inside /btw. Review the new layout before confirming.".to_owned(),
                    );
                } else if action == Action::AsideClose {
                    lines.push(
                        "Only inside /btw. Ctrl+C still closes the whole side thread.".to_owned(),
                    );
                } else if action == Action::PermissionFullscreen {
                    lines.push("Only in permission prompts. Changing the view leaves the request unanswered.".to_owned());
                } else if action.scope() == super::Scope::Pip {
                    lines.push("Only while a video is in picture-in-picture. The usual chat shortcut still works outside the player.".to_owned());
                } else if action.scope() == super::Scope::Worktree {
                    lines.push("Current project worktree list only. Creating, moving or removing needs a separate review.".to_owned());
                } else if action.scope() == super::Scope::WorktreeName {
                    lines.push(
                        "Only in a new worktree name. Shift+Tab restores the name you typed."
                            .to_owned(),
                    );
                } else if action.scope() == super::Scope::TerminalMenu {
                    lines.push("Only in the terminal list. Shell input and confirmation keys stay unchanged.".to_owned());
                } else if matches!(action.scope(), super::Scope::Workers | super::Scope::Jobs) {
                    let panel = if action.scope() == super::Scope::Workers {
                        "Workers"
                    } else {
                        "Jobs"
                    };
                    let note = if action == Action::WorkerActivity {
                        "Switch between active and recorded workers. Ctrl+A remains available."
                    } else if matches!(action, Action::WorkerStop | Action::JobStop) {
                        "Opens a stop review. A separate Ctrl+Y is required to request a stop."
                    } else {
                        "Only while browsing the list. Scrolling inside details or output stays the same."
                    };
                    lines.push(format!("{panel} only. {note}"));
                } else if action == super::Action::PickerSubmit {
                    lines.push("Choose a visible row in Models, Agents, Sessions, Tabs or Projects. Forms and reviews still use Enter.".to_owned());
                } else if action.scope() == super::Scope::Picker {
                    let choose = next
                        .modal_hint(super::Action::PickerSubmit)
                        .map(|key| format!(" {key} confirms the visible row."))
                        .unwrap_or_default();
                    lines.push(format!("Moves the highlight in Models, Agents, Sessions, Tabs and Projects.{choose}"));
                    if action == super::Action::PickerNext && next.agent_ctrl_n_moves() {
                        lines.push("Ctrl+N moves down in Agents instead of starting a chat. It still creates worktrees and the first session.".to_owned());
                    }
                } else if action.scope() == super::Scope::Autocomplete {
                    lines.push("Only in a completion list. A custom shortcut fills a slash command. Press Enter to confirm it.".to_owned());
                } else if action.scope() == super::Scope::Find {
                    let behavior = if next.find_enter_cycles() {
                        "Enter selects the next match. Tab jumps to it."
                    } else {
                        "Enter jumps to the selected match."
                    };
                    lines.push(format!(
                        "Only in session Find. {behavior} Shift+Enter selects the previous match."
                    ));
                } else if action == Action::QueueUndo {
                    lines.push("Queue only. Restore the selection or append it to a draft. Enter still restores to an empty draft.".to_owned());
                } else if action == Action::QueueDelete {
                    lines.push("Queue only. Press again after review to remove the selection. Del remains available.".to_owned());
                } else if matches!(operation, Operation::Replace | Operation::Add) {
                    lines.push(if action.review() {
                        "Only while reading changes. Find and review prompts keep their own keys."
                    } else {
                        "Takes priority over built-in prompt shortcuts."
                    }.to_owned());
                }
                Page::Review {
                    operation: operation.title(),
                    lines,
                    opt_in: self.base.enables_enter_steering(next),
                }
            }
            _ => Page::Find {
                query: &self.query,
                selected: self.selected,
                note: self.note.as_deref(),
                rows: matches
                    .into_iter()
                    .map(|a| {
                        (
                            a.label(),
                            self.label(&self.base, a),
                            self.base.get(a).is_some(),
                        )
                    })
                    .collect(),
            },
        }
    }

    fn stage(&mut self, action: Action, op: Operation, stroke: Option<Stroke>) {
        self.phase = Phase::Find;
        let mut keys = if let Some(existing) = self.base.get(action) {
            existing.keys.clone()
        } else {
            let mut active = self.base.active(action);
            if action == Action::Leader && self.base.prefix(self.view).contains("F11") {
                active.push(Stroke::pressed(KeyEvent::from(KeyCode::F(11)), false));
            }
            active
        };
        if let Some(key) = stroke {
            if key.config_token().is_none() || key.reserved() || !key.accepted_by(action) {
                self.note = Some("Unavailable key. Try a different shortcut.".into());
                return;
            }
            if let Some(binding) = self.base.0.iter().find(|b| {
                b.action != action
                    && b.action.overlaps(action)
                    && !key.shares_arrow(b.action, action)
                    && b.keys.iter().any(|k| k.matches(key) || key.matches(*k))
            }) {
                self.note = Some(format!(
                    "Used by {}. Change it first.",
                    binding.action.label()
                ));
                return;
            }
            if op == Operation::Replace {
                keys.clear();
            }
            if keys.iter().any(|k| k.matches(key) || key.matches(*k)) {
                self.note = Some("Already assigned to this command".into());
                return;
            }
            if keys.len() >= 4 {
                self.note = Some("Four shortcuts already. Remove one first.".into());
                return;
            }
            keys.push(key);
        } else if op == Operation::Remove {
            if keys.pop().is_none() {
                self.note = Some("No shortcut to remove".into());
                return;
            }
        } else {
            keys.clear();
        }
        // Ctrl+L is shared with Mini's clear-screen command and can
        // only be provided by the original default. The preview shows
        // the full resulting set before saving a custom replacement.
        keys.retain(|key| !key.reserved());
        let Some(next) = self
            .base
            .revised(action, (op != Operation::Reset).then_some(&keys))
        else {
            self.note = Some("Shortcut conflicts with an existing binding".into());
            return;
        };
        if next == self.base {
            self.note = Some("No change".into());
            return;
        }
        self.phase = Phase::Review {
            operation: op,
            next,
        };
    }

    pub(in crate::tui) fn input(&mut self, key: KeyEvent, painted: bool) -> Decision {
        if key.kind != KeyEventKind::Press {
            return Decision::Stay;
        }
        let ctrl = key.modifiers == Mods::CONTROL;
        let plain = key.modifiers.is_empty();
        if ctrl && matches!(key.code, KeyCode::Char('c' | 'C')) {
            return Decision::Leave;
        }
        if plain && key.code == KeyCode::Esc {
            if self.phase == Phase::Find {
                return Decision::Leave;
            }
            self.interrupt();
            return Decision::Stay;
        }
        if let Phase::Review { next, .. } = &self.phase {
            let confirm = if self.base.enables_enter_steering(next) {
                ctrl && matches!(key.code, KeyCode::Char('y' | 'Y'))
            } else {
                plain && key.code == KeyCode::Enter
            };
            return if painted && confirm {
                Decision::Save
            } else {
                Decision::Stay
            };
        }
        let matches = self.matches();
        let picked = matches.get(self.selected).copied();
        if let Phase::Record { operation, chord } = self.phase {
            if let Some(action) = picked.filter(|_| painted) {
                if action != Action::Leader
                    && matches!(action.scope(), super::Scope::Prompt | super::Scope::Pip)
                    && !chord
                    && self.base.is_leader(self.view, key)
                {
                    self.phase = Phase::Record {
                        operation,
                        chord: true,
                    };
                } else {
                    let stroke = if action.review() {
                        Stroke::review(key)
                    } else {
                        Stroke::pressed(key, chord)
                    };
                    self.stage(action, operation, Some(stroke));
                }
            }
            return Decision::Stay;
        }
        self.note = None;
        if plain && key.code == KeyCode::F(3) {
            return Decision::Leave;
        }
        if ctrl && matches!(key.code, KeyCode::Char('u' | 'U')) {
            self.query.clear();
            self.selected = 0;
        } else if plain && key.code == KeyCode::Backspace {
            self.query.pop();
            self.selected = 0;
        } else if plain
            && matches!(
                key.code,
                KeyCode::Down
                    | KeyCode::Up
                    | KeyCode::Home
                    | KeyCode::End
                    | KeyCode::PageDown
                    | KeyCode::PageUp
            )
        {
            let count = matches.len().max(1);
            self.selected = match key.code {
                KeyCode::Down => (self.selected + 1) % count,
                KeyCode::Up => (self.selected + count - 1) % count,
                KeyCode::Home => 0,
                KeyCode::End => count - 1,
                KeyCode::PageDown => (self.selected + 5).min(count - 1),
                _ => self.selected.saturating_sub(5),
            };
        } else if let KeyCode::Char(c) = key.code {
            if (key.modifiers - Mods::SHIFT).is_empty()
                && (c.is_ascii_alphanumeric() || " ._".contains(c))
            {
                if self.query.len() < 48 {
                    self.query.push(c);
                    self.selected = 0;
                }
                return Decision::Stay;
            }
        }
        if let Some(action) = picked.filter(|_| painted) {
            match key.code {
                KeyCode::Enter if plain => {
                    self.phase = Phase::Record {
                        operation: Operation::Replace,
                        chord: false,
                    }
                }
                KeyCode::Char('+' | '=') if (key.modifiers - Mods::SHIFT).is_empty() => {
                    self.phase = Phase::Record {
                        operation: Operation::Add,
                        chord: false,
                    }
                }
                KeyCode::Char('-') if plain => self.stage(action, Operation::Remove, None),
                KeyCode::Delete if plain => self.stage(action, Operation::Clear, None),
                KeyCode::Char('r' | 'R') if ctrl => self.stage(action, Operation::Reset, None),
                _ => {}
            }
        }
        Decision::Stay
    }

    pub(in crate::tui) fn save(&mut self, directory: &Path, root: &Path) -> Option<Keymap> {
        let Phase::Review { next, .. } = std::mem::replace(&mut self.phase, Phase::Find) else {
            return None;
        };
        if next.save_if_current(&self.base, directory, root).is_none() {
            self.note = Some("Not saved. File changed, locked or unavailable.".into());
            return None;
        }
        let prior = self.matches().get(self.selected).copied();
        self.base = next;
        if let Some(action) = prior {
            if let Some(index) = self.matches().iter().position(|a| *a == action) {
                self.selected = index;
            } else {
                self.query.clear();
                self.selected = Action::ALL
                    .iter()
                    .position(|a| *a == action)
                    .unwrap_or_default();
            }
        }
        self.note = Some("Saved for this user".into());
        Some(self.base.clone())
    }
}
