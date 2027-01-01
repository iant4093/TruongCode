use super::{Action, Keymap, Stroke};
use crate::tui::{display::TranscriptDisplay, state::AppState};

impl Keymap {
    pub(in crate::tui) fn busy_enter_steers(&self) -> bool {
        self.bound_in(Stroke::PLAIN_ENTER, super::Scope::Busy) == Some(Action::BusySteer)
    }

    pub(in crate::tui) fn queued_enter_steers(&self) -> bool {
        self.bound_in(Stroke::PLAIN_ENTER, super::Scope::EmptyBusy) == Some(Action::QueuedSteer)
    }

    pub(super) fn enables_enter_steering(&self, next: &Self) -> bool {
        (!self.busy_enter_steers() && next.busy_enter_steers())
            || (!self.queued_enter_steers() && next.queued_enter_steers())
    }

    pub(in crate::tui) fn find_enter_cycles(&self) -> bool {
        self.bound_in(Stroke::PLAIN_ENTER, super::Scope::Find) == Some(Action::FindNext)
    }

    pub(in crate::tui) fn modal_shortcut(
        &self,
        action: Action,
        key: crossterm::event::KeyEvent,
    ) -> bool {
        key.kind == crossterm::event::KeyEventKind::Press
            && self.active(action).contains(&Stroke::pressed(key, false))
    }

    pub(in crate::tui) fn modal_hint(&self, action: Action) -> Option<String> {
        self.active(action).first().map(|key| key.label(""))
    }

    pub(in crate::tui) fn permission_shortcut(&self, key: crossterm::event::KeyEvent) -> bool {
        self.modal_shortcut(Action::PermissionFullscreen, key)
    }

    pub(in crate::tui) fn mcp_toggle_hint(&self, filtering: bool) -> Option<String> {
        self.active(Action::McpToggle)
            .into_iter()
            .find(|key| !filtering || *key != Stroke::MCP_SPACE)
            .map(|key| key.label(""))
    }

    pub(in crate::tui) fn permission_hint(&self) -> Option<String> {
        self.modal_hint(Action::PermissionFullscreen)
    }

    pub(in crate::tui) fn model_favorite_shortcut(&self, key: crossterm::event::KeyEvent) -> bool {
        self.modal_shortcut(Action::ModelFavorite, key)
    }

    pub(in crate::tui) fn model_favorite_hint(&self) -> Option<String> {
        self.modal_hint(Action::ModelFavorite)
    }

    pub(in crate::tui) fn session_pin_shortcut(&self, key: crossterm::event::KeyEvent) -> bool {
        self.modal_shortcut(Action::SessionPin, key)
    }

    pub(in crate::tui) fn session_pin_hint(&self) -> Option<String> {
        self.modal_hint(Action::SessionPin)
    }

    pub(in crate::tui) fn find_shortcuts(&self) -> Option<(String, String)> {
        if self.get(Action::FindNext).is_none() && self.get(Action::FindPrevious).is_none() {
            return None;
        }
        let label = |action| {
            self.active(action)
                .into_iter()
                .filter(|key| *key != Stroke::PLAIN_ENTER)
                .map(|key| key.label(""))
                .collect::<Vec<_>>()
                .join(" / ")
        };
        Some((label(Action::FindNext), label(Action::FindPrevious)))
    }

    /// Only plain function keys for the two visibility rows carry into
    /// the unfiltered display menu. Other prompt actions stay outside.
    pub(in crate::tui) fn visibility_key(
        &self,
        key: crossterm::event::KeyEvent,
    ) -> Option<crate::tui::display::Setting> {
        use crate::tui::display::Setting;
        use crossterm::event::{KeyCode, KeyEventKind};
        if key.kind != KeyEventKind::Press
            || !key.modifiers.is_empty()
            || !matches!(key.code, KeyCode::F(_))
        {
            return None;
        }
        let stroke = Stroke::pressed(key, false);
        [
            (Action::Thinking, Setting::Thinking),
            (Action::Tools, Setting::Tools),
        ]
        .into_iter()
        .find_map(|(action, setting)| self.active(action).contains(&stroke).then_some(setting))
    }

    /// The original Ctrl+F and Super+F help row represents one binding.
    /// When a replacement owns Find or Ctrl+F, only mapped keys may run it.
    pub(in crate::tui) fn default_find(&self) -> bool {
        self.0.is_empty() || !self.changed(Action::Find)
    }

    pub(in crate::tui) fn queue_on_f8(&self) -> bool {
        self.function_key_free(8)
    }

    pub(in crate::tui) fn stash_on_f9(&self) -> bool {
        Stroke::parse("f9").is_some_and(|key| self.active(Action::StashPrompt).contains(&key))
    }

