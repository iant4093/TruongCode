//! A terminal has one window title, even while the async host moves across
//! runtime threads. Keep the original on the terminal's own title stack on
//! Unix. On Windows, use the console API without printing its original title.
use crate::tui::state::AppState;
use std::{io, sync::Mutex};

fn label(state: &AppState) -> Option<&'static str> {
    if !state.view.terminal_title {
        return None;
    }
    Some(
        if state.pending_permission.is_some()
            || state.pending_question.is_some()
            || state.pending_secret.is_some()
        {
            "TruongCode - Waiting for input"
        } else if state.cancelling {
            "TruongCode - Stopping"
        } else if state.busy || state.user_shell.running() {
            "TruongCode - Running"
        } else {
            "TruongCode"
        },
    )
}

#[derive(Default)]
struct Title {
    current: Option<&'static str>,
    #[cfg(windows)]
    original: Vec<u16>,
}

static TITLE: Mutex<Title> = Mutex::new(Title {
    current: None,
    #[cfg(windows)]
    original: Vec::new(),
});

pub(in crate::tui) fn update(state: &AppState) -> io::Result<()> {
    change(label(state))
}

pub(super) fn restore() {
    // Best effort when invoked by the panic hook. Do not block if the
    // failing thread already owns the title.
    let _ = change(None);
}

fn change(desired: Option<&'static str>) -> io::Result<()> {
    let mut title = TITLE
        .try_lock()
        .map_err(|_| io::Error::other("Terminal title is busy"))?;
    if title.current == desired {
        return Ok(());
    }
    #[cfg(windows)]
    {
        title.set(desired)
    }
    #[cfg(not(windows))]
    title.write(&mut io::stdout().lock(), desired)
}

#[cfg(not(windows))]
impl Title {
    fn write(
        &mut self,
        output: &mut impl io::Write,
        desired: Option<&'static str>,
    ) -> io::Result<()> {
        if self.current == desired {
            return Ok(());
        }
        if let Some(label) = desired {
            if self.current.is_none() {
                output.write_all(b"\x1b[22;2t")?;
                // If writing the new label fails, the cleanup path still pops.
                self.current = Some("");
            }
            write!(output, "\x1b]2;{label}\x07")?;
        } else {
            // Clear the application label first for terminals without a stack.
            output.write_all(b"\x1b]2;\x07\x1b[23;2t")?;
        }
        self.current = desired;
        output.flush()
    }
}

#[cfg(windows)]
impl Title {
    fn set(&mut self, desired: Option<&'static str>) -> io::Result<()> {
        use windows_sys::Win32::{
            Foundation::{GetLastError, SetLastError},
            System::Console::{GetConsoleTitleW, SetConsoleTitleW},
        };
        if self.current.is_none() {
            let mut buffer = vec![0u16; 32_768];
            // SAFETY: writable UTF-16 buffer with exactly the stated capacity.
            // Clearing the thread-local last error distinguishes an empty
            // title from an API failure before replacing the existing title.
            let (count, error) = unsafe {
                SetLastError(0);
                let count = GetConsoleTitleW(buffer.as_mut_ptr(), buffer.len() as u32);
                (count as usize, GetLastError())
            };
            if count == 0 && error != 0 {
                return Err(io::Error::from_raw_os_error(error as i32));
            }
            if count >= buffer.len() {
                return Err(io::Error::other("Terminal title is too long"));
            }
            buffer.truncate(count);
            buffer.push(0);
            self.original = buffer;
        }
        let next = desired.map(|s| s.encode_utf16().chain([0]).collect::<Vec<_>>());
        let title = next.as_deref().unwrap_or(&self.original);
        // SAFETY: the slice is a NUL-terminated UTF-16 string kept alive for
        // this synchronous call. The original never reaches a VT sequence.
        if unsafe { SetConsoleTitleW(title.as_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        self.current = desired;
        if desired.is_none() {
            self.original.clear();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::permission::{PermissionAction, PermissionRequest};
    use uuid::Uuid;

    #[test]
    fn titles_are_opt_in_and_exclude_names_paths_and_decision_details() {
        let mut state = AppState::new("private-project");
        state.session_title = "private\x1b]2;spoof\x07".into();
        state.composer.set_text("private prompt");
        assert_eq!(label(&state), None);
        state.view.terminal_title = true;
        assert_eq!(label(&state), Some("TruongCode"));
        state.busy = true;
        assert_eq!(label(&state), Some("TruongCode - Running"));
        state.cancelling = true;
        assert_eq!(label(&state), Some("TruongCode - Stopping"));
        state.present_permission(PermissionRequest {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            action: PermissionAction::Read,
            target: "private request".into(),
            description: None,
        });
        assert_eq!(label(&state), Some("TruongCode - Waiting for input"));
        state.view.terminal_title = false;
        assert_eq!(label(&state), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn each_title_handoff_pushes_and_pops_once_even_after_repeated_frames() {
        let mut output = Vec::new();
        let mut title = Title::default();
        for _ in 0..2 {
            title.write(&mut output, None).unwrap();
            title.write(&mut output, Some("TruongCode")).unwrap();
            title.write(&mut output, Some("TruongCode")).unwrap();
            title
                .write(&mut output, Some("TruongCode - Running"))
                .unwrap();
            title.write(&mut output, None).unwrap();
            title.write(&mut output, None).unwrap();
        }
        assert_eq!(
            output,
            b"\x1b[22;2t\x1b]2;TruongCode\x07\x1b]2;TruongCode - Running\x07\x1b]2;\x07\x1b[23;2t"
                .repeat(2)
        );
    }
}
