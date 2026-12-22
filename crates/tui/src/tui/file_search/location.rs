//! A requested working directory belongs to one foreground chat. Keep
//! the relative label separate from transcript notices and history.
use super::{AgentMode, AppState, Overlay, PathBuf, Status, Uuid};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use std::{
    fmt,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub(in crate::tui) struct Position {
    session: Uuid,
    epoch: u64,
    entries: usize,
    workspace: PathBuf,
    agent: Option<String>,
    model: String,
    mode: AgentMode,
    label: Option<Zeroizing<String>>,
    until: Instant,
}

impl fmt::Debug for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkingDirectory").finish_non_exhaustive()
    }
}

impl AppState {
    pub(in crate::tui) fn wants_status_folder(&self, key: KeyEvent) -> bool {
        self.status_typed
            && key.kind == KeyEventKind::Press
            && key.modifiers.is_empty()
            && key.code == KeyCode::Enter
            && self.tab_idle()
            && self.worker_parent.is_none()
            && !self.has_files()
            && matches!(self.overlay, Overlay::None | Overlay::Slash { .. })
            && self.composer.copy_origin()
            && self.composer.chars().len() == 7
            && self.composer.text().eq_ignore_ascii_case("/status")
    }

    pub(in crate::tui) fn show_status_folder(&mut self, session: Uuid, label: Option<String>) {
        self.status_folder = Some(Box::new(Position {
            session,
            epoch: self.transcript_epoch,
            entries: self.transcript.len(),
            workspace: self.workspace_root.clone(),
            model: self.displayed_model().to_owned(),
            mode: self.mode,
            agent: self.active_agent.clone(),
            label: label.map(Zeroizing::new),
            until: Instant::now() + Duration::from_secs(15),
        }));
    }

    pub(in crate::tui) fn status_deadline(&self) -> Option<Instant> {
        self.status_folder.as_ref().map(|row| row.until)
    }

    pub(in crate::tui) fn status_location(&self) -> Option<&str> {
        let row = self.status_folder.as_ref()?;
        if self.session_id != Some(row.session)
            || self.transcript_epoch != row.epoch
            || self.transcript.len() != row.entries
            || self.workspace_root != row.workspace
            || self.mode != row.mode
            || self.active_agent != row.agent
            || self.displayed_model() != row.model
            || self.worker_parent.is_some()
            || !self.tab_idle()
            || !self.overlay.is_none()
            || self.has_files()
            || !self.composer.is_empty()
            || self.composer.has_recall_draft()
            || self.quit_armed
            || Instant::now() >= row.until
        {
            return None;
        }
        Some(
            row.label
                .as_ref()
                .map_or("unavailable", |value| value.as_str()),
        )
    }

    pub(in crate::tui) fn picker_location(&self) -> Option<&str> {
        let (target, label) = self.file_menu.location.as_ref()?;
        (self.file_menu.directory
            && matches!(self.file_menu.status, Status::Ready | Status::Partial)
            && self.file_target().as_ref() == Some(target))
        .then_some(label.as_str())
    }
}
