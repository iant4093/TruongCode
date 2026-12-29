//! Observe only per-user display preferences. Never reload providers,
//! commands, project files, permissions or other runtime configuration.

use super::{
    preference_store, AppState, Overlay, Setting, TranscriptDisplay, MAX_SETTINGS_BYTES, SETTINGS,
};
use std::path::{Path, PathBuf};
use tokio::{
    task::JoinHandle,
    time::{self, Duration, Interval, MissedTickBehavior},
};

impl Setting {
    fn live(self) -> bool {
        use Setting::*;
        // Keep consent and switches with external effects local. A second
        // terminal must never enable copying, editor access or extra output.
        match self {
            Mouse | CopySelection | NewChatLocation | RememberTabs | Title | TerminalStatus
            | DesktopAlerts | FileContext | MiniReplay | MiniReplies | Bell | ImagePreviews
            | SessionImages | CompactTabPreview | DiffSource | DiffChat | TurnTokens
            | EmojiWidth => false,
            Verbosity | Scrollbar | Exploration | Summaries | Thinking | Tools | Markdown
            | Diffs | OnSend | Animations | Hints | Tabs | OutputRate | FoldPrompts | Speed
            | Acceleration | Leader | ExtraLeader | LeaderDigits | AltArrows | TabLayout
            | TabWidth | CursorShape | CursorBlink | PasteSummary | MiniFooter | TurnSummary
            | Colors | DiffLayout | DiffTree | DiffContinuous | ReviewWrap | Sidebar => true,
        }
    }
}

// An automatic Git comparison or chat disclosure must still match
// owned settings outside the active workspace when requested.
pub(in crate::tui) fn saved_diff_preferences(
    directory: &Path,
    root: &Path,
) -> (super::ReviewSource, bool) {
    read(directory, root)
        .map(|view| (view.diff_source, view.diff_chat))
        .unwrap_or_default()
}

fn read(directory: &Path, root: &Path) -> Option<TranscriptDisplay> {
    let trusted = preference_store::trusted_directory(directory, root)?;
    let bytes = preference_store::read_owned(&trusted.join(SETTINGS), MAX_SETTINGS_BYTES).ok()?;
    match bytes {
        Some(bytes) => TranscriptDisplay::decode(&bytes).ok(),
        None => Some(TranscriptDisplay::default()),
    }
}

pub(in crate::tui) struct Save {
    previous: Option<TranscriptDisplay>,
    now: TranscriptDisplay,
    saved: bool,
}

impl Save {
    pub(in crate::tui) fn new(
        previous: Option<TranscriptDisplay>,
        now: TranscriptDisplay,
        saved: bool,
    ) -> Self {
        Self {
            previous,
            now,
            saved,
        }
    }

