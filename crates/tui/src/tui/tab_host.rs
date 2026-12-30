//! Switching tabs does not cancel a runner, start a turn or acknowledge a
//! completion notice. An existing live turn resumes with its original host.
use super::{load_replay, Host, NoticeKind, Overlay, SessionRecord, SqliteRepository, Uuid};
use crate::tui::{
    lineage::{Picker, Row},
    navigation::RenameTarget,
    sessions::{validate_session_title, SessionTitleEditor},
    state::{TabAction, TranscriptEntry},
    tabs::{
        persistence::{Entry, Store, LIMIT},
        ActionFrame, Destination, Mention, Rename, Tab, TitleState, TitleSuggestion,
    },
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const STALE: &str = "That tab changed or left this workspace. Use /sessions to check saved chats.";

// A first title can arrive between listing the tabs and loading the replay.
// Do not accept a rename, a time bump by itself, or changes to any other field.
pub(super) fn confirmed_row(
    repo: &SqliteRepository,
    expected: &SessionRecord,
) -> Result<SessionRecord, &'static str> {
    let row = repo
        .get_session(expected.id)
        .map_err(|_| STALE)?
        .ok_or(STALE)?;
    if &row != expected {
        if !expected.title.trim().is_empty()
            || row.title.trim().is_empty()
            || row.updated_at <= expected.updated_at
        {
            return Err(STALE);
        }
        let mut titled = expected.clone();
        titled.title.clone_from(&row.title);
        titled.updated_at = row.updated_at;
        if row != titled {
            return Err(STALE);
        }
    }
    Ok(row)
}

pub(super) fn load_checked_tab<T>(
    repo: &SqliteRepository,
    expected: &SessionRecord,
    mut load: impl FnMut(&SessionRecord) -> Result<T, &'static str>,
) -> Result<(T, SessionRecord), &'static str> {
    let mut replay = load(expected)?;
    let row = confirmed_row(repo, expected)?;
    if &row != expected {
        // Discard the old replay even for the first title. A turn could have
        // appended messages in the same interval. A second change fails closed.
        drop(replay);
        replay = load(&row)?;
        confirmed_row(repo, &row)?;
    }
    if row.parent_id.is_none() && !repo.unarchived_session_owners(&[row.id], false)
        .is_ok_and(|owners| matches!(owners.as_slice(), [(id, path, created)] if *id == row.id && path == &row.workspace_path && *created == row.created_at)) {
        return Err(STALE);
    }
    Ok((replay, row))
}

impl Host {
    fn checked_picker_row(&self, frame: &ActionFrame) -> Option<(SessionRecord, super::Guard)> {
        if ActionFrame::capture(&self.state, frame.screen).as_deref() != Some(frame)
            || self.active_preview.is_some()
            || self.active_excerpt.is_some()
            || self.job_review.is_some()
            || self.worker_review.is_some()
        {
            return None;
        }
        if let Some(draft) = self
            .state
            .tabs
            .rename
            .as_ref()
            .and_then(|edit| edit.chat_draft.as_ref())
        {
            if *draft != self.state.stash_stamp() {
                return None;
            }
            return self.active_title_row(frame.row.id);
        }
        let tab = self.state.tabs.find(frame.row.id)?;
        let guard = self.tab_action_guard()?;
        let row = self.current_tab_row(tab, &guard)?;
        guard.safe(&row.title).then_some((row, guard))
    }

    // A clipped-title preview and a deliberate picker action both need
    // the same visible, unarchived row and current private data directory.
    fn current_tab_row(&self, tab: &Tab, guard: &super::Guard) -> Option<SessionRecord> {
        self.current_tab_row_in(tab, guard, self.state.tabs.memory.as_ref()?)
    }

    fn current_tab_row_in(
        &self,
        tab: &Tab,
        guard: &super::Guard,
        store: &Store,
    ) -> Option<SessionRecord> {
        let entry = tab.remembered()?;
        let repo = &self.runtime.repository;
        let revision = repo.saved_search_revision().ok()?;
        if !store.is_current(&self.runtime) || self.remembered_owners(&[entry])? != [entry] {
            return None;
        }
        let row = repo.get_session(entry.id).ok()??;
        (row.workspace_path == self.runtime.workspace_key
            && row.title.len() <= 4096
            && tab.current_mention(&row)
            && guard.safe(&tab.title)
            && store.is_current(&self.runtime)
            && repo.saved_search_revision().ok() == Some(revision))
        .then_some(row)
    }

    // Resolve the displayed owner and destination on both halves of a
    // click. A wheel, hover or interrupted release never reads storage.
    pub(super) fn picker_revision(&self, id: Uuid, closed: bool) -> Option<(i64, u64)> {
        if self.active_preview.is_some()
            || self.active_excerpt.is_some()
            || self.job_review.is_some()
            || self.worker_review.is_some()
            || self.subtask.is_some()
            || !self.live_tabs.is_empty()
            || !self.permits_mention(id)
        {
            return None;
        }
        let repo = &self.runtime.repository;
        let revision = repo.saved_search_revision().ok()?;
        let guard = super::Guard::new(&self.runtime, &self.secret_store).ok()?;
        let tabs = &self.state.tabs;
        let owner = self.current_tab_row(tabs.find(self.session_id)?, &guard)?;
        if !self.foreground_owner_matches(&owner) || !guard.safe(&owner.title) {
            return None;
        }
        if matches!(self.state.overlay, Overlay::Sessions { .. }) {
            self.checked_manager_row(id, &owner, &guard)?;
            return (repo.saved_search_revision().ok()? == revision).then_some(revision);
        }
        let target = tabs.entries(closed).find(|tab| tab.id == id)?;
        let row = self.current_tab_row(target, &guard)?;
        (guard.safe(&row.title) && repo.saved_search_revision().ok()? == revision)
            .then_some(revision)
    }

