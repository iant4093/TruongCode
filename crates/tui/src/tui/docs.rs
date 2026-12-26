//! The help overlay opens only the fixed README. A separate physical
//! directory review can request selection in the native file manager.
use std::{
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(super) const README: &str = "https://github.com/iant4093/TruongCode#readme";

#[cfg(windows)]
fn launcher() -> io::Result<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
    let mut buffer = [0u16; 32_768];
    // SAFETY: output points to a buffer of the stated size in UTF-16 units.
    let count =
        unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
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
    spawn(browser()?)
}

fn spawn(command: Command) -> io::Result<()> {
    let mut process = tokio::process::Command::from(command).spawn()?;
    tokio::spawn(async move {
        let _ = process.wait().await;
    });
    Ok(())
}

fn unavailable() -> io::Error {
    io::Error::other("File manager unavailable")
}

fn displayable(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 8192
        && !path.chars().any(|ch| {
            crate::reference::lines::unsafe_character(ch)
                || matches!(ch, '\u{00ad}' | '\u{2060}'..='\u{206f}' | '\u{fffd}')
        })
}

#[cfg(any(windows, test))]
fn windows_selection(path: &str) -> Option<String> {
    fn reserved(part: &str) -> bool {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
        ) || ["LPT", "COM"].into_iter().any(|p| {
            stem.strip_prefix(p)
                .is_some_and(|d| d.chars().count() == 1 && "0123456789¹²³".contains(d))
        })
    }
    let bytes = path.as_bytes();
    if !displayable(path)
        || bytes.len() <= 3
        || !bytes[0].is_ascii_alphabetic()
        || &bytes[1..3] != b":\\"
        || path.encode_utf16().count() >= 260
        || path[3..].contains([
            '/', ':', '"', '<', '>', '|', '?', '*', '%', ',', ';', '{', '}', '~',
        ])
        || path[3..].split('\\').any(|part| {
            part.is_empty()
                || part.starts_with(' ')
                || part.ends_with([' ', '.'])
                || reserved(part)
                || matches!(
                    part.rsplit_once('.')
                        .map(|(_, suffix)| suffix)
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                        .as_str(),
                    "lnk" | "url" | "scf" | "library-ms" | "search-ms"
                )
        })
    {
        return None;
    }
    // Explorer's /select, separator precedes the opening quote. No embedded
    // quotes, commas, expansion syntax or escaping final slash are possible.
    Some(format!(r#"/select,"{path}""#))
}

#[cfg(any(windows, test))]
fn local_volume(name: &[u16]) -> bool {
    let Some(end) = name.iter().position(|&c| c == 0) else {
        return false;
    };
    String::from_utf16(&name[..end]).ok().is_some_and(|s| {
        s.strip_prefix(r"\Device\HarddiskVolume")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit()))
    })
}

#[cfg(windows)]
fn pin_windows(path: &str, directory: bool, pins: &mut Vec<std::fs::File>) -> io::Result<()> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, QueryDosDeviceW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    windows_selection(path).ok_or_else(unavailable)?;
    let letter = u16::from(path.as_bytes()[0]);
    let drive = [letter, u16::from(b':'), 0];
    let root = [letter, u16::from(b':'), u16::from(b'\\'), 0];
    let mut target = [0u16; 1024];
    // SAFETY: both inputs are terminated ASCII drive names. The writable
    // buffer holds exactly the advertised number of UTF-16 units.
    let fixed = unsafe {
        QueryDosDeviceW(drive.as_ptr(), target.as_mut_ptr(), target.len() as u32) != 0
            && local_volume(&target)
            && GetDriveTypeW(root.as_ptr()) == 3 // DRIVE_FIXED
    };
    if !fixed {
        return Err(unavailable());
    }
    let mut current = PathBuf::from(&path[..3]);
    let mut parts = path[3..].split('\\').peekable();
    while let Some(part) = parts.next() {
        current.push(part);
        // Omit FILE_SHARE_DELETE to pin each checked ancestor until spawn.
        let file = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&current)?;
        let meta = file.metadata()?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || meta.is_dir() != (directory || parts.peek().is_some())
        {
            return Err(unavailable());
        }
        pins.push(file);
    }
    Ok(())
}

#[cfg(any(unix, test))]
fn unix_item(path: &str) -> bool {
    displayable(path)
        && path.starts_with('/')
        && !path[1..].split('/').any(|s| matches!(s, "" | "." | ".."))
}