    fn function_key_free(&self, number: u8) -> bool {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        self.unassigned(KeyEvent::new(KeyCode::F(number), KeyModifiers::NONE))
    }

    pub(super) fn active(&self, action: Action) -> Vec<Stroke> {
        if let Some(binding) = self.get(action) {
            // Two explicitly assigned media actions may share a chord.
            // A single draft binding still displaces the session default.
            return binding
                .keys
                .iter()
                .copied()
                .filter(|s| {
                    self.bound_in(*s, action.scope()).is_some_and(|owner| {
                        owner == action
                            || action.shares_media_key(owner)
                            || s.shares_arrow(owner, action)
                    })
                })
                .collect();
        }
        if let Some(number) = action.pip_function() {
            return self.pip_function(number).into_iter().collect();
        }
        action
            .initial_keys()
            .unwrap_or_default()
            .into_iter()
            .filter(|key| {
                self.bound_in(*key, action.scope())
                    .is_none_or(|owner| key.shares_arrow(owner, action))
            })
            .collect()
    }

    pub(in crate::tui) fn popup_fills(&self) -> bool {
        self.0.iter().any(|b| {
            matches!(
                b.action,
                Action::AutocompleteSelect | Action::AutocompleteComplete
            ) && b.keys.iter().any(|k| !b.previous.contains(k))
        })
    }