    pub(super) async fn tab_picker_mouse(
        &mut self,
        mouse: crossterm::event::MouseEvent,
        picker: Option<Box<crate::tui::render::tab_picker::Frame>>,
    ) -> bool {
        use crossterm::event::{MouseButton::Left, MouseEventKind::*};
        use ratatui::layout::Position;
        let Some(mut frame) = picker else {
            return false;
        };
        let pressed = frame.pressed.take();
        let point = Position::new(mouse.column, mouse.row);
        if mouse.kind == Moved || !mouse.modifiers.is_empty() {
            self.state.tabs.picker = Some(frame);
            return pressed.is_some();
        }
        if !frame.current(&self.state) {
            return true;
        }
        let Some(id) = frame.hit(point) else {
            self.state.tabs.picker = Some(frame);
            return pressed.is_some();
        };
        let closed = matches!(self.state.overlay, Overlay::Tabs { closed: true, .. });
        match mouse.kind {
            ScrollUp | ScrollDown => {
                frame.wheel(&self.state, mouse.kind == ScrollUp);
                self.state.tabs.button_barrier = true;
            }
            Down(Left) if pressed.is_none() && !frame.waiting() => {
                if let Some(revision) = self.picker_revision(id, closed) {
                    frame.pressed = Some((point, revision));
                    self.state.tabs.button_barrier = true;
                }
            }
            Up(Left) if pressed.is_some() => {
                let Some((_, revision)) = pressed.filter(|(start, revision)| {
                    *start == point && self.picker_revision(id, closed) == Some(*revision)
                }) else {
                    return true;
                };
                if matches!(self.state.overlay, Overlay::Sessions { .. }) {
                    self.visit_manager_row(id, revision);
                    self.state.tabs.button_barrier = true;
                    return true;
                }
                let action = if closed {
                    TabAction::Restore(id)
                } else {
                    TabAction::Select(id)
                };
                for effect in self.state.tab_request(action, false) {
                    self.execute_effect(effect).await;
                }
                self.state.tabs.button_barrier = true;
                return true;
            }
            _ => {}
        }
        self.state.tabs.picker = Some(frame);
        true
    }