#[cfg(any(target_os = "linux", test))]
fn linux_selection(path: &str) -> Option<String> {
    use std::fmt::Write;
    if !unix_item(path) {
        return None;
    }
    // gdbus parses GVariant text. Only RFC 3986 unreserved bytes and
    // separators remain literal inside this one-element URI array.
    let mut uri = String::from("['file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").ok()?;
        }
    }
    uri.push_str("']");
    Some(uri)
}

pub(super) fn can_reveal(path: &str) -> bool {
    if !super::clipboard::local_session(|name| std::env::var_os(name).is_some()) {
        return false;
    }
    #[cfg(windows)]
    return windows_selection(path).is_some();
    #[cfg(unix)]
    return cfg!(any(target_os = "macos", target_os = "linux")) && unix_item(path);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        false
    }
}

fn isolated(program: &Path, workspace: &Path) -> io::Result<Command> {
    let dir = program
        .parent()
        .filter(|_| program.is_absolute())
        .ok_or_else(unavailable)?;
    if program.starts_with(workspace) || dir.starts_with(workspace) {
        return Err(unavailable());
    }
    let mut launch = Command::new(program);
    launch
        .current_dir(dir)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(launch)
}

#[cfg(unix)]
fn system_program(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    for component in path.ancestors() {
        let meta = component.symlink_metadata()?;
        if meta.uid() != 0
            || meta.mode() & 0o022 != 0
            || meta.is_symlink()
            || (component != path && !meta.is_dir())
        {
            return Err(unavailable());
        }
    }
    Ok(())
}

#[cfg(any(target_os = "linux", all(unix, test)))]
fn private_bus(parent: &Path, uid: u32) -> io::Result<PathBuf> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let dir = parent.symlink_metadata()?;
    let socket = parent.join("bus");
    let bus = socket.symlink_metadata()?;
    if dir.uid() != uid
        || !dir.is_dir()
        || dir.mode() & 0o077 != 0
        || bus.uid() != uid
        || !bus.file_type().is_socket()
    {
        return Err(unavailable());
    }
    Ok(socket)
}

