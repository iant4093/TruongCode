use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::{AsRawHandle, IntoRawHandle};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    System::Console::{GetConsoleMode, GetStdHandle, SetStdHandle, STD_INPUT_HANDLE},
};

pub(in crate::cli::interactive) struct Keyboard {
    saved: HANDLE,
    console: Option<File>,
}

impl Keyboard {
    pub(super) fn open() -> io::Result<File> {
        let input = OpenOptions::new()
            .read(true)
            .write(true)
            .open(r"\\.\CONIN$")?;
        let mut mode = 0;
        // SAFETY: The file owns this handle and mode is writable.
        if unsafe { GetConsoleMode(input.as_raw_handle(), &mut mode) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(input)
    }

    pub(super) fn install(input: File) -> io::Result<Self> {
        // SAFETY: Borrow the original process handle without taking ownership.
        // No keyboard reader has started when Mini switches to the console.
        let saved = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if saved == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: This guard owns the new handle until after restoring stdin.
        if unsafe { SetStdHandle(STD_INPUT_HANDLE, input.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            saved,
            console: Some(input),
        })
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        // SAFETY: Startup kept the original process handle open. If restoring
        // it fails, let process exit close the still-installed console handle.
        if unsafe { SetStdHandle(STD_INPUT_HANDLE, self.saved) } == 0 {
            if let Some(input) = self.console.take() {
                let _ = input.into_raw_handle();
            }
        }
    }
}
