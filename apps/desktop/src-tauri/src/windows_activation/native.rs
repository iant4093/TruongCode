use std::{
    ffi::OsString,
    fmt, io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::absolute,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
};

use super::{confirm_visibility, Visibility};
use opencode_integrations::config::ConfigPaths;
use tauri::Manager;
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_ALREADY_EXISTS, WAIT_OBJECT_0},
    System::Threading::{
        CreateEventW, GetCurrentThreadId, ResetEvent, SetEvent, WaitForMultipleObjects,
        WaitForSingleObject, INFINITE,
    },
    UI::WindowsAndMessaging::{
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, ShowWindow, SW_RESTORE, SW_SHOW,
    },
};

type Shared = Arc<Event>;

struct Event(OwnedHandle);

impl Event {
    fn create(name: Option<&str>, manual: bool) -> io::Result<(Self, bool)> {
        let name = name.map(|label| label.encode_utf16().chain([0]).collect::<Vec<_>>());
        let label = name.as_ref().map_or(ptr::null(), |value| value.as_ptr());
        // SAFETY: the optional UTF-16 name is terminated and lives through
        // this call. Default security, no handle inheritance, initially idle.
        let raw = unsafe { CreateEventW(ptr::null(), manual.into(), 0, label) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: read the last error immediately on the creating thread.
        let existing = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        // SAFETY: this is a fresh non-null kernel handle from CreateEventW.
        // OwnedHandle closes it exactly once, after the final waiter drops it.
        Ok((Self(unsafe { OwnedHandle::from_raw_handle(raw) }), existing))
    }

    fn set(&self) -> bool {
        // SAFETY: borrowed live event.
        unsafe { SetEvent(self.0.as_raw_handle()) != 0 }
    }

    fn clear(&self) -> bool {
        // SAFETY: borrowed live event.
        unsafe { ResetEvent(self.0.as_raw_handle()) != 0 }
    }

    fn signaled(&self, millis: u32) -> bool {
        // SAFETY: the borrow keeps the handle live for the full wait.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), millis) == WAIT_OBJECT_0 }
    }

    fn requested(&self, stop: &Self) -> bool {
        let events = [stop.0.as_raw_handle(), self.0.as_raw_handle()];
        // SAFETY: the two distinct events are held for the entire wait.
        // Stop has priority if both events have fired.
        unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE) == WAIT_OBJECT_0 + 1 }
    }
}

#[derive(Debug)]
pub struct Unavailable;

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("The running TruongCode workbench did not respond.")
    }
}

impl std::error::Error for Unavailable {}

pub(crate) enum Launch {
    Start(Option<Primary>),
    Forwarded,
}

fn launch_key() -> Option<String> {
    // Future document or protocol launches must still reach their own
    // handlers. Never assume that an argument is a request for focus.
    if std::env::args_os().nth(1).is_some() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let workspace = absolute(crate::app::startup_workspace(
        &crate::DesktopOptions::default(),
    ))
    .ok()?;
    let paths = ConfigPaths::from_env(&workspace).ok()?;
    let history = crate::history_namespace::resolve(&paths).ok()?;
    let webview = std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").unwrap_or_default();
    let models = std::env::var_os("OPENCODE_RS_MODELS").unwrap_or_default();
    let mut parts = vec![
        exe.into_os_string(),
        workspace.into_os_string(),
        paths.global_config_dir.into_os_string(),
        paths.data_dir.into_os_string(),
        webview,
        models,
    ];
    for key in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
        parts.push(std::env::var_os(key).unwrap_or_default());
    }
    Some(super::scoped_name(
        &parts.iter().map(OsString::as_os_str).collect::<Vec<_>>(),
        history.as_deref(),
    ))
}

pub(crate) fn acquire() -> Result<Launch, Unavailable> {
    let Some(key) = launch_key() else {
        return Ok(Launch::Start(None));
    };
    claim(&key, 12_000)
}

fn claim(key: &str, millis: u32) -> Result<Launch, Unavailable> {
    // Create acknowledgement first. A request may arrive while setup is
    // running, before the first window exists. An auto-reset event retains
    // the request, and the manual acknowledgement wakes all waiting launches.
    let Ok((shown, _)) = Event::create(Some(&format!("{key}.Shown")), true) else {
        return Ok(Launch::Start(None));
    };
    let Ok((request, existing)) = Event::create(Some(key), false) else {
        return Ok(Launch::Start(None));
    };
    if !existing {
        return Ok(Launch::Start(Some(Primary { request, shown })));
    }
    // Do not let an old successful activation acknowledge a new request.
    if shown.clear() && request.set() && shown.signaled(millis) {
        Ok(Launch::Forwarded)
    } else {
        Err(Unavailable)
    }
}

pub(crate) struct Primary {
    request: Event,
    shown: Event,
}

pub(crate) struct Listener {
    stop: Shared,
    worker: Option<thread::JoinHandle<()>>,
}

impl Listener {
    pub(crate) fn stop(&self) {
        self.stop.set();
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            // The captured AppHandle may be the final owner of managed
            // state when the listener thread is already unwinding.
            if worker.thread().id() != thread::current().id() {
                let _ = worker.join();
            }
        }
    }
}

