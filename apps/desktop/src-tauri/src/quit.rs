//! Confirm explicit requests to quit without intercepting updater restarts
//! or OS shutdown. All observations and decisions stay in the native host.

use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};
use uuid::Uuid;

use crate::{AppRuntime, TerminalManager};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Task {
    Turn(Uuid),
    Starting(Uuid),
    Scheduled(Uuid),
    Goal(Uuid),
    Handoff(Uuid),
    NewSession,
    Worktree,
    Command(Uuid),
    Background(Uuid),
    Terminal(String),
    Update,
    Unverified,
}
pub(crate) type Work = BTreeSet<Task>;

// Close, Cmd+Q and tray actions can arrive together. The permit travels
// with the callback. Dropping it on any non-exit path reopens the gate.
#[derive(Default)]
pub(crate) struct Gate(Arc<AtomicBool>);

struct Permit(Option<Arc<AtomicBool>>);

impl Gate {
    fn acquire(&self) -> Option<Permit> {
        self.0
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Permit(Some(self.0.clone())))
    }
}

impl Permit {
    fn commit(mut self) {
        self.0.take();
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(flag) = self.0.take() {
            flag.store(false, Ordering::Release);
        }
    }
}

pub(crate) fn request<R: Runtime>(app: &AppHandle<R>) {
    if let Some(permit) = app.state::<Gate>().acquire() {
        check(app.clone(), permit, None);
    }
}

async fn observe<R: Runtime>(app: &AppHandle<R>) -> Work {
    let mut work = match app.try_state::<Arc<AppRuntime>>() {
        Some(runtime) => {
            match tokio::time::timeout(Duration::from_secs(3), runtime.quit_work()).await {
                Ok(work) => work,
                Err(_) => Work::from([Task::Unverified]),
            }
        }
        None => Work::from([Task::Unverified]),
    };
    work.extend(
        opencode_core::background_shells::global()
            .running_notification_ids()
            .into_iter()
            .map(Task::Background),
    );
    if let Some(terminals) = app.try_state::<Arc<TerminalManager>>() {
        work.extend(
            terminals
                .list()
                .into_iter()
                .map(|terminal| Task::Terminal(terminal.id)),
        );
    }
    work
}

fn can_quit(current: &Work, reviewed: Option<&Work>) -> bool {
    current.is_empty() || reviewed.is_some_and(|approved| current.is_subset(approved))
}

// Names, shell commands, paths, terminal titles, and chat IDs do not belong
// in a system dialog, especially when the workbench is hidden in the tray.
fn warning(work: &Work) -> String {
    let mut lines = Vec::new();
    if work.contains(&Task::Unverified) {
        lines.push("TruongCode couldn’t check for active chats. Quitting may interrupt work.");
    }
    if work.iter().any(|task| {
        matches!(
            task,
            Task::Turn(_)
                | Task::Starting(_)
                | Task::Scheduled(_)
                | Task::Goal(_)
                | Task::Handoff(_)
                | Task::NewSession
        )
    }) {
        lines.push("Quitting will stop work in active chats.");
    }
    if work
        .iter()
        .any(|task| matches!(task, Task::Command(_) | Task::Background(_)))
    {
        lines.push("Running commands will stop.");
    }
    if work.iter().any(|task| matches!(task, Task::Terminal(_))) {
        lines.push("Open terminals will close and unsaved work may be lost.");
    }
    if work.contains(&Task::Worktree) {
        lines.push("A worktree is being removed. It may be left incomplete.");
    }
    if work.contains(&Task::Update) {
        lines.push("An app update is in progress. Quitting may interrupt it.");
    }
    lines.join("\n")
}

const SHOW: &str = "Show workbench";
const QUIT: &str = "Quit";

