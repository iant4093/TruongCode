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

use super::Activity;

thread_local! {
    static HOLD: RefCell<Option<platform::Guard>> = const { RefCell::new(None) };
}

const REASON: &str = "TruongCode is running a local agent";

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
            *hold = platform::acquire();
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

    pub(super) fn acquire() -> Option<Guard> {
        let options = NSActivityOptions::UserInitiated;
        let info = NSProcessInfo::processInfo();
        Some(Guard(info.beginActivityWithOptions_reason(
            options,
            &NSString::from_str(super::REASON),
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
                PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
            },
            SystemServices::POWER_REQUEST_CONTEXT_VERSION,
            Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
        },
    };

    pub(super) struct Guard(OwnedHandle);

    pub(super) fn acquire() -> Option<Guard> {
        let mut text: Vec<_> = super::REASON.encode_utf16().chain([0]).collect();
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
        // SAFETY: handle remains live, and this request covers the system
        // only. Never assert PowerRequestDisplayRequired or away mode.
        if unsafe { PowerSetRequest(handle.as_raw_handle(), PowerRequestSystemRequired) } == 0 {
            return None;
        }
        Some(Guard(handle))
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: clear the successful set before OwnedHandle closes it.
            unsafe { PowerClearRequest(self.0.as_raw_handle(), PowerRequestSystemRequired) };
        }
    }
}
