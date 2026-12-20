//! Opening help is always offline. Only an explicit action inside that
//! overlay can launch the fixed project README in the system browser.
use std::{
    io,
    path::PathBuf,
    process::{Command, Stdio},
};

pub(super) const README: &str = "https://github.com/iant4093/TruongCode#readme";

#[cfg(windows)]
fn launcher() -> io::Result<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
    let mut buffer = [0u16; 32_768];
    // SAFETY: output points to a buffer of the stated size in UTF-16 units.
    let count = unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if count == 0 || count >= buffer.len() {
        return Err(io::Error::other("Windows directory unavailable"));
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..count])).join("explorer.exe"))
}

#[cfg(not(windows))]
fn launcher() -> io::Result<PathBuf> {
    Ok(if cfg!(target_os = "macos") {
        "/usr/bin/open".into()
    } else {
        "/usr/bin/xdg-open".into()
    })
}

fn browser() -> io::Result<Command> {
    let path = launcher()?;
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("No launcher directory"))?;
    let mut command = Command::new(&path);
    command
        .current_dir(directory)
        .env_clear()
        .arg(README)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    command.env("SystemRoot", directory);
    #[cfg(not(windows))]
    command.env("PATH", "/usr/bin:/bin");
    // No workspace binaries, shell strings, user-supplied links, or provider keys.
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

pub(super) fn open() -> io::Result<()> {
    let mut process = tokio::process::Command::from(browser()?).spawn()?;
    tokio::spawn(async move {
        let _ = process.wait().await;
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_command_is_fixed_and_separate_from_the_workspace() {
        let command = browser().unwrap();
        let path = std::path::Path::new(command.get_program());
        assert!(path.is_absolute());
        assert_eq!(path.parent(), command.get_current_dir());
        assert_eq!(command.get_args().collect::<Vec<_>>(), [README]);
        for (key, _) in command.get_envs() {
            assert!(!key.to_string_lossy().to_uppercase().contains("KEY"));
        }
    }
}