#[cfg(any(target_os = "linux", test))]
fn show_items(command: &mut Command, path: &str, socket: &Path) -> io::Result<()> {
    command
        .args(["call", "--address"])
        .arg(format!("unix:path={}", socket.display()))
        .args([
            "--timeout",
            "5",
            "--dest",
            "org.freedesktop.FileManager1",
            "--object-path",
            "/org/freedesktop/FileManager1",
            "--method",
            "org.freedesktop.FileManager1.ShowItems",
        ])
        .arg(linux_selection(path).ok_or_else(unavailable)?)
        .arg("''");
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn finder(command: &mut Command, path: &str) {
    command.arg("-R").arg(path);
}

/// Selection only. Even if a path names a bundle, never ask the OS to
/// open the item itself. Do the last identity check immediately before spawn.
pub(super) fn reveal(
    path: &str,
    workspace: &Path,
    id: super::workspace::DirectoryId,
) -> io::Result<()> {
    if !super::clipboard::reviewed_terminal(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        std::env::var_os("TERM").as_deref(),
    ) || !can_reveal(path)
        || !Path::new(path).starts_with(workspace)
    {
        return Err(unavailable());
    }
    #[cfg(windows)]
    let mut pins = Vec::new();
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let program = launcher()?;
        let system = program.parent().ok_or_else(unavailable)?;
        if Path::new(&program.to_string_lossy().to_lowercase())
            .starts_with(workspace.to_string_lossy().to_lowercase())
        {
            return Err(unavailable());
        }
        pin_windows(program.to_str().ok_or_else(unavailable)?, false, &mut pins)?;
        pin_windows(path, true, &mut pins)?;
        let mut command = isolated(&program, workspace)?;
        command
            .env("SystemRoot", system)
            .raw_arg(windows_selection(path).ok_or_else(unavailable)?);
        command
    };
    #[cfg(unix)]
    let command = {
        let program = Path::new(if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "/usr/bin/gdbus"
        });
        system_program(program)?;
        if !program.is_file() {
            return Err(unavailable());
        }
        let mut command = isolated(program, workspace)?;
        #[cfg(target_os = "macos")]
        finder(&mut command, path);
        #[cfg(target_os = "linux")]
        {
            // Never inherit an arbitrary bus address or use xdg-open as fallback.
            // SAFETY: geteuid has no arguments and cannot fail.
            let uid = unsafe { libc::geteuid() };
            system_program(Path::new("/run/user"))?;
            let socket = private_bus(Path::new(&format!("/run/user/{uid}")), uid)?;
            show_items(&mut command, path, &socket)?;
        }
        command
    };
    #[cfg(not(any(unix, windows)))]
    let command = isolated(Path::new(""), workspace)?;
    if super::app::workspace_host::directory_id(Path::new(path)).ok() != Some(id) {
        return Err(unavailable());
    }
    spawn(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_uses_selection_only_even_for_bundles_or_metacharacters() {
        let mut command = Command::new("/usr/bin/open");
        let path = "/safe parent/$(ignored);👋.app";
        finder(&mut command, path);
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["-R", path]);
        assert_eq!(
            windows_selection(r"C:\safe parent\資料 & plans").as_deref(),
            Some(r#"/select,"C:\safe parent\資料 & plans""#)
        );
        let mut linux = Command::new("/usr/bin/gdbus");
        show_items(&mut linux, "/a'b/ç [],#?%$;", Path::new("/run/user/42/bus")).unwrap();
        let args = linux.get_args().collect::<Vec<_>>();
        assert_eq!(args[2], "unix:path=/run/user/42/bus");
        assert_eq!(args[10], "org.freedesktop.FileManager1.ShowItems");
        assert_eq!(
            args[11],
            "['file:///a%27b/%C3%A7%20%5B%5D%2C%23%3F%25%24%3B']"
        );
        assert_eq!(args[12], "''");
        for bad in [
            "",
            "relative",
            "/",
            "/a//item",
            "//remote",
            "/../a",
            "/a/\n",
            "/a/\u{2066}",
            "/a/\u{fffd}",
        ] {
            assert!(linux_selection(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn explorer_refuses_namespaces_switches_devices_and_ambiguous_items() {
        for bad in [
            "",
            "a",
            "/",
            r"C:\",
            r"D:local",
            r"\\server\share\path",
            r"\\?\C:\item",
            r"\\.\pipe\item",
            r"C:\a\\b",
            r"C:\a\..\b",
            r"C:\a\.\b",
            r"C:\a\",
            r"C:\a:stream",
            r"C:\a\NUL.txt",
            r"C:\aux .jpg",
            r"C:\conout$",
            r"C:\Com¹",
            r"C:\Lpt9.a",
            r"C:\. {x}",
            r"C:\folder.{123}",
            r"C:\name.",
            r"C:\name ",
            r"C:\%TEMP%",
            r"C:\item,other",
            r"C:\a,/root",
            r#"C:\x" /root"#,
            "C:\\a\n",
            "C:\\\u{202e}item",
            r"C:\test.lnk",
            r"C:\TEST.URL",
            r"C:\SHORT~1",
        ] {
            assert!(windows_selection(bad).is_none(), "{bad:?}");
        }
        assert!(windows_selection(&format!("C:\\{}", "界".repeat(257))).is_none());
        for (device, ok) in [
            ("\\Device\\HarddiskVolume17\0", true),
            ("\\Device\\HarddiskVolume17", false),
            ("\\Device\\HarddiskVolume17\\share\0", false),
            ("\\Device\\Mup\\server\\share\0", false),
            ("\\??\\C:\\Subst\0", false),
        ] {
            assert_eq!(local_volume(&device.encode_utf16().collect::<Vec<_>>()), ok);
        }
    }

    #[cfg(unix)]
    #[test]
    fn reveal_isolated_from_workspace_and_bus_must_be_a_private_local_socket() {
        use std::os::unix::{
            fs::{symlink, MetadataExt, PermissionsExt},
            net::UnixListener,
        };
        let program = Path::new("/usr/bin/open");
        let command = isolated(program, Path::new("/tmp/project")).unwrap();
        assert_eq!(command.get_current_dir(), program.parent());
        assert_eq!(command.get_envs().count(), 0);
        assert!(isolated(program, Path::new("/usr")).is_err());
        assert!(isolated(Path::new("open"), Path::new("/tmp/project")).is_err());
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let uid = dir.metadata().unwrap().uid();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = dir.join("bus");
        let listener = UnixListener::bind(&socket).unwrap();
        assert_eq!(private_bus(dir, uid).unwrap(), socket);
        assert!(private_bus(dir, uid.wrapping_add(1)).is_err());
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o750)).unwrap();
        assert!(private_bus(dir, uid).is_err());
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::rename(&socket, dir.join("other")).unwrap();
        symlink("other", &socket).unwrap();
        assert!(private_bus(dir, uid).is_err());
        drop(listener);
    }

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
