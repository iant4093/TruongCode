//! A local snapshot of usage across retained workspace chats. Opening this
//! view never submits a prompt or modifies the history being inspected.
use std::{fmt, path::PathBuf, sync::Arc};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_storage::stats::StatsScan;
use uuid::Uuid;

use super::state::{AppState, Effect, NoticeKind, Overlay};
use crate::{
    cli::stats::window,
    runtime::{database_path, Runtime},
};

mod report;
pub(super) use report::Report;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Period {
    Year,
    Days(u32),
    All,
}

impl Period {
    fn parse(arg: &str) -> Option<Self> {
        match arg.to_ascii_lowercase().as_str() {
            "" | "year" => Some(Self::Year),
            "all" => Some(Self::All),
            "today" => Some(Self::Days(1)),
            _ => arg
                .parse::<u32>()
                .ok()
                .filter(|d| (1..=3660).contains(d))
                .map(Self::Days),
        }
    }

    fn next(self, back: bool) -> Self {
        const PRESETS: [Period; 6] = [
            Period::Days(1),
            Period::Days(7),
            Period::Days(30),
            Period::Days(90),
            Period::Year,
            Period::All,
        ];
        let Some(index) = PRESETS.iter().position(|p| *p == self) else {
            // A custom numeric day range is between two presets.
            let next = PRESETS.partition_point(|p| {
                matches!((p, self),
                (Self::Days(n), Self::Days(days)) if *n < days)
            });
            return PRESETS[next.saturating_sub(usize::from(back))];
        };
        let step = if back { PRESETS.len() - 1 } else { 1 };
        PRESETS[(index + step) % PRESETS.len()]
    }

    fn range(self, now: i64) -> (i64, i64) {
        let days = match self {
            Self::Days(value) => Some(value),
            _ => None,
        };
        window(days, None, self == Self::All, now)
    }

    pub(super) fn label(self) -> String {
        match self {
            Self::Year => "Year to date".into(),
            Self::Days(1) => "Today".into(),
            Self::Days(n) => format!("{n} days"),
            Self::All => "All time".into(),
        }
    }
}

/// Only the view holds this owner. The blocking task holds the scan alone,
/// so replacing, closing, or preempting a view interrupts its SQLite query.
struct Owner {
    id: Uuid,
    session: Uuid,
    root: PathBuf,
    scan: Arc<StatsScan>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.scan.cancel();
    }
}

impl PartialEq for Owner {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

#[derive(Clone, PartialEq)]
pub(super) enum Status {
    Queued,
    Loading,
    Ready(Arc<Report>),
    Failed,
}

#[derive(Clone, PartialEq)]
pub struct View {
    owner: Arc<Owner>,
    pub(super) period: Period,
    pub(super) status: Status,
    pub(super) offset: usize,
    page: usize,
    limit: usize,
}

impl fmt::Debug for View {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkspaceStats")
            .field("period", &self.period)
            .finish_non_exhaustive()
    }
}

impl View {
    pub(super) fn layout(&mut self, page: usize, limit: usize) {
        self.page = page.max(1);
        self.limit = limit;
        self.offset = self.offset.min(limit);
    }

    pub(super) fn scroll(&mut self, delta: isize) {
        self.offset = self.offset.saturating_add_signed(delta).min(self.limit);
    }
}