fn check<R: Runtime>(app: AppHandle<R>, permit: Permit, reviewed: Option<Work>) {
    tauri::async_runtime::spawn(async move {
        let work = observe(&app).await;
        if can_quit(&work, reviewed.as_ref()) {
            permit.commit();
            app.exit(0);
            return;
        }

        // A non-destructive default also lets a tray user return directly
        // to the workbench. Cancel leaves the visibility preference alone.
        let handle = app.clone();
        app.dialog()
            .message(warning(&work))
            .title("Quit TruongCode?")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::YesNoCancelCustom(
                SHOW.into(),
                QUIT.into(),
                "Cancel".into(),
            ))
            .show_with_result(move |answer| match answer {
                MessageDialogResult::Custom(label) if label == QUIT => {
                    // A different run in the same chat is new work, even
                    // when the number of active chats hasn't changed.
                    check(handle, permit, Some(work));
                }
                MessageDialogResult::Custom(label) if label == SHOW => {
                    let _ = crate::window_placement::reveal(&handle);
                }
                _ => {}
            });
    });
}

#[cfg(target_os = "macos")]
pub(crate) fn install_menu<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem, MenuItemKind};
    const ID: &str = "workbench-quit";
    let menu = Menu::default(app)?;
    // In the pinned Tauri standard menu the last item of the first
    // (application) submenu is Quit. Its visible title is localized.
    // Keep the stock Edit, Window, Services and other native items.
    if let Some(MenuItemKind::Submenu(application)) = menu.items()?.into_iter().next() {
        if let Some(item @ MenuItemKind::Predefined(_)) = application.items()?.pop() {
            application.remove(&item)?;
            application.append(&MenuItem::with_id(
                app,
                ID,
                "Quit TruongCode",
                true,
                Some("CmdOrCtrl+Q"),
            )?)?;
        }
    }
    app.set_menu(menu)?;
    app.on_menu_event(|app, event| {
        if event.id().as_ref() == ID {
            request(app);
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_prompts_do_not_overlap_and_cancel_allows_a_later_request() {
        let gate = Gate::default();
        let first = gate.acquire().unwrap();
        assert!(gate.acquire().is_none());
        drop(first);
        gate.acquire().unwrap().commit();
        assert!(gate.acquire().is_none());
    }

    #[test]
    fn quit_rechecks_run_and_terminal_identity_even_when_counts_match() {
        let first = Task::Turn(Uuid::new_v4());
        let second = Task::Turn(Uuid::new_v4());
        let reviewed = Work::from([first.clone(), Task::Terminal("one".into())]);
        assert!(can_quit(&Work::new(), None));
        assert!(!can_quit(&reviewed, None));
        assert!(can_quit(&reviewed, Some(&reviewed)));
        assert!(can_quit(&Work::from([first.clone()]), Some(&reviewed)));
        assert!(!can_quit(
            &Work::from([second, Task::Terminal("one".into())]),
            Some(&reviewed)
        ));
        assert!(!can_quit(
            &Work::from([first, Task::Terminal("two".into())]),
            Some(&reviewed)
        ));
        let unknown = Work::from([Task::Unverified]);
        assert!(!can_quit(&unknown, None));
        assert!(!can_quit(&unknown, Some(&reviewed)));
        assert!(!can_quit(&reviewed, Some(&unknown)));
        assert!(can_quit(&unknown, Some(&unknown)));
    }

    #[test]
    fn quit_summary_mentions_only_affected_work_without_private_details() {
        let id = Uuid::new_v4();
        let terminal = Task::Terminal("PRIVATE_TITLE".into());
        let only = warning(&Work::from([terminal.clone()]));
        assert!(only.contains("terminals") && !only.contains("chats"));
        let text = warning(&Work::from([
            Task::Command(id),
            Task::Background(id),
            Task::Update,
            terminal,
            Task::Handoff(id),
            Task::Turn(id),
            Task::Worktree,
            Task::Unverified,
        ]));
        for kind in [
            "commands",
            "update",
            "terminals",
            "stop work in active chats.",
            "worktree",
            "couldn’t check",
        ] {
            assert_eq!(text.matches(kind).count(), 1, "{text}");
        }
        assert!(!text.contains("PRIVATE_TITLE") && !text.contains(&id.to_string()));
    }
}