    pub(in crate::tui) fn popup_hint(&self, original: &str) -> Option<String> {
        use Action::*;
        let actions: &[Action] = match original {
            "↑ ↓" => &[AutocompletePrevious, AutocompleteNext],
            "Enter / Tab" => &[AutocompleteSelect, AutocompleteComplete],
            "Enter" => &[AutocompleteSelect],
            "Tab" => &[AutocompleteComplete],
            "Esc" => &[AutocompleteHide],
            _ => return None,
        };
        actions
            .iter()
            .any(|action| self.get(*action).is_some())
            .then(|| {
                actions
                    .iter()
                    .flat_map(|action| self.active(*action))
                    .map(|key| key.label(""))
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
    }

    pub(in crate::tui) fn popup_title(&self, mut title: String, width: u16) -> String {
        if !self.has_popup_keys() {
            return title;
        }
        use Action::*;
        for (action, hint) in [
            (AutocompleteSelect, "choose"),
            (AutocompleteComplete, "fill"),
            (AutocompletePrevious, "prev"),
            (AutocompleteNext, "next"),
            (AutocompleteHide, "hide"),
        ] {
            if self.get(action).is_none() {
                continue;
            }
            let label = self.label_for(action, "");
            if label == "Unbound" {
                continue;
            }
            let extra = format!("· {label} {hint} ");
            if ratatui::text::Span::raw(&title).width() + extra.chars().count() + 2
                <= usize::from(width)
            {
                title.push_str(&extra);
            }
        }
        title
    }

    pub(super) fn label_for(&self, action: Action, leader: &str) -> String {
        let mut keys = self.active(action);
        if leader == "Unbound" {
            keys.retain(|key| !key.leader);
        }
        if keys.is_empty() {
            return "Unbound".to_owned();
        }
        keys.into_iter()
            .map(|key| key.label(leader))
            .collect::<Vec<_>>()
            .join(" / ")
    }

    /// Some help lines pair opposite commands and abbreviate their shared
    /// modifiers. Replace the whole pair if either half was reassigned.
    fn paired(&self, key: &str) -> &'static [Action] {
        use Action::*;
        match key {
            "Ctrl+Tab / Ctrl+Shift+Tab" | "Ctrl+X [ / ]" => &[NextTab, PreviousTab],
            "Ctrl+X D / U" => &[CloseTab, ReopenTab],
            "Ctrl+X { / }" => &[HistoryBack, HistoryForward],
            "Alt+Shift+↑ / ↓" => &[UnreadPrevious, UnreadNext],
            "Ctrl+X ↓ / ↑" => &[Child, Parent],
            "Ctrl+X ← / →" => &[PreviousSibling, NextSibling],
            "PgUp / PgDn" => &[PageUp, PageDown],
            "Alt+PgUp / PgDn" => &[PreviousMessage, NextMessage],
            "Ctrl+Home / End" => &[First, Latest],
            "Ctrl+F / Super+F" => &[Find],
            "Ctrl+F in Models" => &[ModelFavorite],
            "Ctrl+F in Sessions" => &[SessionPin],
            "Ctrl+F in a permission prompt" => &[PermissionFullscreen],
            "Ctrl+F in /btw" => &[AsideFullscreen],
            "F2 / Shift+F2" => &[Recent, RecentReverse],
            // Single view overrides still use the compact group below.
            // A remapped restore removes the group's only fixed key.
            "F9 / Shift+F9 / F10" if self.changed(RestorePrompt) => {
                &[StashPrompt, RestorePrompt, StashList]
            }
            "Ctrl+X . or Ctrl+F2" => &[Favorite],
            "Ctrl+X , or Ctrl+Shift+F2" => &[FavoriteReverse],
            "Shift+Tab / F4" => &[Agent, PreviousAgent],
            "Ctrl+← / → or Alt+B / F" => {
                &[PreviousWord, NextWord, SelectPreviousWord, SelectNextWord]
            }
            "Ctrl+A / E" => &[LineStart, LineEnd, SelectLineStart, SelectLineEnd],
            "Alt+A / E" => &[VisualStart, VisualEnd, SelectVisualStart, SelectVisualEnd],
            "Shift+arrows" => &[SelectLeft, SelectRight, SelectUp, SelectDown],
            "Shift+Home / End" => &[SelectBufferStart, SelectBufferEnd],
            "Alt+U / K" => &[DropToEnd, DropToStart],
            "Ctrl+Shift+D" => &[DropLine],
            "Ctrl+- / Ctrl+." => &[Undo, Redo],
            "Shift+Enter / Alt+Enter" => &[Newline],
            "Ctrl+N" => &[New],
            "Ctrl+L / Ctrl+R" => &[Sessions],
            "Ctrl+T" => &[Variant],
            "Ctrl+W / Alt+Backspace" => &[DropWord],
            "Ctrl+Delete / Alt+D" => &[DeleteWord],
            "F3 or /view" => &[Settings],
            "F6" => &[Thinking],
            "F7" => &[Tools],
            "Tab" => &[Mode],
            _ => &[],
        }
    }

    pub(super) fn changed(&self, action: Action) -> bool {
        self.get(action).is_some()
            || action.initial_keys().is_some_and(|keys| {
                keys.iter()
                    .any(|s| self.bound_in(*s, action.scope()).is_some())
            })
    }

    pub(in crate::tui) fn retain_help(&self, key: &str) -> bool {
        if self.0.is_empty() {
            return true;
        }
        if self.split_group(key) || self.paired(key).iter().any(|a| self.changed(*a)) {
            return false;
        }
        // Suppress an original single-action hint (for example F5 or
        // Ctrl+X M) if the user now assigns that key to a different action.
        let shortcut = key.split(" or ").next().unwrap_or(key);
        let chord = shortcut
            .strip_prefix("Ctrl+X ")
            .map(|s| format!("<leader>{s}"));
        Stroke::parse(chord.as_deref().unwrap_or(shortcut))
            .is_none_or(|k| self.bound(k).is_none() && !self.replaced(k))
    }

    pub(in crate::tui) fn help_group<'a>(
        &self,
        key: &'a str,
        action: &'static str,
    ) -> (&'a str, &'static str) {
        if !self.0.is_empty() {
            match key {
                "Ctrl+X Y or /paste-image" if !self.retain_help("Ctrl+X Y") => {
                    return ("/paste-image", action)
                }
                "Ctrl+↑ / ↓"
                    if ["ctrl+up", "ctrl+down"].iter().any(|key| {
                        Stroke::parse(key).is_some_and(|stroke| {
                            self.bound(stroke).is_some() || self.replaced(stroke)
                        })
                    }) =>
                {
                    return ("Ctrl+P", "Search prompt history or Return to draft")
                }
                "Up / Down"
                    if self.changed(Action::HistoryPrevious)
                        || self.changed(Action::HistoryNext) =>
                {
                    return ("Up / Down", "Move by row or select tools")
                }
                "Enter or Ctrl+U in /queue" if self.changed(Action::QueueUndo) => {
                    return ("Enter in /queue", action)
                }
                "F3 then Ctrl+K" if self.changed(Action::Settings) => {
                    return ("Settings · Ctrl+K", action)
                }
                "Ctrl+Q or F8 / Ctrl+K" if !self.queue_on_f8() => {
                    return ("Ctrl+Q / Ctrl+K", action)
                }
                "F9 / Shift+F9 / F10" if !self.stash_on_f9() => {
                    return if self.changed(Action::StashList) {
                        ("Shift+F9", "Restore a draft · Ctrl+P to stash")
                    } else {
                        (
                            "Shift+F9 / F10",
                            "Restore / browse drafts · Ctrl+P to stash",
                        )
                    }
                }
                "F9 / Shift+F9 / F10" if self.changed(Action::StashList) => {
                    return ("F9 / Shift+F9", "Stash or restore a draft")
                }
                "Ctrl+L / Ctrl+R"
                    if [
                        Action::Pin1,
                        Action::Pin2,
                        Action::Pin3,
                        Action::Pin4,
                        Action::Pin5,
                        Action::Pin6,
                        Action::Pin7,
                        Action::Pin8,
                        Action::Pin9,
                    ]
                    .into_iter()
                    .any(|a| self.changed(a)) =>
                {
                    return (key, "Sessions")
                }
                _ => {}
            }
        }
        (key, action)
    }