impl AppState {
    pub(super) fn open_stats(&mut self, arg: &str, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        if self.overlay.is_modal() || !self.prompt_available() || self.session_id.is_none() {
            return Vec::new();
        }
        let Some(period) = Period::parse(arg) else {
            self.push_notice(
                NoticeKind::Warning,
                "Use /stats year, /stats all, or /stats with 1 to 3660 days.",
            );
            return Vec::new();
        };
        if slash {
            if self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || self.composer.chars().iter().any(|ch| ch.is_control())
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use Ctrl+P and choose workspace usage statistics to keep this draft.",
                );
                return Vec::new();
            }
            self.composer.clear();
        }
        self.refresh_stats(period)
    }

    fn refresh_stats(&mut self, period: Period) -> Vec<Effect> {
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        self.suppress_repeat = true;
        let id = Uuid::new_v4();
        self.overlay = Overlay::Stats(Box::new(View {
            owner: Arc::new(Owner {
                id,
                session,
                root: self.workspace_root.clone(),
                scan: Arc::new(StatsScan::default()),
            }),
            period,
            status: Status::Queued,
            offset: 0,
            page: 8,
            limit: 0,
        }));
        vec![Effect::ReadStats(id)]
    }

    fn stats_view(&mut self, runtime: &Runtime, session: Uuid, id: Uuid) -> Option<&mut View> {
        if !self.prompt_available() {
            return None;
        }
        let Overlay::Stats(view) = &mut self.overlay else {
            return None;
        };
        (id == view.owner.id
            && session == view.owner.session
            && self.session_id == Some(session)
            && self.workspace_root == view.owner.root
            && self.workspace_root == runtime.workspace_root)
            .then_some(view)
    }

    pub(super) fn stats_reader(
        &mut self,
        runtime: &Runtime,
        session: Uuid,
        id: Uuid,
    ) -> Option<impl FnOnce() -> Option<Arc<Report>> + Send + 'static> {
        let view = self.stats_view(runtime, session, id)?;
        if !matches!(view.status, Status::Queued) {
            return None;
        }
        view.status = Status::Loading;
        let (from, to) = view.period.range(opencode_core::now_millis());
        let scan = Arc::clone(&view.owner.scan);
        let workspace = runtime.workspace_key.clone();
        let path = database_path(&runtime.loaded.paths);
        let labels = report::Labels::current(runtime);
        Some(move || {
            let (stats, checks) = scan
                .read_checked(&path, Some(&workspace), None, from, to)
                .ok()?;
            Some(Arc::new(labels.summarize(stats, checks, from, to)))
        })
    }

    pub(super) fn stats_loaded(
        &mut self,
        runtime: &Runtime,
        session: Uuid,
        id: Uuid,
        report: Option<Arc<Report>>,
    ) {
        if let Some(view) = self.stats_view(runtime, session, id) {
            if matches!(view.status, Status::Loading) {
                view.status = report.map_or(Status::Failed, Status::Ready);
            }
        }
    }

    pub(super) fn handle_stats_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Overlay::Stats(view) = &mut self.overlay else {
            return Vec::new();
        };
        let plain = key.modifiers.is_empty();
        if (plain && key.code == KeyCode::Esc)
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            self.close_overlay();
            self.suppress_repeat = true;
            self.refresh_completion_overlay();
            return Vec::new();
        }
        let shift_tab = key.modifiers == KeyModifiers::SHIFT
            && matches!(key.code, KeyCode::Tab | KeyCode::BackTab);
        if key.kind == KeyEventKind::Press && (plain || shift_tab) {
            let range = match key.code {
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => Some(
                    view.period
                        .next(shift_tab || matches!(key.code, KeyCode::Left | KeyCode::BackTab)),
                ),
                KeyCode::Char('r') => Some(view.period),
                _ => None,
            };
            if let Some(period) = range {
                return self.refresh_stats(period);
            }
        }
        if plain {
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => view.scroll(-1),
                KeyCode::Down | KeyCode::Char('j') => view.scroll(1),
                KeyCode::Home => view.offset = 0,
                KeyCode::End => view.offset = view.limit,
                KeyCode::PageUp => view.offset = view.offset.saturating_sub(view.page),
                KeyCode::PageDown => {
                    view.offset = view.offset.saturating_add(view.page).min(view.limit)
                }
                _ => {}
            }
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::stats::DAY;

    #[test]
    fn ranges_follow_cli_utc_boundaries_and_custom_day_navigation() {
        let now = 1_709_251_200_000; // 2024-03-01 at 00:00 UTC
        assert_eq!(Period::Year.range(now), (now - 60 * DAY, now + 1));
        assert_eq!(Period::Days(2).range(now), (now - DAY, now + 1));
        assert_eq!(Period::All.range(now), (0, now + 1));
        assert_eq!(Period::Days(14).next(true), Period::Days(7));
        assert_eq!(Period::Days(14).next(false), Period::Days(30));
        assert_eq!(Period::Days(3660).next(false), Period::Year);
        assert_eq!(Period::Year.next(false), Period::All);
        assert_eq!(Period::All.next(false), Period::Days(1));
        assert_eq!(Period::Days(1).next(true), Period::All);
        assert_eq!(Period::parse("3661"), None);
        assert_eq!(Period::parse("0"), None);
    }
}
