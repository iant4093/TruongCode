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

pub(super) fn private_input() -> io::Result<(File, File)> {
    use std::os::windows::io::AsHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK, FILE_TYPE_PIPE};

    // Only a real attached console can provide a private password prompt.
    // A pseudo-terminal pipe must not redirect the prompt away from CONIN$.
    for output in [io::stdout().as_raw_handle(), io::stderr().as_raw_handle()] {
        let mut mode = 0;
        // SAFETY: borrow a standard handle and write the result to a local.
        if unsafe { GetConsoleMode(output, &mut mode) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let console = Keyboard::open()?;
    let source = File::from(io::stdin().as_handle().try_clone_to_owned()?);
    // SAFETY: source owns this duplicate until the redirected read finishes.
    match unsafe { GetFileType(source.as_raw_handle()) } {
        FILE_TYPE_PIPE | FILE_TYPE_DISK => Ok((console, source)),
        _ => Err(io::Error::other("not a backup file or pipe")),
    }
}

pub(super) fn read_chunk(
    source: &mut File,
    bytes: &mut [u8],
    wait: std::time::Duration,
) -> io::Result<usize> {
    use std::io::Read;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::{
        Storage::FileSystem::{GetFileType, FILE_TYPE_DISK},
        System::Pipes::PeekNamedPipe,
    };

    let handle = source.as_raw_handle();
    // SAFETY: this function holds the file open while inspecting its handle.
    if unsafe { GetFileType(handle) } == FILE_TYPE_DISK {
        return source.read(bytes);
    }
    let deadline = Instant::now() + wait;
    loop {
        let mut available = 0;
        // SAFETY: we are the sole reader. Query only the number of bytes ready
        // on this pipe. No buffer or other output pointers are supplied.
        let ok = unsafe {
            PeekNamedPipe(
                handle,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut available,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::BrokenPipe {
                Ok(0)
            } else {
                Err(error)
            };
        }
        if available != 0 {
            let length = bytes.len().min(available as usize);
            return source.read(&mut bytes[..length]);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}
