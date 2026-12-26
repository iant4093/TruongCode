//! Foreground interruption for CLI turns, MCP login and interactive editors.
use std::io;

#[cfg(not(windows))]
pub(crate) async fn wait() -> io::Result<()> {
    tokio::signal::ctrl_c().await
}

#[cfg(windows)]
pub(crate) fn watch_ctrl_c() -> io::Result<tokio::signal::windows::CtrlC> {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

    // A launcher using CREATE_NEW_PROCESS_GROUP leaves Ctrl+C disabled.
    // Adding a callback doesn't clear that inheritable flag. Install Tokio's
    // handler first so there is never a window with just the default exit.
    let listener = tokio::signal::windows::ctrl_c()?;
    // SAFETY: a null routine with FALSE restores Ctrl+C for this process.
    // It neither removes an installed callback nor signals the parent.
    if unsafe { SetConsoleCtrlHandler(None, 0) } == 0 {
        // Detached runs may have no console. Keep any usable listeners.
        tracing::debug!(error = %io::Error::last_os_error(), "could not enable console Ctrl+C");
    }
    Ok(listener)
}

#[cfg(windows)]
pub(crate) async fn wait() -> io::Result<()> {
    use tokio::signal::windows::ctrl_break;
    let received = match (watch_ctrl_c(), ctrl_break()) {
        (Ok(mut interrupt), Ok(mut stop)) => tokio::select! {
            event = interrupt.recv() => event,
            event = stop.recv() => event,
        },
        (Ok(mut interrupt), Err(_)) => interrupt.recv().await,
        (Err(_), Ok(mut stop)) => stop.recv().await,
        (Err(error), Err(_)) => return Err(error),
    };
    received.ok_or_else(|| io::Error::other("console interrupt listener closed"))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::{process::Command, time::timeout};
    use windows_sys::Win32::System::{
        Console::{
            GenerateConsoleCtrlEvent, GetConsoleProcessList, SetConsoleCtrlHandler, CTRL_C_EVENT,
        },
        Threading::CREATE_NEW_CONSOLE,
    };

    #[tokio::test]
    async fn inherited_ignore_is_cleared_in_a_private_console() {
        const PROBE: &str = "TRUONGCODE_PRIVATE_INTERRUPT_TEST";
        if std::env::var_os(PROBE).is_none() {
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .creation_flags(CREATE_NEW_CONSOLE)
                .args([
                    "--exact",
                    "runtime::interrupt::tests::inherited_ignore_is_cleared_in_a_private_console",
                    "--nocapture",
                ])
                .env(PROBE, "1")
                .kill_on_drop(true);
            let output = timeout(Duration::from_secs(25), child.output())
                .await
                .unwrap()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
            return;
        }

        // Ctrl+C cannot target one process group. Exercise only this private
        // test console, with no other processes attached to it.
        let mut pids = [0_u32; 2];
        // SAFETY: the buffer holds two writable DWORDs.
        assert_eq!(unsafe { GetConsoleProcessList(pids.as_mut_ptr(), 2) }, 1);
        assert_eq!(pids[0], std::process::id());
        // SAFETY: simulate an inherited ignore setting in this subprocess.
        assert_ne!(unsafe { SetConsoleCtrlHandler(None, 1) }, 0);
        let mut waiting = std::pin::pin!(wait());
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        // SAFETY: this private console contains only the running test.
        assert_ne!(unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) }, 0);
        timeout(Duration::from_secs(10), waiting)
            .await
            .unwrap()
            .unwrap();
    }
}
