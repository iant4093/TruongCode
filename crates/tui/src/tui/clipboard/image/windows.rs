//! Read the current Windows clipboard on one thread. No shell or PowerShell.
//! Release the clipboard and its globally locked allocation before decoding.
use super::{
    Result, Source, EMPTY, INVALID, MAX_BITMAP, MAX_MESSAGE_IMAGE_BYTES, TOO_LARGE, UNAVAILABLE,
};
use windows_sys::Win32::{
    Foundation::HGLOBAL,
    System::{
        DataExchange::{
            CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
            RegisterClipboardFormatW,
        },
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
    },
};

// Standard clipboard format identifiers, defined by WinUser.h.
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

struct Open;
impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: created only after this thread successfully opened it.
        unsafe {
            CloseClipboard();
        }
    }
}

struct Lock(HGLOBAL);
impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: balances exactly one successful GlobalLock in copy().
        unsafe {
            GlobalUnlock(self.0);
        }
    }
}

impl Open {
    fn copy(&self, format: u32, cap: usize) -> Result<Vec<u8>> {
        // SAFETY: the clipboard remains open throughout this method. Only
        // HGLOBAL-backed PNG, DIB or Unicode text is requested. Windows owns
        // the returned handle, which must not be freed by the reader.
        let handle = unsafe { GetClipboardData(format) };
        if handle.is_null() {
            return Err(EMPTY);
        }
        // SAFETY: the handle is valid until CloseClipboard.
        let len = unsafe { GlobalSize(handle) };
        if len == 0 {
            return Err(INVALID);
        }
        if len > cap {
            return Err(if format == CF_UNICODETEXT {
                super::LARGE_TEXT
            } else {
                TOO_LARGE
            });
        }
        // SAFETY: same live HGLOBAL; never dereference a failed lock.
        let ptr = unsafe { GlobalLock(handle) };
        if ptr.is_null() {
            return Err(UNAVAILABLE);
        }
        let _locked = Lock(handle);
        // SAFETY: GlobalSize bounds this contiguous allocation and the
        // capped length fits isize. The lock covers the entire byte copy.
        Ok(unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), len) }.to_vec())
    }
}

pub(super) fn read(allow_text: bool) -> Result<Source> {
    // SAFETY: a null HWND associates the open clipboard with this thread.
    // We never empty or mutate it, and the guard closes it on every return.
    if unsafe { OpenClipboard(std::ptr::null_mut()) } == 0 {
        return Err(UNAVAILABLE);
    }
    let clipboard = Open;
    // SAFETY: query only whether this standard format is present.
    if allow_text && unsafe { IsClipboardFormatAvailable(CF_HDROP) } != 0 {
        return Err(super::FILES);
    }
    // SAFETY: w! provides a static, null-terminated UTF-16 string.
    let png = unsafe { RegisterClipboardFormatW(windows_sys::core::w!("PNG")) };
    for format in [png, CF_DIBV5, CF_DIB] {
        // SAFETY: only querying a nonzero Windows clipboard format number.
        if format != 0 && unsafe { IsClipboardFormatAvailable(format) } != 0 {
            return if format == png {
                clipboard
                    .copy(format, MAX_MESSAGE_IMAGE_BYTES)
                    .map(Source::Png)
            } else {
                clipboard.copy(format, MAX_BITMAP).map(Source::Dib)
            };
        }
    }
    if allow_text {
        // SAFETY: query only whether a standard text format is available.
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) } == 0 {
            return Err(super::NO_PASTE);
        }
        return super::utf16(clipboard.copy(CF_UNICODETEXT, super::UTF16_LIMIT)?);
    }
    Err(EMPTY)
}
