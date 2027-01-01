//! Keep system sleep separate from screen sleep. Both acquisition and drop
//! run on the desktop thread, including the Foundation activity token which
//! must never be moved to a runtime worker.
use std::{
    cell::RefCell,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use super::{Activity, ScreenHold};
use uuid::Uuid;

#[derive(Clone, Copy)]
enum Scope {
    Agent,
    Pairing,
}

impl Scope {
    fn reason(self) -> &'static str {
        match self {
            Self::Agent => "TruongCode is running a local agent",
            Self::Pairing => "TruongCode is keeping the display on for remote control",
        }
    }
}

thread_local! {
    static HOLD: RefCell<Option<platform::Guard>> = const { RefCell::new(None) };
    static SCREENS: RefCell<std::collections::HashMap<Uuid, platform::Guard>> =
        RefCell::new(std::collections::HashMap::new());
}

/// Concurrent requests can overlap during a server restart. A delayed
/// release must only retire its own native token.
pub(super) async fn request_screen<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Option<ScreenHold> {
    let (send, receive) = tokio::sync::oneshot::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        if send.is_closed() {
            return;
        }
        let Some(guard) = platform::acquire(Scope::Pairing) else {
            return;
        };
        let id = Uuid::new_v4();
        SCREENS.with(|screens| {
            screens.borrow_mut().insert(id, guard);
        });
        // On cancellation even the undelivered hold is dropped. Do this
        // outside the borrow as the main thread can run a release inline.
        let _ = send.send(ScreenHold::new(move || {
            let _ = handle.run_on_main_thread(move || {
                SCREENS.with(|screens| {
                    screens.borrow_mut().remove(&id);
                });
            });
        }));
    })
    .ok()?;
    receive.await.ok()
}

pub(super) fn controller<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> Activity {
    let desired = Arc::new(AtomicBool::new(false));
    Activity::new(move |enabled| {
        desired.store(enabled, Ordering::Release);
        let current = desired.clone();
        // A UI-thread shutdown can overtake a previously queued acquisition.
        // Apply the latest intent, not the value when this callback was queued.
        if app
            .run_on_main_thread(move || apply(current.load(Ordering::Acquire)))
            .is_err()
        {
            tracing::debug!("could not update the desktop idle sleep request");
        }
    })
}

fn apply(needed: bool) {
    HOLD.with(|cell| {
        let mut hold = cell.borrow_mut();
        if !needed {
            hold.take();
        } else if hold.is_none() {
            *hold = platform::acquire(Scope::Agent);
            if hold.is_none() {
                tracing::debug!("desktop idle sleep request unavailable");
            }
        }
    });
}

#[cfg(target_os = "macos")]
mod platform {
    use objc2::{rc::Retained, runtime::ProtocolObject};
    use objc2_foundation::{NSActivityOptions, NSObjectProtocol, NSProcessInfo, NSString};

    pub(super) struct Guard(Retained<ProtocolObject<dyn NSObjectProtocol>>);

    pub(super) fn acquire(scope: super::Scope) -> Option<Guard> {
        let options = match scope {
            super::Scope::Agent => NSActivityOptions::UserInitiated,
            super::Scope::Pairing => {
                NSActivityOptions::IdleDisplaySleepDisabled
                    | NSActivityOptions::IdleSystemSleepDisabled
            }
        };
        let info = NSProcessInfo::processInfo();
        Some(Guard(info.beginActivityWithOptions_reason(
            options,
            &NSString::from_str(scope.reason()),
        )))
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: the only constructor retains the unique token from
            // beginActivityWithOptions:reason: until this single matching end.
            unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{
            Power::{
                PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired,
                PowerRequestSystemRequired, PowerSetRequest,
            },
            SystemServices::POWER_REQUEST_CONTEXT_VERSION,
            Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
        },
    };

    pub(super) struct Guard {
        handle: OwnedHandle,
        display: bool,
    }

    pub(super) fn acquire(scope: super::Scope) -> Option<Guard> {
        let mut text: Vec<_> = scope.reason().encode_utf16().chain([0]).collect();
        let reason = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: text.as_mut_ptr(),
            },
        };
        // SAFETY: the selected union arm points at a live NUL-terminated
        // string for the call. Windows copies the reason into the request.
        let raw = unsafe { PowerCreateRequest(&reason) };
        if raw == INVALID_HANDLE_VALUE || raw.is_null() {
            return None;
        }
        // SAFETY: this fresh, successful PowerCreateRequest handle is owned
        // by this guard and closed exactly once, including on set failure.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        // SAFETY: the handle remains live. A display request must also
        // assert SystemRequired. An ordinary turn only asserts the latter.
        if unsafe { PowerSetRequest(handle.as_raw_handle(), PowerRequestSystemRequired) } == 0 {
            return None;
        }
        let mut guard = Guard {
            handle,
            display: false,
        };
        if matches!(scope, super::Scope::Pairing) {
            // SAFETY: guard owns the live request. On failure its Drop
            // releases the successful system request before closing.
            if unsafe { PowerSetRequest(guard.handle.as_raw_handle(), PowerRequestDisplayRequired) }
                == 0
            {
                return None;
            }
            guard.display = true;
        }
        Some(guard)
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: clear each successful request exactly once on its
            // original handle before OwnedHandle closes it.
            unsafe {
                if self.display {
                    PowerClearRequest(self.handle.as_raw_handle(), PowerRequestDisplayRequired);
                }
                PowerClearRequest(self.handle.as_raw_handle(), PowerRequestSystemRequired);
            }
        }
    }
}
