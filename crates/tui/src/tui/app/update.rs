//! Explicit standalone CLI release checks. Only the host keeps the
//! installer. A visible, selected version earns one install receipt.
use super::{AppState, Effect, Host, NoticeKind, Overlay, Uuid};
use crate::cli::distribution::interactive::{self, Offer};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Size;
use std::time::{Duration, Instant, SystemTime};
use tokio::task::JoinHandle;

pub(in crate::tui) const DIRECT: &str =
    "Type /update without arguments or open it from Ctrl+P to keep this draft.";
pub(in crate::tui) const IDLE: &str = "Finish active work before checking for a CLI update.";
pub(super) const EXPIRED: &str = "Update review expired. Reopen /update.";
const FAILED: &str = "Update task interrupted. Check the CLI version before trying again.";
const LIFETIME: Duration = Duration::from_secs(300);

pub(in crate::tui) fn command(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("/update"))
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::tui) enum Phase {
    Checking,
    Current,
    Available(String),
    Installing(String),
    Installed { version: String, cleanup: bool },
    Failed(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    ticket: Uuid,
    session: Uuid,
    pub(in crate::tui) phase: Phase,
    pub(in crate::tui) selected: bool,
    screen: Option<Size>,
    approved: Option<Uuid>,
    born: Instant,
    wall: SystemTime,
}

impl Menu {
    fn fresh(session: Uuid) -> Self {
        Self {
            ticket: Uuid::new_v4(),
            session,
            phase: Phase::Checking,
            selected: false,
            screen: None,
            approved: None,
            born: Instant::now(),
            wall: SystemTime::now(),
        }
    }
    fn show(&mut self, phase: Phase) {
        self.phase = phase;
        self.disarm();
        self.born = Instant::now();
        self.wall = SystemTime::now();
    }
    fn fresh_offer(&self) -> bool {
        self.born.elapsed() < LIFETIME && self.wall.elapsed().is_ok_and(|age| age < LIFETIME)
    }
    fn action(&self) -> bool {
        matches!(self.phase, Phase::Available(_) | Phase::Installed { .. })
    }
    pub(in crate::tui) fn disarm(&mut self) {
        self.screen = None;
        self.selected = false;
        self.approved = None;
    }
    pub(in crate::tui) fn painted(&mut self, screen: Size, complete: bool) {
        self.check_screen(screen);
        if complete {
            self.screen = Some(screen);
        } else {
            self.disarm();
        }
    }
    pub(super) fn check_screen(&mut self, screen: Size) {
        if self.screen.is_some_and(|seen| seen != screen) {
            self.disarm();
        }
    }
}

impl AppState {
    pub(super) fn awaiting_update_frame(&self) -> bool {
        matches!(&self.overlay,Overlay::Update(menu) if menu.action() && menu.screen.is_none())
    }
    pub(super) fn update_deadline(&self) -> Option<Instant> {
        match &self.overlay {
            Overlay::Update(menu) if matches!(menu.phase, Phase::Available(_)) => {
                Some(menu.born + LIFETIME)
            }
            _ => None,
        }
    }
    pub(in crate::tui) fn request_update(&mut self, slash: bool) -> Vec<Effect> {
        if self.overlay.is_modal() {
            return Vec::new();
        }
        self.suppress_repeat = true;
        let Some(session) = self.session_id.filter(|_| self.allow_approvals()) else {
            self.push_notice(NoticeKind::Warning, IDLE);
            return Vec::new();
        };
        if slash {
            if !self.composer.text().eq_ignore_ascii_case("/update")
                || self.direct_command_id().is_none()
                || self.composer.has_recall_draft()
                || self.composer.selection().is_some()
                || self.composer.cursor() != self.composer.chars().len()
            {
                self.push_notice(NoticeKind::Warning, DIRECT);
                return Vec::new();
            }
            self.composer.clear();
        }
        self.close_overlay();
        vec![Effect::CheckUpdate(session)]
    }

    pub(in crate::tui) fn update_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        self.suppress_repeat = true;
        let plain = key.modifiers.is_empty();
        let cancel = (plain && key.code == KeyCode::Esc)
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')));
        let idle = self.allow_approvals();
        let Overlay::Update(menu) = &mut self.overlay else {
            return Vec::new();
        };
        // Once a replacement is confirmed do not imply it can still be
        // cancelled. The signed installer completes even during shutdown.
        if matches!(menu.phase, Phase::Installing(_)) {
            return Vec::new();
        }
        if cancel || !idle || self.session_id != Some(menu.session) {
            self.close_overlay();
            return Vec::new();
        }
        if plain && key.code == KeyCode::Enter && !menu.action() {
            if !matches!(menu.phase, Phase::Checking) {
                self.close_overlay();
            }
            return Vec::new();
        }
        if !menu.action() || menu.screen.is_none() || menu.approved.is_some() {
            return Vec::new();
        }
        if matches!(menu.phase, Phase::Available(_)) && !menu.fresh_offer() {
            self.close_overlay();
            self.push_notice(NoticeKind::Warning, EXPIRED);
            return Vec::new();
        }
        if plain && matches!(key.code, KeyCode::Left | KeyCode::Right | KeyCode::Tab)
            || key.code == KeyCode::BackTab
                && matches!(key.modifiers, KeyModifiers::SHIFT | KeyModifiers::NONE)
        {
            menu.selected = !menu.selected;
            menu.screen = None;
        } else if plain && key.code == KeyCode::Enter {
            if !menu.selected {
                self.close_overlay();
            } else if matches!(menu.phase, Phase::Installed { .. }) {
                // Keep the normal exit warning for unsaved drafts and shells.
                self.overlay = Overlay::ConfirmExit;
            } else {
                let receipt = Uuid::new_v4();
                menu.approved = Some(receipt);
                return vec![Effect::InstallUpdate(receipt)];
            }
        }
        Vec::new()
    }
}

