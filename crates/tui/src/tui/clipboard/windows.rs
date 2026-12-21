//! Native Unicode text copy for local Windows console sessions. No shell
//! command, temporary file or clipboard read is involved.
use std::io;
use zeroize::Zeroizing;

fn unicode_text(text: &str) -> io::Result<Zeroizing<Vec<u16>>> {
    if text.is_empty() || text.len() > super::MAX_BYTES || text.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid clipboard text",
        ));
    }
    // CF_UNICODETEXT uses CRLF and one trailing NUL. Keep an existing
    // CRLF as one newline. Never append a newline to the last line.
    let mut data = Zeroizing::new(Vec::with_capacity(text.len() * 2 + 1));
    let mut cr = false;
    for unit in text.encode_utf16() {
        if unit == 13 || (unit == 10 && !cr) {
            data.extend_from_slice(&[13, 10]);
        } else if unit != 10 {
            data.push(unit);
        }
        cr = unit == 13;
    }
    data.push(0);
    Ok(data)
}

fn open_with_retry(
    mut attempt: impl FnMut() -> io::Result<()>,
    mut pause: impl FnMut(),
) -> io::Result<()> {
    for _ in 0..5 {
        if attempt().is_ok() {
            return Ok(());
        }
        pause();
    }
    attempt()
}

/// False means no window is available, for example in an external PTY.
/// A failure after accessing the clipboard is never replayed via OSC 52.
#[cfg(windows)]
pub(super) async fn copy(text: &str) -> io::Result<bool> {
    let data = unicode_text(text)?;
    tokio::task::spawn_blocking(move || native::copy(&data))
        .await
        .map_err(io::Error::other)?
}

#[cfg(windows)]
mod native {
    use super::{io, open_with_retry};
    use std::{mem, ptr, thread, time::Duration};
    use windows_sys::Win32::{
        Foundation::{GetLastError, GlobalFree, HGLOBAL, NO_ERROR},
        System::{
            Console::GetConsoleWindow,
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        },
    };

    const CF_UNICODETEXT: u32 = 13;

    struct Block(HGLOBAL);

    impl Block {
        fn new(data: &[u16]) -> io::Result<Self> {
            // SAFETY: data has already been bounded and terminated. Allocate
            // movable global memory in bytes, not in UTF-16 code units.
            let raw = unsafe { GlobalAlloc(GMEM_MOVEABLE, mem::size_of_val(data)) };
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let block = Block(raw);
            // SAFETY: block owns a live movable allocation.
            let dest = unsafe { GlobalLock(block.0) };
            if dest.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the two nonoverlapping buffers have the same size.
            // This is the only lock on an unpublished allocation.
            unsafe {
                ptr::copy_nonoverlapping(data.as_ptr(), dest.cast::<u16>(), data.len());
                if GlobalUnlock(block.0) != 0 {
                    return Err(io::Error::other("Clipboard data is still locked"));
                }
                let error = GetLastError();
                if error != NO_ERROR {
                    return Err(io::Error::from_raw_os_error(error as i32));
                }
            }
            Ok(block)
        }
    }

    impl Drop for Block {
        fn drop(&mut self) {
            // SAFETY: the guard is disarmed only after SetClipboardData
            // takes ownership. On every earlier return this is still ours.
            unsafe {
                GlobalFree(self.0);
            }
        }
    }

    struct Clipboard;

    impl Drop for Clipboard {
        fn drop(&mut self) {
            // SAFETY: created only for a successful OpenClipboard on this thread.
            unsafe {
                CloseClipboard();
            }
        }
    }

    pub(super) fn copy(data: &[u16]) -> io::Result<bool> {
        // SAFETY: GetConsoleWindow takes no arguments. A null owner is
        // unsuitable for EmptyClipboard followed by SetClipboardData.
        let owner = unsafe { GetConsoleWindow() };
        if owner.is_null() {
            return Ok(false);
        }
        // Do all allocation before opening or emptying the clipboard.
        let block = Block::new(data)?;
        open_with_retry(
            || {
                // SAFETY: owner belongs to the calling console. No handle
                // crosses a thread or an async suspension.
                if unsafe { OpenClipboard(owner) } == 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            },
            || thread::sleep(Duration::from_millis(8)),
        )?;
        let _open = Clipboard;
        // SAFETY: the clipboard is open on this thread. The unlocked
        // memory holds a terminated Unicode string in the requested format.
        if unsafe { EmptyClipboard() } == 0
            || unsafe { SetClipboardData(CF_UNICODETEXT, block.0) }.is_null()
        {
            return Err(io::Error::last_os_error());
        }
        mem::forget(block);
        Ok(true)
    }

    #[test]
    fn allocated_clipboard_block_preserves_utf16_and_its_terminator() {
        use windows_sys::Win32::System::Memory::GlobalSize;
        let data = super::unicode_text("λ😀\nlast").unwrap();
        let block = Block::new(&data).unwrap();
        // SAFETY: this test inspects only its own unpublished allocation.
        // The buffer is locked for the read and released before block drops.
        unsafe {
            assert!(GlobalSize(block.0) >= mem::size_of_val(data.as_slice()));
            let bytes = GlobalLock(block.0);
            assert!(!bytes.is_null());
            let actual = std::slice::from_raw_parts(bytes.cast::<u16>(), data.len()).to_vec();
            GlobalUnlock(block.0);
            assert_eq!(actual.as_slice(), data.as_slice());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_copy_preserves_tabs_pairs_and_line_endings_without_a_trailing_line() {
        let data = unicode_text("a\r\nb\n\rλ\t😀\nfinal").unwrap();
        let expected: Vec<_> = "a\r\nb\r\n\r\nλ\t😀\r\nfinal\0".encode_utf16().collect();
        assert_eq!(data.as_slice(), expected.as_slice());
        assert_eq!(unicode_text("\n").unwrap().as_slice(), [13, 10, 0]);
    }

    #[test]
    fn invalid_text_is_refused_before_accessing_the_clipboard() {
        for text in [
            "",
            "partial\0hidden",
            &"x".repeat(super::super::MAX_BYTES + 1),
        ] {
            assert_eq!(
                unicode_text(text).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        assert_eq!(
            unicode_text(&"\n".repeat(super::super::MAX_BYTES))
                .unwrap()
                .len(),
            2 * super::super::MAX_BYTES + 1
        );
    }

    #[test]
    fn clipboard_contention_is_bounded_and_stops_at_the_first_success() {
        for succeeds in [Some(1), Some(4), Some(6), None] {
            let (mut calls, mut delays) = (0, 0);
            let result = open_with_retry(
                || {
                    calls += 1;
                    if Some(calls) == succeeds {
                        Ok(())
                    } else {
                        Err(io::Error::other("busy"))
                    }
                },
                || delays += 1,
            );
            assert_eq!(result.is_ok(), succeeds.is_some());
            assert_eq!(calls, succeeds.unwrap_or(6));
            assert_eq!(delays, calls - 1);
        }
    }
}