    // The host owns the only path from a physical picker key to either
    // operation. Neither a parsed prompt nor an Effect can mint a receipt.
    pub(super) async fn tab_picker_key(
        &mut self,
        key: crossterm::event::KeyEvent,
        windows: bool,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) -> bool {
        use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
        if !matches!(self.state.overlay, Overlay::Tabs { closed: false, .. })
            || !self.state.prompt_available()
        {
            return false;
        }
        let editing = self.state.tabs.rename.is_some();
        if key.kind == KeyEventKind::Release {
            return editing;
        }
        let frame = self.state.tabs.action_frame.take();
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        let copy =
            key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('y' | 'Y'));
        let suggest = editing
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('g' | 'G'));
        if editing {
            if !suggest && (key.code != KeyCode::Enter || !plain) {
                self.state.edit_tab_name(key, windows);
                return true;
            }
        } else if !(copy || plain && key.code == KeyCode::F(2)) {
            return false;
        }
        let Some(frame) = frame.filter(|_| press) else {
            return true;
        };
        let title = self
            .state
            .tabs
            .rename
            .as_ref()
            .and_then(|edit| edit.suggestion.as_ref());
        let width = usize::from(
            Rename::modal_width(frame.screen.width, self.state.tabs.rename.as_deref())
                .saturating_sub(2),
        );
        if title.is_some_and(TitleSuggestion::running)
            || (suggest
                && !title.is_some_and(|title| {
                    matches!(title.state, TitleState::Ready) && title.line(width).is_some()
                }))
        {
            return true;
        }
        let Some((record, guard)) = self.checked_picker_row(&frame) else {
            self.end_picker_action(
                NoticeKind::Warning,
                "Tab unavailable or changed. Nothing updated or copied.",
            );
            return true;
        };
        if suggest {
            if !self.start_title_suggestion(frame, record, guard) {
                self.title_unavailable();
            }
        } else if editing {
            if title.is_some_and(|title| matches!(title.state, TitleState::Review)) {
                let Some(edit) = &self.state.tabs.rename else {
                    return true;
                };
                if self.title_prompt(&record, &guard).is_none() {
                    self.end_picker_action(NoticeKind::Warning, STALE);
                    return true;
                }
                if edit.review_clipped(width) {
                    return true;
                }
            }
            self.save_tab_name(record, &guard);
        } else if copy {
            let text = zeroize::Zeroizing::new(record.id.to_string());
            if !guard.safe(&text) {
                self.end_picker_action(NoticeKind::Warning, crate::tui::clipboard::PRIVATE);
            } else {
                match send(&text).await {
                    Ok(message) => self.end_picker_action(NoticeKind::Info, message),
                    Err(_) => self.end_picker_action(NoticeKind::Error, "Clipboard unavailable."),
                }
            }
        } else {
            self.state.tab_mention = None;
            self.state.tabs.rename = Some(Box::new(Rename {
                row: frame.row,
                editor: SessionTitleEditor::prefilled(&record.title),
                original: record,
                chat_draft: None,
                suggestion: None,
                guard,
                error: None,
            }));
        }
        true
    }

    fn active_title_row(&self, id: Uuid) -> Option<(SessionRecord, super::Guard)> {
        if id != self.session_id
            || !self.directory_owner()
            || self.active_clipboard.is_some()
            || !self.live_tabs.is_empty()
        {
            return None;
        }
        let tab = self.state.tabs.find(id)?;
        let guard = super::Guard::new(&self.runtime, &self.secret_store).ok()?;
        // A direct command can run before the terminal restores the strip.
        // Use the original directory handles whenever they are already bound.
        let opened;
        let store = match &self.state.tabs.memory {
            Some(store) => store,
            None => {
                opened = Store::open(&self.runtime)?;
                &opened
            }
        };
        let record = self.current_tab_row_in(tab, &guard, store)?;
        (record.mode == self.state.mode
            && record.model_id == self.state.model_id
            && record.title == self.state.session_title
            && guard.safe(&record.title))
        .then_some((record, guard))
    }

    pub(super) fn rename_active(
        &mut self,
        session: Uuid,
        target: RenameTarget,
    ) -> Result<(), &'static str> {
        self.check_tab_origin(session)?;
        let (record, guard) = self.active_title_row(session).ok_or(STALE)?;
        let prefilled = matches!(target, RenameTarget::Palette | RenameTarget::Editor);
        let (title, consume) = match target {
            RenameTarget::Palette => (record.title.as_str(), false),
            RenameTarget::Editor => (record.title.as_str(), true),
            RenameTarget::Review(ref text) => (text.as_str(), false),
            RenameTarget::Apply(ref text) => {
                if !guard.safe(text) {
                    return Err("Cannot save a name containing protected text.");
                }
                if text != &record.title {
                    let updated = self
                        .runtime
                        .repository
                        .rename_reviewed_session(&record, text)
                        .map_err(|_| "Could not rename the current chat.")?
                        .ok_or(STALE)?;
                    self.state.session_renamed(&updated);
                }
                self.state.composer.clear();
                return Ok(());
            }
        };
        if !guard.safe(title) {
            return Err("Cannot display a name containing protected text.");
        }
        let editor = SessionTitleEditor::prefilled(title);
        self.state.browse_tabs(String::new(), Some(session), false);
        let Some(row) =
            crate::tui::tabs::Row::selected(&self.state).filter(|row| row.id == session)
        else {
            self.state.close_overlay();
            return Err(STALE);
        };
        self.state.tab_mention = None;
        if consume {
            self.state.composer.clear();
        }
        let suggestion = if prefilled {
            self.offer_title_suggestion(&record, &guard)
        } else {
            None
        };
        self.state.tabs.rename = Some(Box::new(Rename {
            row,
            editor,
            suggestion,
            original: record,
            chat_draft: Some(self.state.stash_stamp()),
            guard,
            error: None,
        }));
        Ok(())
    }

    fn title_model(&self) -> Option<&str> {
        if !self.history_input_ready()
            || !self.primary_route_current()
            || self.state.directory_blurred
        {
            return None;
        }
        let config = self.runner.config();
        let model = match (&config.title_model, &self.runtime.title_generation) {
            (Some((provider, model)), Some((live, target)))
                if Arc::ptr_eq(provider, live) && model == target =>
            {
                model
            }
            (None, None) if self.runtime.loaded.config.title_model.is_none() => {
                let child = config.subagent.as_ref()?;
                if !Arc::ptr_eq(&child.provider, &self.runtime.explore_provider)
                    || child.model != self.runtime.explore_model
                {
                    return None;
                }
                &child.model
            }
            _ => return None,
        };
        (model.retired_replacement.is_none() && !model.id.chars().any(char::is_control))
            .then_some(model.id.as_str())
    }

    // Only a complete visible first prompt is eligible. Do not skip a
    // private or partial prompt to select a later one. The runner also
    // compares this row against the first eligible row in saved history.
    pub(super) fn first_title_prompt(&self, guard: &super::Guard) -> Option<((Uuid, i64), &str)> {
        let view = &self.state;
        if view
            .transcript
            .iter()
            .any(|row| matches!(row, TranscriptEntry::Compaction { .. }))
        {
            return None;
        }
        let (index, text) = view
            .transcript
            .iter()
            .enumerate()
            .find_map(|(index, row)| {
                if let TranscriptEntry::User { text } = row {
                    Some((index, text.as_str()))
                } else {
                    None
                }
            })?;
        let id = *view.prompt_rows.get(&index)?;
        let &(saved_index, created) = view.prompt_times.get(&id)?;
        (saved_index == index
            && !id.is_nil()
            && !text.trim().is_empty()
            && !opencode_core::agent::starts_with_background_result(text)
            && guard.automatic(text)
            && self.runtime.can_forward_verbatim(text))
        .then_some(((id, created), text))
    }

    fn offer_title_suggestion(
        &self,
        record: &SessionRecord,
        guard: &super::Guard,
    ) -> Option<TitleSuggestion> {
        let model = self.title_model().filter(|model| guard.automatic(model))?;
        let (prompt, _) = self.first_title_prompt(guard)?;
        let revision = self
            .runtime
            .repository
            .review_chat_revision(record.id, &record.workspace_path, record.created_at)
            .ok()??;
        Some(TitleSuggestion {
            revision,
            prompt,
            model: model.to_owned(),
            state: TitleState::Ready,
        })
    }

    fn title_prompt(&self, row: &SessionRecord, guard: &super::Guard) -> Option<&str> {
        let edit = self.state.tabs.rename.as_ref()?;
        let title = edit.suggestion.as_ref()?;
        let (source, text) = self.first_title_prompt(guard)?;
        (&edit.original == row
            && &edit.guard == guard
            && edit.chat_draft.is_some()
            && edit.error.is_none()
            && source == title.prompt
            && self.title_model()? == title.model
            && self
                .runtime
                .repository
                .chat_window_review_matches(row.id, title.revision)
                .ok()?)
        .then_some(text)
    }

    fn start_title_suggestion(
        &mut self,
        frame: Box<ActionFrame>,
        row: SessionRecord,
        guard: super::Guard,
    ) -> bool {
        let Some(current) = self.reviewed_chat(row.clone()) else {
            return false;
        };
        let Some(text) = self.title_prompt(&row, &guard) else {
            return false;
        };
        let prompt = zeroize::Zeroizing::new(text.to_owned());
        let Some(title) = self
            .state
            .tabs
            .rename
            .as_mut()
            .and_then(|edit| edit.suggestion.as_mut())
        else {
            return false;
        };
        let source = title.prompt;
        let ticket = Uuid::new_v4();
        let (cancel, mut stop) = tokio::sync::watch::channel(());
        title.state = TitleState::Running {
            ticket,
            _cancel: cancel,
        };
        let runner = self.runner.clone();
        let store = self.secret_store.clone();
        let repository = self.runtime.repository.clone();
        let loaded = self.runtime.loaded.clone();
        let workspace = self.runtime.workspace_root.clone();
        let sender = self.bg_tx.clone();
        tokio::spawn(async move {
            use opencode_core::{MessagePart, Role};
            let live = stop.clone();
            let review = runner.suggest_title_if_current(|message| {
                message.session_id == row.id && message.role == Role::User
                    && (message.id, message.created_at) == source
                    && matches!(message.parts.as_slice(), [MessagePart::Text { text }] if text == prompt.as_str())
                    && !runner.is_cancelled() && current()
                    && repository.read_user_request(&row.workspace_path, row.id, row.created_at, source.0, source.1)
                        .is_ok_and(|saved| saved.is_some_and(|request| request.message() == message))
                    && super::Guard::snapshot(&loaded, &workspace, &store).is_ok_and(|fresh| fresh == guard)
                    && live.has_changed().is_ok()
            });
            let reply = tokio::select! {
                biased;
                _ = stop.changed() => return,
                result = review => result.ok().flatten().map(zeroize::Zeroizing::new),
            };
            let _ = sender.send(super::Background::TitleSuggestion {
                ticket,
                frame,
                reply,
            });
        });
        true
    }

    fn title_unavailable(&mut self) {
        if let Some(title) = self
            .state
            .tabs
            .rename
            .as_mut()
            .and_then(|edit| edit.suggestion.as_mut())
        {
            title.state = TitleState::Unavailable;
        }
    }

    pub(super) fn finish_title_suggestion(
        &mut self,
        ticket: Uuid,
        frame: &ActionFrame,
        reply: Option<&str>,
    ) {
        let Some(title) = self
            .state
            .tabs
            .rename
            .as_mut()
            .and_then(|edit| edit.suggestion.as_mut())
        else {
            return;
        };
        if !matches!(title.state, TitleState::Running { ticket: active, .. } if active == ticket) {
            return;
        }
        // Recheck the originally painted frame. Neither a pending frame
        // nor the original Enter may save the newly generated text.
        title.state = TitleState::Ready;
        self.state.tabs.action_frame = None;
        let preview = reply.and_then(|reply| {
            let (row, guard) = self.checked_picker_row(frame)?;
            let _review = self.reviewed_chat(row.clone())?;
            self.title_prompt(&row, &guard)?;
            let value = validate_session_title(reply).ok()?;
            (guard.automatic(&value)
                && self.runtime.can_forward_verbatim(&value)
                && !value.chars().any(crate::tui::fork_picker::unsafe_character))
            .then(|| SessionTitleEditor::prefilled(&value))
        });
        if let Some(editor) = preview {
            if let Some(edit) = &mut self.state.tabs.rename {
                edit.editor = editor;
                if let Some(title) = &mut edit.suggestion {
                    title.state = TitleState::Review;
                }
            }
        } else {
            self.title_unavailable();
        }
    }

    fn end_picker_action(&mut self, kind: NoticeKind, message: &'static str) {
        self.state.close_overlay();
        self.state.clipboard_barrier = true;
        self.state.suppress_repeat = true;
        self.state.push_notice(kind, message);
    }

    fn save_tab_name(&mut self, record: SessionRecord, guard: &super::Guard) {
        let Some(rename) = &mut self.state.tabs.rename else {
            return;
        };
        if rename.original != record {
            self.end_picker_action(NoticeKind::Warning, STALE);
            return;
        }
        if rename.error.is_some() {
            return;
        }
        let title = match validate_session_title(&rename.editor.text()) {
            Ok(title) => title,
            Err(error) => {
                rename.error = Some(error.message());
                return;
            }
        };
        if !guard.safe(&title) {
            self.end_picker_action(
                NoticeKind::Warning,
                "Cannot save a name containing protected text.",
            );
            return;
        }
        if title == record.title {
            if rename.chat_draft.is_some() {
                self.state.close_overlay();
                self.state.clipboard_barrier = true;
                self.state.suppress_repeat = true;
            } else {
                self.state.tabs.rename = None;
            }
            return;
        }
        match self
            .runtime
            .repository
            .rename_reviewed_session(&record, &title)
        {
            Ok(Some(updated)) => {
                self.state.tabs.rename(&updated);
                if updated.id == self.session_id {
                    self.state.session_title = updated.title;
                }
                self.end_picker_action(NoticeKind::Success, "Tab renamed.");
            }
            Ok(None) => self.end_picker_action(NoticeKind::Warning, STALE),
            Err(_) => {
                self.end_picker_action(NoticeKind::Error, "Could not rename the selected tab.")
            }
        }
    }

    // This is a metadata-only review of the exact open label. Never look
    // up another title to substitute for a removed, redacted or renamed tab.
    pub(super) fn reply_title_allowed(&self, id: Uuid) -> bool {
        self.check_tab_origin(self.session_id).is_ok() && self.reply_label_current(id)
    }

    // A review already owns the keyboard on Enter. Recheck the shown name
    // here. Normal tab switching rechecks its origin after closing the review.
    pub(super) fn reply_label_current(&self, id: Uuid) -> bool {
        let Some(tab) = self.state.tabs.find(id) else {
            return false;
        };
        if tab.title.is_empty() || tab.title.len() > 256 {
            return false;
        }
        let Ok(guard) = super::Guard::new(&self.runtime, &self.secret_store) else {
            return false;
        };
        guard.automatic(&tab.title)
            && guard.automatic(&format!("@{}", tab.title))
            && self
                .current_tab_row(tab, &guard)
                .is_some_and(|row| guard.automatic(&row.title))
    }

    // A protected phrase can straddle the boundary between ordinary
    // prose and a reviewed title. Check the entire projected sentence
    // once, without keeping the text or loading other tabs' transcripts.
    pub(super) fn guarded_reply_projection(
        &self,
        index: usize,
        hash: blake3::Hash,
        choices: &[Destination],
    ) -> Option<blake3::Hash> {
        let ("assistant", raw) = crate::tui::export::VisibleText::new(&self.state).part(index)?
        else {
            return None;
        };
        let targets = crate::tui::tabs::reply_targets(raw, self.state.view.markdown_source)?;
        let mut projected = zeroize::Zeroizing::new(raw.replace('`', ""));
        for target in targets.into_iter().rev() {
            if choices.iter().any(|choice| choice.target.id == target.id) {
                let title = &self.state.tabs.find(target.id)?.title;
                projected.get(target.visible.clone())?;
                projected.replace_range(target.visible, &format!("@{title}"));
            }
        }
        let guard = super::Guard::new(&self.runtime, &self.secret_store).ok()?;
        let safe = projected.split("\n\n").all(|paragraph| {
            guard.automatic(&zeroize::Zeroizing::new(format!("Reply · {paragraph}")))
        });
        safe.then_some(hash)
    }

    fn tab_title_allowed(&self) -> Option<()> {
        let (_, tab) = self.state.hovered_tab()?;
        self.check_tab_origin(self.session_id).ok()?;
        let guard = super::Guard::new(&self.runtime, &self.secret_store).ok()?;
        let source = self.current_tab_row(tab, &guard)?;
        if self.state.tab_pointer.compact() && !guard.automatic(&source.title) {
            return None;
        }
        guard.automatic(&tab.title).then_some(())
    }

    // A compact title is otherwise absent from the screen. Retire it on
    // the next paint if a concurrent write invalidated that exact review.
    // The revision check is nonblocking and never loads another title.
    pub(super) fn expire_compact_preview(&mut self) {
        // The keyboard review can show several otherwise hidden titles.
        // A write can invalidate a nonselected destination too. Decline the
        // old review instead of looking up replacement text from a redraw.
        if let Some(context) = self
            .state
            .tab_link
            .as_ref()
            .and_then(|link| link.visible_reply)
        {
            if self.active_agent != self.state.active_agent
                || self.state.session_id != Some(self.session_id)
                || !self.workspace_identity_matches()
                || self.runtime.repository.saved_search_revision().ok() != Some(context.revision)
            {
                self.state.close_overlay();
                self.state.suppress_repeat = true;
                self.state.clipboard_barrier = true;
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Mention changed or unavailable. Your draft was kept.",
                );
            }
        }
        if let Some(revision) = self.state.tab_pointer.compact_revision() {
            if self.state.hovered_tab().is_none()
                || self.active_agent != self.state.active_agent
                || self.state.session_id != Some(self.session_id)
                || !self.workspace_identity_matches()
                || self.runtime.repository.saved_search_revision().ok() != Some(revision)
            {
                self.state.tab_pointer.leave_title();
            }
        }
    }

    pub(super) fn finish_tab_hover(&mut self, size: ratatui::layout::Size) -> bool {
        self.finish_tab_hover_at(size, std::time::Instant::now())
    }

    pub(super) fn finish_tab_hover_at(
        &mut self,
        size: ratatui::layout::Size,
        now: std::time::Instant,
    ) -> bool {
        if self.state.tab_pointer.moved_screen(size) {
            self.state.tab_pointer.clear();
            return true;
        }
        if self.state.tab_pointer.compact()
            && self
                .state
                .tab_pointer
                .hover_deadline()
                .is_none_or(|due| now < due)
        {
            return false;
        }
        if let Some(due) = self.state.tab_pointer.marquee_deadline() {
            if now < due {
                return false;
            }
            let Some((revision, cycle)) = self.tab_marquee_review() else {
                return self.state.tab_pointer.leave();
            };
            return self.state.tab_pointer.advance_marquee(now, revision, cycle);
        }
        let compact = self.state.tab_pointer.compact();
        let repo = &self.runtime.repository;
        let revision = compact.then(|| repo.saved_search_revision().ok()).flatten();
        let allowed = self.tab_title_allowed().is_some()
            && (!compact || revision.is_some() && revision == repo.saved_search_revision().ok());
        self.state.tab_pointer.resolve_hover(allowed, revision)
    }

    // Recheck the visible source before beginning motion. A step must
    // still belong to that review, but never reopen the title, settings
    // and credential store at animation frequency.
    fn tab_marquee_review(&self) -> Option<((i64, u64), usize)> {
        let (_, tab) = self.state.hovered_tab()?;
        if self.state.directory_blurred
            || self.state.session_id != Some(self.session_id)
            || self.active_agent != self.state.active_agent
            || !self.workspace_identity_matches()
            || self.quitting
            || self.terminal_action.is_some()
            || self.active_clipboard.is_some()
            || self.subtask.is_some()
        {
            return None;
        }
        let repo = &self.runtime.repository;
        let revision = repo.saved_search_revision().ok()?;
        if let Some((checked, cycle)) = self.state.tab_pointer.marquee_review() {
            return (checked == revision).then_some((checked, cycle));
        }
        self.tab_title_allowed()?;
        let cycle = crate::tui::render::tab_marquee_cycle(&tab.title);
        (repo.saved_search_revision().ok()? == revision).then_some((revision, cycle))
    }

    // Only explicit button presses and releases reach storage. The painted
    // label, profile, active session and history policy must all be current.
    pub(super) fn tab_button_effect(
        &mut self,
        event: crossterm::event::MouseEvent,
        press: Option<crate::tui::render::tab_strip::ButtonPress>,
    ) -> Option<super::Effect> {
        use crate::tui::{render::tab_strip::Button, saved_search::scan::Access};
        let gesture = self.state.tab_button_gesture(event, press)?;
        if !self.live_tabs.is_empty() {
            return None;
        }
        let repo = &self.runtime.repository;
        let revision = repo.saved_search_revision().ok()?;
        self.check_tab_origin(self.session_id).ok()?;
        let tab = self.state.tabs.find(self.session_id)?;
        let guard = super::Guard::new(&self.runtime, &self.secret_store).ok()?;
        let row = self.current_tab_row(tab, &guard)?;
        if !guard.safe(&row.title) || !self.foreground_owner_matches(&row) {
            return None;
        }
        let tabs = &self.state.tabs;
        match gesture.button {
            Button::New | Button::Search => {}
            Button::Closed => {
                let access = Access {
                    base: self.runtime.permission_requester.clone(),
                    agent: self.runner.config().permission_requester.clone(),
                };
                if !tabs.closed().all(|tab| access.permits(tab.id)) {
                    return None;
                }
            }
            Button::Close(id) => {
                // Closing the foreground chat can restore another draft.
                // Check that destination just as carefully as the target.
                let other = if id == self.session_id {
                    tabs.visits
                        .step(id, false)
                        .map(|(previous, _)| previous)
                        .or_else(|| tabs.neighbor(id))
                } else {
                    Some(id)
                };
                if let Some(other) = other {
                    let row = self.current_tab_row(tabs.find(other)?, &guard)?;
                    if !guard.safe(&row.title) {
                        return None;
                    }
                }
            }
        }
        if repo.saved_search_revision().ok()? != revision {
            return None;
        }
        gesture.reviewed(&mut self.state, revision)
    }

    fn remembered_owners(&self, candidates: &[Entry]) -> Option<Vec<Entry>> {
        use crate::tui::saved_search::scan::Access;
        if self.state.session_id != Some(self.session_id)
            || self.state.worker_parent.is_some()
            || self.runner.config().session_id != self.session_id
            || self.active_agent != self.state.active_agent
            || !self.workspace_identity_matches()
            || !self.directory_policy_current()
        {
            return None;
        }
        let active = self.state.tabs.find(self.session_id)?.remembered()?;
        let access = Access {
            base: self.runtime.permission_requester.clone(),
            agent: self.runner.config().permission_requester.clone(),
        };
        let ids: Vec<_> = candidates
            .iter()
            .chain([&active])
            .filter(|entry| access.permits(entry.id))
            .map(|entry| entry.id)
            .collect();
        let owners: HashSet<_> = self
            .runtime
            .repository
            .unarchived_session_owners(&ids, false)
            .ok()?
            .into_iter()
            .filter(|(_, key, _)| *key == self.runtime.workspace_key)
            .map(|(id, _, created)| Entry { id, created })
            .collect();
        owners.contains(&active).then(|| {
            candidates
                .iter()
                .copied()
                .filter(|entry| owners.contains(entry))
                .collect()
        })
    }

    fn remembered_rows(&self, store: &Store) -> Option<Vec<SessionRecord>> {
        let repo = &self.runtime.repository;
        let revision = repo.saved_search_revision().ok()?;
        let mut rows = Vec::new();
        for entry in self.remembered_owners(store.entries())? {
            let mut row = repo.get_session(entry.id).ok()??;
            if row.created_at != entry.created
                || row.parent_id.is_some()
                || row.workspace_path != self.runtime.workspace_key
            {
                return None;
            }
            if row.title.len() > 4096 {
                row.title = String::from("Private chat");
            }
            rows.push(row);
        }
        (store.is_current(&self.runtime)
            && self.directory_policy_current()
            && repo.saved_search_revision().ok() == Some(revision))
        .then_some(rows)
    }

    /// Only an actual project launch or first entry earns a restore. Creating
    /// a temporary runner to switch tabs or to reload must not touch this file.
    pub(super) fn restore_open_tabs(&mut self) {
        if !self.workspace_identity_matches() || self.state.worker_parent.is_some() {
            return;
        }
        let Some(store) = Store::open(&self.runtime) else {
            return;
        };
        self.state.view.remember_tabs = store.enabled();
        self.state.tabs.memory_ready = !store.enabled();
        if store.enabled() {
            if let Some(rows) = self.remembered_rows(&store) {
                self.state.tabs.restore_order(self.session_id, rows);
                self.protect_tab_titles();
                self.state.tabs.memory_ready = true;
            } else {
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Saved tabs could not be verified. Kept the selected chat.",
                );
            }
        }
        self.state.tabs.memory = Some(store);
    }

    fn update_open_tabs(&mut self, enabled: bool) -> Option<()> {
        if !self.workspace_identity_matches() {
            return None;
        }
        let repo = &self.runtime.repository;
        let mut entries = Vec::new();
        let mut revision = None;
        if enabled {
            if !self.state.tabs.memory_ready {
                return None;
            }
            revision = Some(repo.saved_search_revision().ok()?);
            let active = self.state.tabs.find(self.session_id)?.remembered()?;
            let mut candidates: Vec<_> = self
                .state
                .tabs
                .open
                .iter()
                .filter_map(|tab| tab.remembered())
                .take(LIMIT)
                .collect();
            if !candidates.contains(&active) {
                candidates.truncate(LIMIT - 1);
                candidates.push(active);
            }
            entries = self.remembered_owners(&candidates)?;
        }
        self.state
            .tabs
            .memory
            .as_mut()?
            .save(&self.runtime, enabled, entries, || {
                revision.is_none_or(|before| repo.saved_search_revision().ok() == Some(before))
            })?;
        self.state.tabs.memory_ready = true;
        Some(())
    }

    pub(super) fn checkpoint_open_tabs(&mut self) {
        if self.state.view.remember_tabs
            && self.state.tabs.memory.as_ref().is_some_and(Store::enabled)
        {
            // A stale writer leaves the other window's selection alone.
            let _ = self.update_open_tabs(true);
        }
    }

    pub(super) fn change_remembered_tabs(&mut self, enable: bool, confirmed: bool) {
        if !confirmed
            || (enable && !self.owns_tool_output())
            || self.update_open_tabs(enable).is_none()
        {
            self.state.view.remember_tabs = !enable;
            self.state.push_notice(
                NoticeKind::Warning,
                "Could not change remembered tabs. Check the project, settings and window size.",
            );
        }
    }

    pub(super) fn destination_current(&self, receipt: Destination) -> bool {
        use crate::tui::saved_search::scan::Access;
        let target = receipt.target.id;
        let access = Access {
            base: self.runtime.permission_requester.clone(),
            agent: self.runner.config().permission_requester.clone(),
        };
        Destination::capture(&self.state, target) == Some(receipt)
            && self.owns_tool_output()
            && self.directory_policy_current()
            && !self.live_tabs.contains_key(&target)
            && access.permits(target)
            && self
                .runtime
                .repository
                .get_session(target)
                .ok()
                .flatten()
                .is_some_and(|row| {
                    row.workspace_path == self.runtime.workspace_key
                        && receipt.matches(&row)
                        && self.state.tabs.find(target).is_some_and(|tab| {
                            tab.title == crate::tui::tabs::title_text(&row.title)
                        })
                        && self.visible_copy_owner(&row)
                })
    }

    // Only the host's physical Tab gesture can reach this action. Consult
    // tab ownership and permissions, never a transcript or another runtime.
    pub(super) fn insert_tab_mention(&mut self) {
        let Some(receipt) = self.state.tab_mention.take() else {
            return;
        };
        if Mention::capture(&self.state, receipt.screen).as_ref() != Some(&receipt) {
            return;
        }
        self.state.close_overlay();
        self.state.suppress_repeat = true;
        let allowed = self.check_tab_origin(receipt.destination.origin.id).is_ok()
            && self.destination_current(receipt.destination);
        // Require a fresh composer frame before accepting a send, including
        // on refusal so that typeahead cannot send the unchanged draft.
        self.state.clipboard_barrier = true;
        if allowed {
            receipt.insert(&mut self.state);
        } else {
            self.state.push_notice(
                NoticeKind::Warning,
                "Chat unavailable or changed. Nothing inserted.",
            );
        }
    }

    // Persisting mode or model changes advances updated_at. Keep the
    // visible tab current without importing a concurrent title or owner.
    pub(super) fn remember_title_revision(&mut self, row: &SessionRecord) {
        if row.id == self.session_id
            && self.state.session_id == Some(row.id)
            && row.parent_id.is_none()
            && row.workspace_path == self.runtime.workspace_key
            && row.title == self.state.session_title
            && self
                .state
                .tabs
                .find(row.id)
                .is_some_and(|tab| tab.title == crate::tui::tabs::title_text(&row.title))
        {
            self.state.tabs.rename(row);
        }
    }

    pub(super) fn remember_tab_update(&mut self) {
        if let Ok(Some(row)) = self.runtime.repository.get_session(self.session_id) {
            if row.workspace_path == self.runtime.workspace_key {
                // Do not flag a turn completed in the foreground as unread
                // when the user returns to the tab list later.
                self.state.tabs.rename(&row);
            }
        }
    }

    pub(super) async fn tab_action(&mut self, session: Uuid, action: TabAction) {
        if let Err(message) = self.try_tab_action(session, action).await {
            self.state.push_notice(NoticeKind::Warning, message);
        }
    }

    // A tab can outlive an archive, move or deletion in another client.
    // Resolve the root of each open or closed worker in this workspace,
    // without reading any messages, before using the local visit history.
    fn tab_rows(&self) -> Result<Vec<SessionRecord>, &'static str> {
        let repo = &self.runtime.repository;
        let key = &self.runtime.workspace_key;
        let mut rows = repo
            .list_sessions_for_workspace(key, None)
            .map_err(|_| "Could not read saved chats. No tabs were changed.")?;
        let index: HashMap<_, _> = rows.iter().map(|row| (row.id, row)).collect();
        let tabs = &self.state.tabs;
        let mut roots = HashMap::new();
        for tab in tabs.open.iter().chain(tabs.closed()) {
            let mut id = tab.id;
            // Bound malformed ancestry and cycles in stale external rows.
            for _ in 0..=index.len().min(64) {
                let Some(row) = index.get(&id) else {
                    break;
                };
                if let Some(parent) = row.parent_id {
                    id = parent;
                } else {
                    roots.insert(tab.id, (id, row.created_at));
                    break;
                }
            }
        }
        let ids = roots
            .values()
            .map(|&(id, _)| id)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let owners = repo
            .unarchived_session_owners(&ids, false)
            .map_err(|_| STALE)?
            .into_iter()
            .filter_map(|(id, path, created)| (path == *key).then_some((id, created)))
            .collect::<HashSet<_>>();
        rows.retain(|row| roots.get(&row.id).is_some_and(|root| owners.contains(root)));
        // Never orphan a hidden running turn by pruning its tab on refresh.
        if self.live_tabs.keys().any(|&id| {
            !rows
                .iter()
                .any(|row| row.id == id && tabs.find(id).is_some_and(|tab| tab.owns(row)))
        }) {
            return Err(STALE);
        }
        Ok(rows)
    }

    pub(super) fn protect_tab_titles(&mut self) {
        let guard = super::Guard::new(&self.runtime, &self.secret_store);
        let safe = |title: &str| guard.as_ref().is_ok_and(|g| g.safe(title));
        self.state.tabs.redact_titles(safe);
        if !self.state.session_title.is_empty() && !safe(&self.state.session_title) {
            self.state.session_title = "Private chat".to_owned();
        }
    }

    async fn try_tab_action(
        &mut self,
        session: Uuid,
        action: TabAction,
    ) -> Result<(), &'static str> {
        self.check_tab_origin(session)?;
        if let TabAction::Close(id) = &action {
            if self.active_job.is_some() || self.live_tabs.contains_key(id) {
                return Err("Wait for this turn to finish or cancel it before closing the tab.");
            }
        }

        // Resolve slot shortcuts before refreshing. A deleted first tab must
        // not change which conversation the user selected by number.
        let action = if let TabAction::Slot(index) = action {
            let tab = self
                .state
                .tabs
                .open
                .get(index)
                .ok_or("No tab at that number. Use /tabs to browse.")?;
            TabAction::Select(tab.id)
        } else {
            action
        };
        let rows = self.tab_rows()?;
        let current = rows.iter().find(|row| row.id == session).ok_or(STALE)?;
        if current.parent_id != self.state.worker_parent
            || !self
                .state
                .tabs
                .find(session)
                .is_some_and(|tab| tab.owns(current))
        {
            return Err(STALE);
        }
        let before = self.state.tabs.open.len();
        self.state.tabs.refresh(&rows, session);
        self.protect_tab_titles();

        let mut visits = None;
        let (target, close_current) = match action {
            TabAction::Browse { query, focus } => {
                self.state.browse_tabs(query, focus, false);
                return Ok(());
            }
            TabAction::Closed { query, focus } => {
                self.state.browse_tabs(query, focus, true);
                return Ok(());
            }
            TabAction::Select(id) => (self.state.tabs.find(id).ok_or(STALE)?.id, false),
            TabAction::Slot(_) | TabAction::RenameActive(_) => return Err(STALE),
            TabAction::Cycle { reverse, unread } => {
                let Some(id) = self.state.tabs.cycle(session, reverse, unread) else {
                    let text = if unread {
                        "No unread tabs."
                    } else {
                        "One open tab. Ctrl+N opens another chat."
                    };
                    self.state.push_notice(NoticeKind::Info, text);
                    return Ok(());
                };
                (id, false)
            }
            TabAction::Inspect(id) => {
                if before != self.state.tabs.open.len() || self.state.tabs.find(id).is_none() {
                    return Err(STALE);
                }
                self.state.browse_tabs(String::new(), Some(id), false);
                return Ok(());
            }
            TabAction::Move { id, anchor, query } => {
                // Another process closing or moving a tab can shift every
                // numbered slot. Require a new selection after pruning.
                if before != self.state.tabs.open.len() || !self.state.tabs.move_tab(id, anchor) {
                    return Err(STALE);
                }
                if let Some(query) = query {
                    self.state.browse_tabs(query, Some(id), false);
                }
                return Ok(());
            }
            TabAction::History { forward } => {
                let Some((id, next)) = self.state.tabs.visits.step(session, forward) else {
                    self.state.push_notice(
                        NoticeKind::Info,
                        if forward {
                            "No later tab in history."
                        } else {
                            "No earlier tab in history."
                        },
                    );
                    return Ok(());
                };
                visits = Some(next);
                (id, false)
            }
            TabAction::Restore(id) => {
                if !self.state.tabs.closed().any(|tab| tab.id == id)
                    || self.state.tabs.find(id).is_some()
                {
                    return Err(STALE);
                }
                (id, false)
            }
            TabAction::Reopen => {
                let Some(tab) = self.state.tabs.recently_closed() else {
                    self.state
                        .push_notice(NoticeKind::Info, "No recently closed tabs.");
                    return Ok(());
                };
                (tab.id, false)
            }
            TabAction::Close(id) => {
                if self.state.tabs.find(id).is_none() {
                    return Err(STALE);
                }
                if id != session {
                    self.close_parked_tab(id);
                    return Ok(());
                }
                let previous = self
                    .state
                    .tabs
                    .visits
                    .step(session, false)
                    .map(|(id, next)| {
                        visits = Some(next);
                        id
                    });
                let Some(next) = previous.or_else(|| self.state.tabs.neighbor(session)) else {
                    // A terminal always needs a primary chat. Prepare a fresh
                    // one before closing the final view, preserving its draft.
                    self.new_session();
                    if self.session_id != session {
                        self.close_parked_tab(session);
                    }
                    return Ok(());
                };
                (next, true)
            }
        };
        if target == session {
            return Ok(());
        }
        let next = rows.iter().find(|row| row.id == target).ok_or(STALE)?;
        self.visit_tab(current, next).await?;
        if let Some(visits) = visits {
            self.state.tabs.visits = visits;
        }
        if close_current {
            self.close_parked_tab(session);
        }
        Ok(())
    }

    // Both tab visits and numbered pins revalidate the exact row before
    // adopting a replay or exchanging ownership of a running turn.
    pub(super) async fn visit_tab(
        &mut self,
        current: &SessionRecord,
        next: &SessionRecord,
    ) -> Result<(), &'static str> {
        if !self.state.tabs.accepts_chat(next) || next.workspace_path != self.runtime.workspace_key
        {
            return Err(STALE);
        }
        let target = next.id;
        if target == current.id {
            return Ok(());
        }
        let repo = self.runtime.repository.clone();
        if self.active_job.is_some() || !self.live_tabs.is_empty() {
            self.change_live_tab(Some(next))?;
        } else {
            let (messages, next) = load_checked_tab(&repo, next, |row| {
                load_replay(&repo, row, self.options.mini_replay)
                    .map_err(|_| "Could not reopen this chat. The current draft was kept.")
            })?;
            confirmed_row(&repo, current)?;
            self.activate_session(next, &messages).await;
        }
        self.state.suppress_repeat = true;
        if self.session_id != target || self.state.session_id != Some(target) {
            return Err(STALE);
        }
        self.protect_tab_titles();
        Ok(())
    }

    fn close_parked_tab(&mut self, id: Uuid) {
        self.state.tabs.close(id);
        self.state.suppress_repeat = true;
        self.state.push_notice(
            NoticeKind::Info,
            "Tab closed · Ctrl+X U to reopen · saved chat retained",
        );
    }
}

