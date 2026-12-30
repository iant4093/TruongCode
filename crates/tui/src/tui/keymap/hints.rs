//! UI hints are derived from the same effective bindings as dispatch.
//! A suffix is usable while the leader is pending only if it still belongs
//! to the displayed command. Never suggest a direct accelerator in that state.
use super::{Action, Keymap, Stroke};
use crate::tui::{display::TranscriptDisplay, state::AppState};

const TAB_KEYS: [Action; 10] = [
    Action::Tab1,
    Action::Tab2,
    Action::Tab3,
    Action::Tab4,
    Action::Tab5,
    Action::Tab6,
    Action::Tab7,
    Action::Tab8,
    Action::Tab9,
    Action::Tab10,
];

impl Keymap {
    fn free_suffix(&self, suffix: &str) -> bool {
        Stroke::parse(&format!("<leader>{suffix}"))
            .is_some_and(|stroke| self.bound(stroke).is_none() && !self.replaced(stroke))
    }

    fn group_changed(&self, suffixes: &str) -> bool {
        suffixes
            .chars()
            .any(|ch| !self.free_suffix(&ch.to_string()))
    }

    pub(super) fn split_group(&self, key: &str) -> bool {
        match key {
            "Ctrl+X P / W / R" => self.group_changed("pwr"),
            "Ctrl+X A / N / H" => self.group_changed("anh"),
            "Ctrl+X T / 1…0" => {
                self.group_changed("t1234567890") || TAB_KEYS.iter().any(|a| self.changed(*a))
            }
            _ => false,
        }
    }

    // Broad ranges such as "1…0" become misleading as soon as one key
    // changes hands. Only expand affected groups. Remapped commands already
    // have their own row, including alternates and explicit removals.
    pub(super) fn split_rows(
        &self,
        rows: &mut Vec<(String, &'static str)>,
        view: TranscriptDisplay,
        prefix: &str,
        leader_only: bool,
    ) {
        if prefix != "Unbound" {
            for (group, members) in [
                (
                    "Ctrl+X P / W / R",
                    [
                        ("P", "Browse projects"),
                        ("W", "Browse worktrees"),
                        ("R", "Reload workspace"),
                    ],
                ),
                (
                    "Ctrl+X A / N / H",
                    [
                        ("A", "Review editor selection"),
                        ("N", "Next editor selection"),
                        ("H", "Clear editor selection"),
                    ],
                ),
            ] {
                if self.split_group(group) {
                    for (suffix, label) in members {
                        if self.free_suffix(suffix) {
                            rows.push((format!("{prefix} {suffix}"), label));
                        }
                    }
                }
            }
        }
        if prefix != "Unbound" && !self.split_group("Ctrl+X T / 1…0") {
            return;
        }
        if !leader_only {
            let digits: Vec<_> = TAB_KEYS
                .iter()
                .enumerate()
                .filter(|(_, action)| !self.changed(**action))
                .map(|(i, _)| ((i + 1) % 10).to_string())
                .collect();
            if !digits.is_empty() {
                rows.push((
                    format!("Ctrl+{}", digits.join(" / ")),
                    "Switch to numbered tab",
                ));
            }
        }
        if prefix == "Unbound" {
            return;
        }
        if self.free_suffix("T") {
            rows.push((format!("{prefix} T"), "Find tabs"));
        }
        let digits: Vec<_> = "1234567890"
            .chars()
            .map(|c| c.to_string())
            .filter(|s| self.free_suffix(s))
            .collect();
        if !digits.is_empty() {
            let label = if view.leader_pins {
                "Open corresponding pin or tab 10 for 0"
            } else {
                "Switch to numbered tab"
            };
            rows.push((format!("{prefix} {}", digits.join(" / ")), label));
        }
    }
}

impl AppState {
    /// Short UI labels have room for one complete, currently usable chord.
    pub(super) fn first_live_key(&self, keys: impl IntoIterator<Item = Stroke>) -> Option<String> {
        let prefix = self.leader_label();
        let prefix = prefix.split(" / ").next()?;
        let prefix = prefix.strip_suffix("/F11").unwrap_or(prefix);
        let key = keys.into_iter().find(|key| {
            (!key.leader || prefix != "Unbound")
                && self
                    .pip
                    .as_ref()
                    .is_none_or(|player| player.keys.bound(*key).is_none())
        })?;
        Some(key.label(prefix))
    }

    pub(in crate::tui) fn favorite_cycle_keys(&self) -> [Option<String>; 2] {
        [Action::Favorite, Action::FavoriteReverse]
            .map(|action| self.first_live_key(self.keymap.active(action)))
    }