    fn changed(&self, setting: Setting) -> bool {
        self.previous.is_none_or(|mut before| {
            let previous = before;
            before.copy_setting(setting, self.now);
            previous != before
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::tui) struct Update {
    view: Option<TranscriptDisplay>,
    keys: Option<crate::tui::keymap::Keymap>,
}

struct Pending {
    directory: PathBuf,
    root: PathBuf,
    task: JoinHandle<Update>,
    stale: bool,
}

pub(in crate::tui) struct Watch {
    poll: Interval,
    pending: Option<Pending>,
    local: Vec<Setting>,
}

impl Watch {
    pub(in crate::tui) fn new() -> Self {
        let period = Duration::from_millis(750);
        let mut poll = time::interval_at(time::Instant::now() + period, period);
        poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
        Self {
            poll,
            pending: None,
            local: Vec::new(),
        }
    }

    pub(in crate::tui) fn invalidate(&mut self) {
        if let Some(job) = &mut self.pending {
            job.stale = true;
        }
    }

    pub(in crate::tui) fn record(&mut self, save: Save) {
        self.invalidate();
        self.local.retain(|setting| !save.changed(*setting));
        if !save.saved {
            // Keep the "active for this run" promise for each unsaved option.
            // Other options remain live after an unrelated write fails.
            self.local.extend(
                Setting::ALL
                    .into_iter()
                    .filter(|s| s.live() && save.changed(*s)),
            );
        }
    }

    /// The input loop can cancel this future at every keystroke. Retain
    /// one in-flight read so a slow filesystem cannot pile up workers.
    pub(in crate::tui) async fn next(&mut self, directory: &Path, root: &Path) -> Option<Update> {
        if self.pending.is_none() {
            self.poll.tick().await;
            let dir = directory.to_owned();
            let workspace = root.to_owned();
            self.pending = Some(Pending {
                directory: dir.clone(),
                root: workspace.clone(),
                task: tokio::task::spawn_blocking(move || Update {
                    view: read(&dir, &workspace),
                    keys: crate::tui::keymap::Keymap::read(&dir, &workspace),
                }),
                stale: false,
            });
        }
        let pending = self.pending.as_mut()?;
        let result = (&mut pending.task).await;
        let current = !pending.stale && pending.directory == directory && pending.root == root;
        self.pending = None;
        if current {
            result.ok()
        } else {
            None
        }
    }

    #[cfg(test)]
    fn apply(&self, state: &mut AppState, latest: TranscriptDisplay) -> bool {
        self.refresh(
            state,
            Update {
                view: Some(latest),
                keys: None,
            },
        )
    }

    pub(in crate::tui) fn refresh(&self, state: &mut AppState, latest: Update) -> bool {
        // Never change the meaning of a key sequence or a review mid-gesture.
        if !state.prompt_available()
            || state.selection.active()
            || state.leader_at.is_some()
            || !matches!(&state.overlay, Overlay::None | Overlay::Transcript { .. })
                && !matches!(&state.overlay, Overlay::Settings(menu) if menu.review.is_none() && menu.shortcuts.is_none())
        {
            return false;
        }
        let mut changed = false;
        if let Some(keys) = latest.keys {
            if keys != state.keymap {
                state.keymap = keys;
                changed = true;
            }
        }
        if let Some(latest) = latest.view {
            for option in Setting::ALL {
                if !option.live() || self.local.contains(&option) {
                    continue;
                }
                let old = state.view;
                state.view.copy_setting(option, latest);
                if state.view != old {
                    state.view_changed(option);
                    changed = true;
                }
            }
        }
        if changed {
            state.tab_pointer.clear();
            state.scrollbar_input = None;
            state.latest_pointer = None;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn external_view_changes_reanchor_once_without_sharing_consent_or_output() {
        let mut state = AppState::new(".");
        let watch = Watch::new();
        state.view.remember_tabs = true;
        state.view.file_context = false;
        state.view.mouse_capture = false;
        state.follow_latest = false;
        state.viewport_entry = Some(4);
        let latest = TranscriptDisplay {
            vertical_tabs: true,
            compact_tab_preview: true,
            diff_source: opencode_storage::review::ReviewSource::Committed,
            diff_chat: true,
            leader_ms: 750,
            f11_leader: true,
            mouse_capture: true,
            copy_on_select: true,
            wide_emoji: true,
            terminal_title: true,
            file_context: true,
            mini_replay_limit: 100,
            mini_quiet: true,
            ..TranscriptDisplay::default()
        };
        let previous = state.view;
        state.leader_at = Some(std::time::Instant::now());
        assert!(!watch.apply(&mut state, latest));
        state.leader_at = None;
        state.cancelling = true;
        assert!(!watch.apply(&mut state, latest));
        state.cancelling = false;
        assert_eq!(state.view, previous);
        assert!(watch.apply(&mut state, latest));
        assert_eq!(state.pending_jump, Some(4));
        assert_eq!(
            state.view,
            TranscriptDisplay {
                vertical_tabs: true,
                leader_ms: 750,
                f11_leader: true,
                ..previous
            }
        );
        assert_eq!(state.view.leader_window(), Duration::from_millis(750));
        state.pending_jump = None;
        assert!(!watch.apply(&mut state, latest));
        assert!(state.pending_jump.is_none());
    }

    #[tokio::test]
    async fn unsaved_choices_survive_disjoint_updates_until_explicit_success() {
        let mut watch = Watch::new();
        let mut state = AppState::new(".");
        let default = state.view;
        state.view.f11_leader = true;
        watch.record(Save::new(Some(default), state.view, false));
        let after = state.view;
        state.view.vertical_tabs = true;
        watch.record(Save::new(Some(after), state.view, true));
        let latest = TranscriptDisplay {
            leader_ms: 250,
            vertical_tabs: true,
            ..default
        };
        assert!(watch.apply(&mut state, latest));
        assert_eq!(
            state.view,
            TranscriptDisplay {
                f11_leader: true,
                ..latest
            }
        );
        let before = state.view;
        state.view.f11_leader = false;
        watch.record(Save::new(Some(before), state.view, true));
        assert!(watch.apply(&mut state, after));
        assert_eq!(state.view, after);
    }

    #[tokio::test]
    async fn late_preferences_do_not_replace_a_newer_save_or_cross_directories() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let root = dir.join("project");
        let mut watch = Watch::new();
        for stale in [true, false] {
            watch.pending = Some(Pending {
                directory: dir.to_owned(),
                root: root.clone(),
                task: tokio::spawn(async {
                    Update {
                        view: Some(TranscriptDisplay::default()),
                        keys: Some(Default::default()),
                    }
                }),
                stale: false,
            });
            let wrong_owner = dir.join("other");
            if stale {
                watch.record(Save::new(None, TranscriptDisplay::default(), true));
            }
            assert_eq!(
                watch
                    .next(dir, if stale { &root } else { &wrong_owner })
                    .await,
                None
            );
            assert!(watch.pending.is_none());
        }
    }

    #[test]
    fn live_reader_rejects_untrusted_or_invalid_changes_and_honors_removal() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let root = dir.join("project");
        fs::create_dir(&root).unwrap();
        let file = dir.join(SETTINGS);
        let valid = r#"{"leader_ms":500,"vertical_tabs":true}"#;
        fs::write(&file, valid).unwrap();
        assert_eq!(
            read(&dir, &root),
            Some(TranscriptDisplay {
                leader_ms: 500,
                vertical_tabs: true,
                ..TranscriptDisplay::default()
            })
        );
        assert_eq!(read(&dir, &dir), None);
        fs::write(root.join(SETTINGS), valid).unwrap();
        assert_eq!(read(&root, &dir), None);
        for invalid in [
            "{",
            r#"{"leader_ms":260}"#,
            r#"{"tab_width":999}"#,
            r#"{"unknown":true}"#,
        ] {
            fs::write(&file, invalid).unwrap();
            assert_eq!(read(&dir, &root), None);
        }
        fs::write(
            &file,
            format!("{}{}", valid, " ".repeat(MAX_SETTINGS_BYTES as usize)),
        )
        .unwrap();
        assert_eq!(read(&dir, &root), None);
        fs::remove_file(&file).unwrap();
        assert_eq!(read(&dir, &root), Some(TranscriptDisplay::default()));
        fs::hard_link(root.join(SETTINGS), &file).unwrap();
        assert_eq!(read(&dir, &root), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            fs::remove_file(&file).unwrap();
            symlink(root.join(SETTINGS), &file).unwrap();
            assert_eq!(read(&dir, &root), None);
            fs::remove_file(&file).unwrap();
            fs::write(&file, valid).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o666)).unwrap();
            assert_eq!(read(&dir, &root), None);
        }
    }
}