pub(super) enum Work {
    Checking(Uuid, JoinHandle<Result<Option<Offer>, &'static str>>),
    Ready(Uuid, Offer),
    Installing(Uuid, JoinHandle<Result<bool, &'static str>>),
}

pub(super) enum Reply {
    Checked(Uuid, Result<Option<Offer>, &'static str>),
    Installed(Uuid, Result<bool, &'static str>),
}

pub(super) async fn next(work: &mut Option<Work>) -> Reply {
    match work {
        Some(Work::Checking(id, task)) => Reply::Checked(*id, task.await.unwrap_or(Err(FAILED))),
        Some(Work::Installing(id, task)) => {
            Reply::Installed(*id, task.await.unwrap_or(Err(FAILED)))
        }
        _ => std::future::pending().await,
    }
}

impl Host {
    fn can_update(&self, session: Uuid) -> bool {
        self.session_id == session
            && self.state.session_id == Some(session)
            && self.state.allow_approvals()
            && self.live_tabs.is_empty()
            && self.active_job.is_none()
            && self.deferred_shell.is_none()
            && self.workspace_shells_idle()
            && !self.quitting
    }

    pub(super) fn check_update(&mut self, session: Uuid) {
        self.retire_update();
        if !self.state.overlay.is_none() || self.update.is_some() || !self.can_update(session) {
            self.state.push_notice(NoticeKind::Warning, IDLE);
            return;
        }
        let menu = Menu::fresh(session);
        self.update = Some(Work::Checking(
            menu.ticket,
            tokio::spawn(interactive::check()),
        ));
        self.state.overlay = Overlay::Update(Box::new(menu));
    }

    pub(super) fn retire_update(&mut self) {
        let Some(Work::Checking(ticket, _) | Work::Ready(ticket, _)) = &self.update else {
            return;
        };
        if matches!(&self.state.overlay, Overlay::Update(menu) if menu.ticket==*ticket && menu.session==self.session_id && self.state.allow_approvals())
        {
            return;
        }
        if let Some(Work::Checking(_, task)) = self.update.take() {
            task.abort()
        }
        if matches!(self.state.overlay, Overlay::Update(_)) {
            self.state.close_overlay()
        }
    }

    pub(super) async fn finish_update_on_exit(&mut self) {
        match self.update.take() {
            Some(Work::Checking(_, task)) => task.abort(),
            Some(Work::Installing(_, task)) => {
                let _ = task.await;
            }
            _ => {}
        }
    }

    pub(super) fn install_update(&mut self, receipt: Uuid) {
        let Overlay::Update(menu) = &self.state.overlay else {
            return;
        };
        if menu.approved != Some(receipt) {
            return;
        }
        let allowed = menu.selected
            && menu.screen.is_some()
            && menu.fresh_offer()
            && self.can_update(menu.session)
            && matches!((&self.update,&menu.phase),(Some(Work::Ready(ticket,offer)),Phase::Available(version))
                if *ticket==menu.ticket && version==offer.version());
        if !allowed {
            self.state.close_overlay();
            self.retire_update();
            self.state.push_notice(NoticeKind::Warning, EXPIRED);
            return;
        }
        let Some(Work::Ready(ticket, offer)) = self.update.take() else {
            return;
        };
        if let Overlay::Update(menu) = &mut self.state.overlay {
            menu.show(Phase::Installing(offer.version().to_owned()));
            self.update = Some(Work::Installing(ticket, tokio::spawn(offer.install())));
        }
    }

    pub(super) fn finish_update(&mut self, reply: Reply) {
        let ticket = match (&self.update, &reply) {
            (Some(Work::Checking(live, _)), Reply::Checked(id, _))
            | (Some(Work::Installing(live, _)), Reply::Installed(id, _))
                if live == id =>
            {
                *live
            }
            _ => return,
        };
        self.update = None;
        let Overlay::Update(menu) = &mut self.state.overlay else {
            return;
        };
        if ticket != menu.ticket || menu.session != self.session_id {
            return;
        }
        let phase = match reply {
            Reply::Checked(_, Ok(None)) => Phase::Current,
            Reply::Checked(_, Ok(Some(offer))) => {
                let phase = Phase::Available(offer.version().to_owned());
                self.update = Some(Work::Ready(ticket, offer));
                phase
            }
            Reply::Installed(_, Ok(cleanup)) => {
                let Phase::Installing(version) = &menu.phase else {
                    return;
                };
                Phase::Installed {
                    version: version.clone(),
                    cleanup,
                }
            }
            Reply::Checked(_, Err(message)) | Reply::Installed(_, Err(message)) => {
                Phase::Failed(message)
            }
        };
        menu.show(phase);
    }
}