const STALE_FORK: &str = "The fork or workspace changed. Your draft was kept. Reopen /lineage.";

impl Host {
    pub(super) async fn lineage_action(&mut self, session: Uuid, ticket: Option<Uuid>) {
        let result = if let Some(ticket) = ticket {
            let Overlay::Lineage(menu) = &self.state.overlay else {
                return;
            };
            if menu.owner.id != session || !menu.armed_for(ticket) {
                return;
            }
            let Overlay::Lineage(menu) = std::mem::replace(&mut self.state.overlay, Overlay::None)
            else {
                return;
            };
            self.state.suppress_repeat = true;
            self.visit_fork(&menu).await
        } else {
            if !self.state.overlay.is_none() {
                return;
            }
            self.browse_forks(session)
        };
        if let Err(message) = result {
            self.state.push_notice(NoticeKind::Warning, message);
        }
    }

    fn browse_forks(&mut self, session: Uuid) -> Result<(), &'static str> {
        use opencode_storage::fork_origin::ForkOrigin;
        let owner = self
            .check_workspace_owner(session)
            .map_err(|_| STALE_FORK)?;
        let repo = &self.runtime.repository;
        let workspace = &self.runtime.workspace_key;
        let links = repo
            .session_lineage(session, workspace)
            .map_err(|_| STALE_FORK)?
            .ok_or(STALE_FORK)?;
        let mut rows = Vec::new();
        if let Some(origin) = links.origin {
            let source = repo
                .get_session(origin.session_id)
                .map_err(|_| STALE_FORK)?
                .filter(|s| s.workspace_path == *workspace && s.parent_id.is_none())
                .ok_or(STALE_FORK)?;
            rows.push(Row {
                session: source,
                origin,
                source: true,
            });
        }
        if !links.forks.is_empty() {
            // Use one metadata query for all copies, newest first.
            let mut copies = links
                .forks
                .iter()
                .copied()
                .map(|f| (f.session_id, f))
                .collect::<std::collections::HashMap<_, _>>();
            for record in repo
                .list_sessions_for_workspace(workspace, None)
                .map_err(|_| STALE_FORK)?
            {
                if record.parent_id.is_some() {
                    continue;
                }
                if let Some(copy) = copies.remove(&record.id) {
                    rows.push(Row {
                        session: record,
                        origin: ForkOrigin {
                            session_id: session,
                            boundary: copy.boundary,
                            copied_messages: copy.copied_messages,
                        },
                        source: false,
                    });
                }
            }
            if !copies.is_empty() {
                return Err(STALE_FORK);
            }
        }
        // A concurrent move can invalidate a link between the title lookup
        // and display. Drop that snapshot before rendering private titles.
        if self.check_workspace_owner(session).as_ref() != Ok(&owner)
            || repo
                .session_lineage(session, workspace)
                .map_err(|_| STALE_FORK)?
                .as_ref()
                != Some(&links)
        {
            return Err(STALE_FORK);
        }
        self.state.overlay = Overlay::Lineage(Box::new(Picker::new(&self.state, owner, rows)));
        Ok(())
    }

    async fn visit_fork(&mut self, menu: &Picker) -> Result<(), &'static str> {
        let owner = &menu.owner;
        let target = menu.rows.get(menu.selected).ok_or(STALE_FORK)?;
        let next = &target.session;
        let copy = if target.source { owner.id } else { next.id };
        let repo = &self.runtime.repository;
        // Validate both session snapshots and the exact edge again after
        // replay. Never substitute a different row after a move or rename.
        let valid = || {
            menu.current(&self.state)
                && self.check_workspace_owner(owner.id).as_ref() == Ok(owner)
                && self
                    .state
                    .tabs
                    .find(owner.id)
                    .is_some_and(|tab| tab.owns(owner))
                && next.workspace_path == self.runtime.workspace_key
                && next.parent_id.is_none()
                && matches!(repo.get_session(next.id), Ok(Some(ref row)) if row == next)
                && matches!(
                    repo.session_fork_origin(copy, &self.runtime.workspace_key),
                    Ok(Some(link)) if link == target.origin
                )
        };
        if !valid() {
            return Err(STALE_FORK);
        }
        let messages = load_replay(repo, next, self.options.mini_replay).map_err(|_| STALE_FORK)?;
        if !valid() {
            return Err(STALE_FORK);
        }
        self.activate_session(next.clone(), &messages).await;
        self.state.suppress_repeat = true;
        Ok(())
    }
}