/// Run on the window's UI thread only. Tao caches its visibility flag, so
/// a window hidden by the OS can still look "shown" to a second show().
/// Apply normal placement and tray handling, then check the same HWND.
fn reveal_existing<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    let Some(window) = app.get_webview_window("main") else {
        return false;
    };
    let Ok(handle) = window.hwnd() else {
        return false;
    };
    let hwnd = handle.0;
    if hwnd.is_null() || crate::window_placement::reveal(app).is_err() {
        return false;
    }
    let inspect = || {
        // SAFETY: This handle belongs to the workbench above. Reject a
        // destroyed or foreign window before acting on the borrowed handle.
        unsafe {
            if GetWindowThreadProcessId(hwnd, ptr::null_mut()) != GetCurrentThreadId() {
                return None;
            }
            if IsIconic(hwnd) != 0 {
                Some(Visibility::Minimized)
            } else if IsWindowVisible(hwnd) == 0 {
                Some(Visibility::Hidden)
            } else {
                Some(Visibility::Visible)
            }
        }
    };
    confirm_visibility(inspect, |state| {
        // SW_SHOW keeps a hidden maximized window maximized. SW_RESTORE
        // is needed only for an iconic window. The return value describes
        // previous visibility, so always re-read the actual native state.
        let command = if state == Visibility::Minimized {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        // SAFETY: inspect verified the owning UI thread immediately above.
        unsafe {
            ShowWindow(hwnd, command);
        }
        let _ = window.set_focus();
    })
}

impl Primary {
    pub(crate) fn listen<R: tauri::Runtime>(
        self,
        app: tauri::AppHandle<R>,
    ) -> io::Result<Listener> {
        self.watch(move |done| {
            let handle = app.clone();
            app.run_on_main_thread(move || {
                let visible = !done.stop.signaled(0) && reveal_existing(&handle);
                if visible {
                    crate::trace_window("restored-from-launch");
                }
                done.finish(visible);
            })
            .is_ok()
        })
    }

    fn watch(self, schedule: impl Fn(Completion) -> bool + Send + 'static) -> io::Result<Listener> {
        let stop = Arc::new(Event::create(None, true)?.0);
        let halt = stop.clone();
        let worker = thread::Builder::new()
            .name("workbench-activation".into())
            .spawn(move || {
                let shown = Arc::new(self.shown);
                let pending = Arc::new(AtomicBool::new(false));
                while self.request.requested(&halt) {
                    // Repeated shortcut launches require at most one queued UI
                    // callback. The worker never waits for the window thread.
                    if !pending.swap(true, Ordering::AcqRel)
                        && !schedule(Completion {
                            stop: halt.clone(),
                            shown: shown.clone(),
                            pending: pending.clone(),
                        })
                    {
                        break;
                    }
                }
            })?;
        Ok(Listener {
            stop,
            worker: Some(worker),
        })
    }
}

struct Completion {
    stop: Shared,
    shown: Shared,
    pending: Arc<AtomicBool>,
}

impl Completion {
    fn finish(self, visible: bool) {
        self.pending.store(false, Ordering::Release);
        if visible && !self.stop.signaled(0) {
            self.shown.set();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    fn key() -> String {
        super::super::name(&[uuid::Uuid::new_v4().to_string().as_ref()])
    }

    fn first(name: &str) -> Primary {
        let Ok(Launch::Start(Some(primary))) = claim(name, 50) else {
            panic!("first launch should own events");
        };
        primary
    }

    #[test]
    fn second_launch_waits_for_a_real_reveal_and_the_same_name_works_after_shutdown() {
        let name = key();
        let primary = first(&name);
        let (send, receive) = mpsc::channel();
        let listener = primary.watch(move |done| send.send(done).is_ok()).unwrap();
        for _ in 0..2 {
            let repeat = name.clone();
            let next = thread::spawn(move || claim(&repeat, 10_000));
            let completion = receive.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(!next.is_finished());
            completion.finish(true);
            assert!(matches!(next.join().unwrap(), Ok(Launch::Forwarded)));
        }
        drop(listener);
        drop(first(&name));
    }

    #[test]
    fn startup_retains_the_request_and_never_acknowledges_a_failed_reveal() {
        let name = key();
        let primary = first(&name);
        assert!(claim(&name, 0).is_err());
        let (send, receive) = mpsc::channel();
        let listener = primary.watch(move |done| send.send(done).is_ok()).unwrap();
        let pending = receive.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!pending.shown.signaled(0));
        let ack = pending.shown.clone();
        pending.finish(false);
        assert!(!ack.signaled(0));
        assert!(claim(&name, 0).is_err());
        let late = receive.recv_timeout(Duration::from_secs(5)).unwrap();
        listener.stop();
        late.finish(true);
        assert!(!ack.signaled(0));
        drop(listener);
    }

    #[test]
    fn independent_launch_scopes_do_not_signal_each_other() {
        let one = key();
        let a = first(&one);
        let b = first(&key());
        assert!(claim(&one, 0).is_err());
        assert!(a.request.signaled(0));
        assert!(!b.request.signaled(0));
        assert!(!b.shown.signaled(0));
    }
}