    pub(in crate::tui) fn fixed_leader_hint(&self, suffix: &str) -> Option<String> {
        let key = Stroke::parse(&format!("<leader>{suffix}"))?;
        if self.keymap.bound(key).is_some() || self.keymap.replaced(key) {
            return None;
        }
        self.first_live_key([key])
    }

    // A shared key opens the draft viewer while files are staged. A
    // session-only hint must then use another key, or omit the shortcut.
    pub(in crate::tui) fn session_media_key(&self) -> Option<String> {
        // A mapped shortcut uses the palette's native-command check. The
        // built-in leader chord still opens the viewer directly.
        if self.keymap.get(Action::Media).is_some() && !self.media_command_present() {
            return None;
        }
        self.first_live_key(self.keymap.active(Action::Media).into_iter().filter(|key| {
            !self.has_files() || self.keymap.bound(*key) != Some(Action::PromptMedia)
        }))
    }

    pub(in crate::tui) fn draft_media_key(&self) -> Option<String> {
        self.worker_parent.is_none().then_some(())?;
        self.first_live_key(self.keymap.active(Action::PromptMedia))
    }

    pub(in crate::tui) fn staged_media_key(&self) -> Option<String> {
        self.draft_media_key().or_else(|| self.session_media_key())
    }

    pub(in crate::tui) fn editor_context_key(
        &self,
        action: crate::tui::editor_context::Action,
    ) -> Option<String> {
        use crate::tui::editor_context::Action as Context;
        match action {
            Context::Clear => self.first_live_key(self.keymap.active(Action::ClearEditorContext)),
            Context::Review => self.fixed_leader_hint("a"),
            Context::Next => self.fixed_leader_hint("n"),
        }
    }

    pub(in crate::tui) fn attachment_review_key(&self) -> Option<String> {
        let prefix = self.leader_label();
        (prefix != "Unbound" && self.keymap.free_suffix("-")).then(|| format!("{prefix} -"))
    }

    /// Pick one complete, usable accelerator or a command that is still available.
    pub(in crate::tui) fn short_hint(
        &self,
        id: &str,
        original: &'static str,
        fallback: &'static str,
    ) -> String {
        let hint = self.key_hint(id, original);
        hint.split(" / ")
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback)
            .to_owned()
    }

    pub(in crate::tui) fn live_tab_key(&self, number: usize) -> String {
        if self.keymap.0.is_empty() {
            return self.view.tab_hint(number);
        }
        let prefix = self.leader_label();
        if let Some(&action) = number.checked_sub(1).and_then(|i| TAB_KEYS.get(i)) {
            let digit = (number % 10).to_string();
            if (!self.view.leader_pins || number == 10)
                && prefix != "Unbound"
                && self.keymap.free_suffix(&digit)
            {
                return format!("{prefix} {digit}");
            }
            if let Some(stroke) = self
                .keymap
                .active(action)
                .into_iter()
                .find(|k| !k.leader || prefix != "Unbound")
            {
                return stroke.label(&prefix);
            }
        }
        self.short_hint("session.tab.list", "Ctrl+X T", "/tabs")
    }

    fn leader_suffix(&self, action: Action) -> Option<String> {
        self.keymap
            .active(action)
            .into_iter()
            .find(|key| {
                key.leader
                    && self
                        .pip
                        .as_ref()
                        .is_none_or(|player| player.keys.bound(*key).is_none())
            })
            .map(|stroke| stroke.label("").trim_start().to_owned())
    }

    /// Mini can explain that editing resumes after the turn. Do not
    /// advertise this binding as a live command during generation.
    pub(in crate::tui) fn idle_editor_suffix(&self) -> Option<String> {
        if self.busy && self.prompt_shortcut_ready() && self.can_edit_externally(false) {
            self.leader_suffix(Action::PromptEditor)
        } else {
            None
        }
    }

    pub(in crate::tui) fn leader_controls(&self) -> Vec<(String, &'static str)> {
        let mut controls = Vec::with_capacity(4);
        for (action, label) in [
            (Action::Tabs, "tabs"),
            (Action::Models, "models"),
            (Action::Queue, "queue"),
            (Action::PromptEditor, "editor"),
        ] {
            if action == Action::PromptEditor && !self.editor_shortcut_ready() {
                continue;
            }
            if let Some(key) = self.leader_suffix(action) {
                controls.push((key, label));
            }
        }
        controls
    }
}