    pub(in crate::tui) fn rows(
        &self,
        view: TranscriptDisplay,
        leader_only: bool,
    ) -> Vec<(String, &'static str)> {
        if self.0.is_empty() {
            return Vec::new();
        }
        let prefix = self.prefix(view);
        let mut rows: Vec<_> = Action::ALL
            .iter()
            .copied()
            .filter(|action| {
                if leader_only && !self.active(*action).iter().any(|s| s.leader) {
                    return false;
                }
                // Preserve the remaining half of an abbreviated pair
                // when its shared help row no longer describes both keys.
                self.changed(*action)
                    // Both default cycle rows live in the leader section,
                    // which goes away even while Ctrl+F2 still works.
                    || (!leader_only
                        && prefix == "Unbound"
                        && matches!(action, Action::Favorite | Action::FavoriteReverse))
                    || (*action == Action::HistoryPrevious && self.changed(Action::HistoryNext))
                    || (*action == Action::HistoryNext && self.changed(Action::HistoryPrevious))
                    || crate::tui::input::EDIT_BINDINGS
                        .iter()
                        .chain(crate::tui::input::KEY_BINDINGS)
                        .any(|(key, _)| self.paired(key).contains(action) && !self.retain_help(key))
            })
            .map(|a| {
                let shared = a == Action::Media
                    && self
                        .active(a)
                        .iter()
                        .any(|key| self.bound(*key) == Some(Action::PromptMedia));
                let label = if shared {
                    "Open session gallery · shared keys prefer staged files"
                } else {
                    a.label()
                };
                (self.label_for(a, &prefix), label)
            })
            .collect();
        self.split_rows(&mut rows, view, &prefix, leader_only);
        rows
    }

