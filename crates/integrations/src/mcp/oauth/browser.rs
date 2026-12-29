//! Pass the complete authorization address as one argument to a trusted
//! system launcher. In particular, Windows must never interpret query
//! parameters as a console command.

use super::{validate_browser_url, OAuthError};
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn unavailable() -> OAuthError {
    OAuthError::browser("Could not open the system browser for OAuth sign-in.")
}

#[cfg(windows)]
fn launcher() -> Result<PathBuf, OAuthError> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;

    let mut buffer = [0u16; 32768];
    // SAFETY: the mutable buffer contains the advertised number of UTF-16 units.
    let length =
        unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err(unavailable());
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..length])).join("explorer.exe"))
}

fn command(raw: &str) -> Result<Command, OAuthError> {
    let target = validate_browser_url(raw)?;
    #[cfg(windows)]
    let path = launcher()?;
    #[cfg(not(windows))]
    let path = PathBuf::from(if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "/usr/bin/xdg-open"
    });
    let directory = path.parent().ok_or_else(unavailable)?;
    let mut command = Command::new(&path);
    command
        .current_dir(directory)
        .arg(target.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        command
            .creation_flags(CREATE_NO_WINDOW)
            .env("SystemRoot", directory);
    }
    #[cfg(not(windows))]
    command.env("PATH", "/usr/bin:/bin");
    for name in [
        "HOME",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "XAUTHORITY",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    Ok(command)
}

pub(super) fn open(raw: &str) -> Result<(), OAuthError> {
    let mut child = command(raw)?.spawn().map_err(|_| unavailable())?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn system_browser_keeps_authorization_parameters_together_without_a_shell() {
        let raw = "https://login.example.invalid/authorize?client_id=desktop&scope=local%20tools&redirect_uri=http%3A%2F%2F127.0.0.1%3A9012%2Fcallback&state=abc_7";
        let plan = command(raw).unwrap();
        let path = Path::new(plan.get_program());
        assert!(path.is_absolute());
        assert_eq!(plan.get_current_dir(), path.parent());
        #[cfg(windows)]
        {
            assert!(path.ends_with("explorer.exe"));
            assert!(path.is_file());
            assert!(plan
                .get_envs()
                .any(|(key, value)| key == "SystemRoot" && value.map(Path::new) == path.parent()));
        }
        #[cfg(target_os = "macos")]
        assert_eq!(path, Path::new("/usr/bin/open"));
        #[cfg(not(any(windows, target_os = "macos")))]
        assert_eq!(path, Path::new("/usr/bin/xdg-open"));
        assert_eq!(plan.get_args().collect::<Vec<_>>(), [raw]);
        assert!(!plan.get_envs().any(|(key, value)| value.is_some()
            && (key.to_string_lossy().ends_with("_API_KEY")
                || key == "OPENCODE_RS_DB"
                || key == "BROWSER")));
    }

    #[test]
    fn system_browser_allows_loopback_and_refuses_invalid_addresses_before_launch() {
        let local = "http://127.0.0.1:8123/login?screen=consent&lang=en";
        assert_eq!(
            command(local).unwrap().get_args().collect::<Vec<_>>(),
            [local]
        );
        for url in [
            "file:///sample",
            "http://example.invalid/sign-in",
            "https://user@example.invalid/sensitive",
            "unsupported",
        ] {
            let error = command(url).unwrap_err();
            assert!(!error.message().contains("sensitive"));
        }
    }
}
