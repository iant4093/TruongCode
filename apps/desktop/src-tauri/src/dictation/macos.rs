//! The Objective-C side runs only on the main queue. Route callbacks by a
//! number, never a borrowed or leaked Rust allocation. Reject callbacks from
//! an earlier permission prompt or a recognizer still unwinding after cancel.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use async_trait::async_trait;
use tokio::sync::mpsc;

use super::{Device, Signal, Target, BUSY, MAX_TEXT_BYTES, NOTHING, UNAVAILABLE};

static NEXT: AtomicU64 = AtomicU64::new(1);
static ROUTE: Mutex<Option<(u64, mpsc::Sender<Signal>)>> = Mutex::new(None);

unsafe extern "C" {
    fn tc_voice_begin(token: u64, callback: unsafe extern "C" fn(u64, i32, *const u8, usize));
    fn tc_voice_end(token: u64, finish: bool);
}

pub(super) struct Recorder {
    token: u64,
    events: mpsc::Receiver<Signal>,
}

unsafe extern "C" fn receive(token: u64, code: i32, bytes: *const u8, len: usize) {
    let Ok(route) = ROUTE.lock() else {
        return;
    };
    let Some((_, events)) = route.as_ref().filter(|(id, _)| *id == token) else {
        return;
    };
    let event = match code {
        1 => Ok(None),
        2 if !bytes.is_null() && len > 0 && len <= MAX_TEXT_BYTES => {
            // SAFETY: tc_voice_begin passes an immutable NSData buffer for
            // this call only. Its exact byte length has been checked above.
            let slice = unsafe { std::slice::from_raw_parts(bytes, len) };
            std::str::from_utf8(slice).map(|s| Some(s.to_owned())).map_err(|_| NOTHING)
        }
        2 | 6 => Err(NOTHING),
        4 => Err("Allow Microphone and Speech Recognition for TruongCode in System Settings → Privacy & Security."),
        5 => Err("Check the Mac's input device and microphone settings."),
        7 => Err("Open the installed TruongCode app to use dictation."),
        _ => Err(UNAVAILABLE),
    };
    let _ = events.try_send(event);
}

impl Recorder {
    fn register() -> Result<Self, &'static str> {
        let mut route = ROUTE.lock().map_err(|_| UNAVAILABLE)?;
        if route.is_some() {
            return Err(BUSY);
        }
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        let (sender, events) = mpsc::channel(2);
        *route = Some((token, sender));
        Ok(Self { token, events })
    }
}

pub(super) fn open(_target: &Target) -> Result<Recorder, &'static str> {
    let device = Recorder::register()?;
    // SAFETY: The callback is static. Tokens carry no borrowed pointers.
    unsafe {
        tc_voice_begin(device.token, receive);
    }
    Ok(device)
}

#[async_trait]
impl Device for Recorder {
    async fn read(&mut self) -> Signal {
        self.events.recv().await.ok_or(UNAVAILABLE)?
    }

    async fn finish(&mut self) -> Result<(), &'static str> {
        // SAFETY: The native side validates the active token on its queue.
        unsafe {
            tc_voice_end(self.token, true);
        }
        Ok(())
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if let Ok(mut route) = ROUTE.lock() {
            if route.as_ref().is_some_and(|(id, _)| *id == self.token) {
                *route = None;
            }
        }
        // SAFETY: Cancellation is idempotent and carries only the token.
        unsafe {
            tc_voice_end(self.token, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn apple_bridge_copies_utf8_ignores_retired_routes_and_rejects_oversize_audio_text() {
        // Register only a receiver. Never request permissions or start audio.
        let first = Recorder::register().unwrap();
        assert!(Recorder::register().is_err());
        let old = first.token;
        drop(first);
        let mut active = Recorder::register().unwrap();
        let mut bytes = "đường thử 🎙".as_bytes().to_vec();
        // SAFETY: These buffers remain initialized for each callback.
        unsafe {
            receive(old, 4, std::ptr::null(), 0);
            receive(active.token, 1, std::ptr::null(), 0);
            receive(active.token, 2, bytes.as_ptr(), bytes.len());
        }
        bytes.fill(0);
        assert_eq!(active.read().await, Ok(None));
        assert_eq!(active.read().await, Ok(Some("đường thử 🎙".to_string())));
        let large = vec![b'x'; MAX_TEXT_BYTES + 1];
        // SAFETY: Both slices are valid until the calls return.
        unsafe {
            receive(active.token, 2, large.as_ptr(), large.len());
            receive(active.token, 2, [0xff].as_ptr(), 1);
        }
        assert!(active.read().await.is_err());
        assert!(active.read().await.is_err());
    }
}