    pub(in crate::tui) fn prefix(&self, view: TranscriptDisplay) -> String {
        if self.get(Action::Leader).is_some() {
            return self.label_for(Action::Leader, "");
        }
        if self.0.is_empty() {
            return view.leader_label().to_owned();
        }
        let main = !self.active(Action::Leader).is_empty();
        let f11 = view.f11_leader
            && self
                .bound(Stroke::pressed(
                    crossterm::event::KeyEvent::from(crossterm::event::KeyCode::F(11)),
                    false,
                ))
                .is_none();
        match (main, f11) {
            (true, true) => "Ctrl+X/F11",
            (true, false) => "Ctrl+X",
            (false, true) => "F11",
            (false, false) => "Unbound",
        }
        .to_owned()
    }
}
impl AppState {
    /// Match the same native hints that help and the slash popup show.
    /// Only the popup has a fixed single-line description budget.
    pub(in crate::tui) fn command_description<'a>(
        &self,
        command: &'a crate::tui::completions::SlashCommand,
        width: Option<usize>,
    ) -> std::borrow::Cow<'a, str> {
        use crate::tui::completions::{BuiltinCommand as B, SlashCommandKind};
        use std::borrow::Cow;
        let description = command.description.as_str();
        let SlashCommandKind::Builtin(builtin) = command.kind else {
            return Cow::Borrowed(description);
        };
        if command.name != builtin.name() || description != builtin.description() {
            return Cow::Borrowed(description);
        }
        let (id, default) = match builtin {
            B::Agent => return Cow::Borrowed(description.trim_end_matches(" (T98)")),
            B::Find => (Action::Find.id(), "Ctrl+F"),
            B::Help => ("", "F1"),
            B::Editor => (Action::PromptEditor.id(), "Ctrl+X E"),
            B::View => (Action::Settings.id(), "F3"),
            B::Worktrees => (Action::Worktrees.id(), "Ctrl+X W"),
            B::Reload => (Action::Reload.id(), "Ctrl+X R"),
            B::Fast => ("", "Ctrl+X F"),
            B::Queue => (Action::Queue.id(), "Ctrl+X Q"),
            B::Media => (Action::Media.id(), "Ctrl+X I"),
            B::Diagnostics => (Action::Diagnostics.id(), "Ctrl+X L"),
            B::Export => (Action::Export.id(), "Ctrl+X X"),
            B::Skills => (Action::Skills.id(), "F5"),
            _ => return Cow::Borrowed(description),
        };
        let Some((before, after)) = description.split_once(default) else {
            return Cow::Borrowed(description);
        };
        let key = if builtin == B::Media {
            self.session_media_key().unwrap_or_default()
        } else {
            crate::tui::render::transcript_shortcut(self, id, default, "")
        };
        if !key.is_empty()
            && width.is_none_or(|room| {
                use ratatui::text::Span;
                Span::raw(before).width() + Span::raw(key.as_str()).width() <= room
            })
        {
            if key == default {
                return Cow::Borrowed(description);
            }
            return Cow::Owned(format!("{before}{key}{after}"));
        }
        match after.strip_prefix(" or ") {
            Some(alias) => Cow::Owned(format!("{before}{alias}")),
            None => Cow::Borrowed(before.trim_end_matches(" · ")),
        }
    }

    // The built-in chord works for either receipt. An opt-in session
    // undo binding reviews only a saved prompt without a custom agent.
    pub(in crate::tui) fn interruption_keys(
        &self,
        saved: bool,
    ) -> (Option<String>, Option<String>) {
        let undo = if saved
            && self.active_agent.is_none()
            && self.turn_redo.is_none()
            && self.goal_run.is_none()
            && self.tabs.running.is_empty()
            && self.queued().is_none()
        {
            self.first_live_key(self.keymap.active(Action::UndoTurn))
        } else {
            None
        };
        (self.fixed_leader_hint("s"), undo)
    }

    // Mapped queue keys use the palette's native-command check. The
    // original leader chord can still open its own picker directly.
    pub(in crate::tui) fn queue_review_key(&self, native: bool) -> Option<String> {
        if self.keymap.get(Action::Queue).is_some() && (!native || !self.overlay.is_none()) {
            return None;
        }
        self.first_live_key(self.keymap.active(Action::Queue))
    }

    // Ctrl+arrows are independent of the normal movement bindings, but
    // a profile can assign them to another action in the composer.
    fn history_key(&self, action: Action, fallback: &str) -> Option<String> {
        self.first_live_key(self.keymap.active(action)).or_else(|| {
            let key = Stroke::parse(fallback)?;
            (self.keymap.bound(key).is_none() && !self.keymap.replaced(key)).then(|| key.label(""))
        })
    }

    pub(in crate::tui) fn next_prompt_key(&self) -> Option<String> {
        self.history_key(Action::HistoryNext, "ctrl+down")
    }

    pub(in crate::tui) fn previous_prompt_key(&self) -> Option<String> {
        self.history_key(Action::HistoryPrevious, "ctrl+up")
    }

    pub(in crate::tui) fn leader_label(&self) -> String {
        self.keymap.prefix(self.view)
    }

    pub(in crate::tui) fn key_hint(
        &self,
        id: &str,
        original: &'static str,
    ) -> std::borrow::Cow<'static, str> {
        use std::borrow::Cow;
        if self.keymap.0.is_empty() && !self.view.f11_leader {
            return Cow::Borrowed(original);
        }
        let prefix = self.leader_label();
        if let Some(action) = Action::from_id(id) {
            if self.keymap.changed(action) || action.scope() == super::Scope::Queue {
                let key = self.keymap.label_for(action, &prefix);
                return Cow::Owned(if key == "Unbound" { String::new() } else { key });
            }
        }
        if original.starts_with("Ctrl+X ") {
            if prefix == "Unbound" || !self.keymap.retain_help(original) {
                return Cow::Borrowed("");
            }
            return Cow::Owned(original.replacen("Ctrl+X", &prefix, 1));
        }
        if self.keymap.retain_help(original) {
            Cow::Borrowed(original)
        } else {
            Cow::Borrowed("")
        }
    }

    pub(in crate::tui) fn shortcut_text(&self, text: &str) -> String {
        if self.keymap.0.is_empty() {
            return text.to_owned();
        }
        let prefix = self.leader_label();
        // Only static help descriptions and generated binding labels enter here.
        // Never transform prompts, command bodies or provider output.
        let text = if prefix == "Unbound" || !self.keymap.retain_help("Ctrl+X S") {
            text.trim_end_matches(" · Ctrl+X S recover prompt")
        } else {
            text
        };
        if text.contains("Ctrl+X T") {
            let tabs = self.short_hint("session.tab.list", "Ctrl+X T", "/tabs");
            return text.replace("Ctrl+X T", &tabs);
        }
        text.replace("Ctrl+X ", &format!("{prefix} "))
    }
}
