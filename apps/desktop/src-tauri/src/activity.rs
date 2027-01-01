//! Native idle-sleep requests follow live task resources. No copied events,
//! session history or delayed WebView messages can acquire or prolong one.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

use opencode_core::{agent::AgentRunner, permission::engine::PermissionEngine};
use uuid::Uuid;

#[cfg(any(windows, target_os = "macos"))]
mod native;

/// A manually requested display hold. The server owns only its release
/// callback. The native token always stays on the desktop thread.
pub(crate) struct ScreenHold(Option<Box<dyn FnOnce() + Send + Sync>>);

impl ScreenHold {
    pub(crate) fn new(release: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self(Some(Box::new(release)))
    }
}

impl Drop for ScreenHold {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

pub(crate) async fn request_screen<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<ScreenHold, String> {
    #[cfg(any(windows, target_os = "macos"))]
    if let Some(hold) = native::request_screen(app).await {
        return Ok(hold);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = app;
    Err(
        "Could not keep this display active. Check the system power settings and try again."
            .to_owned(),
    )
}

#[derive(Clone, Default)]
pub(crate) struct Activity(Option<Arc<Controller>>);

struct Controller {
    state: Mutex<State>,
    set: Box<dyn Fn(bool) + Send + Sync>,
}

#[derive(Default)]
struct State {
    tasks: HashMap<Uuid, Task>,
    held: bool,
    closed: bool,
}

struct Task {
    root: Uuid,
    session: Option<Uuid>,
    parent: Option<Uuid>,
    parallel: bool,
    waits: usize,
    calls: usize,
    joins: usize,
}

impl State {
    fn active(&self) -> bool {
        self.tasks.iter().any(|(id, task)| {
            // A foreground child owns the parent's execution until it exits.
            // Parallel workers do not stop a still-streaming parent.
            let delegated = self
                .tasks
                .values()
                .filter(|child| child.parent == Some(*id) && !child.parallel)
                .count();
            // Completion removes the active child before waking its caller.
            // A join with no active worker has the answer in flight already.
            let joining = if task.joins > 0
                && self
                    .tasks
                    .values()
                    .any(|child| child.parent == Some(*id) && child.parallel)
            {
                task.joins
            } else {
                0
            };
            task.calls.max(1) > task.waits + delegated + joining
        })
    }

    fn remove(&mut self, id: Uuid) {
        if self.tasks.remove(&id).is_none() {
            return;
        }
        // A cancelled parent can leave a child future unwinding. Do not
        // retain its power request or let it attach to a subsequent turn.
        while let Some(child) = self
            .tasks
            .iter()
            .find_map(|(key, t)| (t.parent == Some(id)).then_some(*key))
        {
            self.remove(child);
        }
    }
}

enum Resource {
    Task(Uuid),
    Wait(Uuid),
    Call(Uuid),
    Join(Uuid),
}

/// Identifies a single execution, never just a resumable session ID.
#[derive(Default)]
pub(crate) struct Lease(Option<(Weak<Controller>, Resource)>);

impl Drop for Lease {
    fn drop(&mut self) {
        let Some((owner, resource)) = self.0.take() else {
            return;
        };
        if let Some(owner) = owner.upgrade() {
            owner.change(|state| match resource {
                Resource::Task(id) => state.remove(id),
                Resource::Join(id) => {
                    if let Some(task) = state.tasks.get_mut(&id) {
                        task.joins = task.joins.saturating_sub(1);
                    }
                }
                Resource::Call(id) => {
                    if let Some(task) = state.tasks.get_mut(&id) {
                        task.calls = task.calls.saturating_sub(1);
                    }
                }
                Resource::Wait(id) => {
                    if let Some(task) = state.tasks.get_mut(&id) {
                        task.waits = task.waits.saturating_sub(1);
                    }
                }
            });
        }
    }
}

impl Controller {
    fn change<T: Default>(&self, update: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return T::default();
        }
        let result = update(&mut state);
        let desired = state.active();
        if desired != state.held {
            state.held = desired;
            (self.set)(desired);
        }
        result
    }

    fn child(self: &Arc<Self>, root: Uuid, parent: Uuid, session: Uuid, parallel: bool) -> Lease {
        self.change(|state| {
            let Some(parent) = state
                .tasks
                .iter()
                .find_map(|(id, t)| (t.root == root && t.session == Some(parent)).then_some(*id))
            else {
                return Lease::default();
            };
            let id = Uuid::new_v4();
            state.tasks.insert(
                id,
                Task {
                    root,
                    session: Some(session),
                    parent: Some(parent),
                    parallel,
                    waits: 0,
                    calls: 0,
                    joins: 0,
                },
            );
            Lease(Some((Arc::downgrade(self), Resource::Task(id))))
        })
    }

    fn joining(self: &Arc<Self>, root: Uuid, session: Uuid) -> Lease {
        self.change(|state| {
            let Some((id, task)) = state
                .tasks
                .iter_mut()
                .find(|(_, t)| t.session == Some(session) && t.root == root)
            else {
                return Lease::default();
            };
            task.joins += 1;
            Lease(Some((Arc::downgrade(self), Resource::Join(*id))))
        })
    }

    fn executing(self: &Arc<Self>, root: Uuid, session: Uuid) -> Lease {
        self.change(|state| {
            let Some((id, task)) = state
                .tasks
                .iter_mut()
                .find(|(_, t)| t.session == Some(session) && t.root == root)
            else {
                return Lease::default();
            };
            task.calls += 1;
            Lease(Some((Arc::downgrade(self), Resource::Call(*id))))
        })
    }

    fn wait(self: &Arc<Self>, root: Option<Uuid>, session: Uuid) -> Lease {
        self.change(|state| {
            let Some((id, task)) = state
                .tasks
                .iter_mut()
                .find(|(_, t)| t.session == Some(session) && root.is_none_or(|r| t.root == r))
            else {
                return Lease::default();
            };
            task.waits += 1;
            Lease(Some((Arc::downgrade(self), Resource::Wait(*id))))
        })
    }
}

impl Activity {
    #[cfg(any(windows, target_os = "macos", test))]
    pub(crate) fn new(set: impl Fn(bool) + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(Controller {
            state: Mutex::default(),
            set: Box::new(set),
        })))
    }

    pub(crate) fn desktop<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> Self {
        #[cfg(any(windows, target_os = "macos"))]
        {
            native::controller(app)
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = app;
            Self::default()
        }
    }

    fn begin(&self, session: Option<Uuid>) -> Lease {
        let Some(controller) = &self.0 else {
            return Lease::default();
        };
        controller.change(|state| {
            let id = Uuid::new_v4();
            state.tasks.insert(
                id,
                Task {
                    root: id,
                    session,
                    parent: None,
                    parallel: false,
                    waits: 0,
                    calls: 0,
                    joins: 0,
                },
            );
            Lease(Some((Arc::downgrade(controller), Resource::Task(id))))
        })
    }

    pub(crate) fn turn(&self, runner: &AgentRunner, permissions: &PermissionEngine) -> Lease {
        let lease = self.begin(Some(runner.session_id()));
        let Some((owner, Resource::Task(root))) = &lease.0 else {
            return lease;
        };
        let root = *root;
        // Every desktop turn has its own runner and permission engine.
        // These factories retain only the resource owner weakly. They never
        // receive a prompt, command, secret name, or permission target.
        let children = owner.clone();
        let waits = owner.clone();
        let tools = owner.clone();
        let joins = owner.clone();
        let installed = runner.install_execution_resources(
            move |parent, session, parallel| {
                children
                    .upgrade()
                    .map(|active| active.child(root, parent, session, parallel))
            },
            move |session| {
                tools
                    .upgrade()
                    .map(|active| active.executing(root, session))
            },
            move |session| joins.upgrade().map(|active| active.joining(root, session)),
        ) && permissions.install_prompt_resource(move |session| {
            waits
                .upgrade()
                .map(|active| active.wait(Some(root), session))
        });
        if installed {
            lease
        } else {
            Lease::default()
        }
    }

    pub(crate) fn independent(&self) -> Lease {
        self.begin(None)
    }

    pub(crate) fn wait(&self, session: Uuid) -> Lease {
        self.0
            .as_ref()
            .map(|owner| owner.wait(None, session))
            .unwrap_or_default()
    }

    pub(crate) fn close(&self) {
        if let Some(controller) = &self.0 {
            controller.change(|state| {
                state.closed = true;
                state.tasks.clear();
            });
        }
    }
}

#[cfg(test)]
mod tests;
