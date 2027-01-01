//! Trusted Windows shell choices. Never consult the current directory,
//! PATH, COMSPEC, a repository setting or a command's injected environment.
//! Recheck the selected path without falling back to another syntax.
use super::super::windows_shell_directory;
use std::ffi::OsString;
use std::fs::File;
use std::mem::size_of;
use std::os::windows::{
    ffi::OsStringExt,
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::MAX_PATH,
    Storage::FileSystem::{
        FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    },
    System::{SystemInformation::GetSystemDirectoryW, SystemServices::IO_REPARSE_TAG_APPEXECLINK},
    UI::Shell::{
        SHGetFolderPathW, CSIDL_LOCAL_APPDATA, CSIDL_PROGRAM_FILES, CSIDL_PROGRAM_FILESX86,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Interpreter {
    Cmd,
    WindowsPowerShell,
    PowerShell,
    GitBash,
}

impl Interpreter {
    pub(super) fn parse(name: Option<&str>) -> Result<Self, String> {
        match name {
            None | Some("cmd") => Ok(Self::Cmd),
            Some("powershell") => Ok(Self::WindowsPowerShell),
            Some("pwsh") => Ok(Self::PowerShell),
            Some("bash" | "git-bash") => Ok(Self::GitBash),
            _ => Err("TRUONGCODE_SHELL must be cmd, powershell, pwsh or git-bash.".into()),
        }
    }

    pub(super) fn syntax(self) -> &'static str {
        match self {
            Self::Cmd => "Windows cmd.exe",
            Self::WindowsPowerShell => "Windows PowerShell 5.1 (powershell.exe)",
            Self::PowerShell => "PowerShell 7 (pwsh.exe)",
            Self::GitBash => "Git Bash for Windows (Bash syntax and POSIX /c/ paths)",
        }
    }

    pub(super) fn flags(self) -> &'static [&'static str] {
        match self {
            Self::Cmd => &["/D", "/S", "/C"],
            Self::WindowsPowerShell | Self::PowerShell => &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-EncodedCommand",
            ],
            Self::GitBash => &["--noprofile", "--norc", "-c"],
        }
    }

    pub(super) fn powershell(self) -> bool {
        matches!(self, Self::WindowsPowerShell | Self::PowerShell)
    }

    pub(super) fn program(self) -> Result<PathBuf, String> {
        let missing = || {
            format!(
                "TRUONGCODE_SHELL could not locate the system folder for {}.",
                self.syntax()
            )
        };
        let relative = match self {
            Self::Cmd => {
                return system_directory()
                    .map(|dir| dir.join("cmd.exe"))
                    .ok_or_else(missing)
            }
            Self::WindowsPowerShell => {
                return system_directory()
                    .map(|dir| dir.join(r"WindowsPowerShell\v1.0\powershell.exe"))
                    .ok_or_else(missing)
            }
            Self::PowerShell => r"PowerShell\7\pwsh.exe",
            Self::GitBash => r"Git\bin\bash.exe",
        };
        let mut candidates: Vec<_> = [CSIDL_PROGRAM_FILES, CSIDL_PROGRAM_FILESX86]
            .into_iter()
            .filter_map(known_folder)
            .map(|base| base.join(relative))
            .collect();
        if let Some(local) = known_folder(CSIDL_LOCAL_APPDATA) {
            if self == Self::GitBash {
                candidates.push(local.join("Programs").join(relative));
            } else {
                candidates.push(local.join(r"Microsoft\WindowsApps\pwsh.exe"));
            }
        }
        // Keep platform selection independent of validation, so a missing
        // installation reports its intended syntax without probing PATH.
        candidates
            .iter()
            .find(|path| self.installed(path))
            .or_else(|| candidates.first())
            .cloned()
            .ok_or_else(missing)
    }

    pub(super) fn installed(self, program: &Path) -> bool {
        if self == Self::PowerShell && program.ends_with(r"Microsoft\WindowsApps\pwsh.exe") {
            // Stat on an alias can report a missing or zero-length regular
            // file. Inspect the link itself before any executable lookup.
            return known_folder(CSIDL_LOCAL_APPDATA)
                .is_some_and(|dir| app_alias(&dir.join(r"Microsoft\WindowsApps"), program));
        }
        regular(program)
    }
}

/// Select the Windows system launcher only. Discovery never runs a
/// distribution, lists accounts or triggers first-run installation.
pub(crate) fn installed_wsl_launcher() -> Option<PathBuf> {
    let launcher = system_directory()?.join("wsl.exe");
    regular(&launcher).then_some(launcher)
}

fn system_directory() -> Option<PathBuf> {
    let mut buffer = [0; MAX_PATH as usize];
    // SAFETY: buffer holds the declared number of writable wide characters.
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), MAX_PATH) } as usize;
    (len > 0 && len < buffer.len()).then(|| PathBuf::from(OsString::from_wide(&buffer[..len])))
}

fn known_folder(id: u32) -> Option<PathBuf> {
    let mut buffer = [0; MAX_PATH as usize];
    // SAFETY: the folder API writes one NUL-terminated MAX_PATH buffer.
    // Use the current user and never request directory creation.
    if unsafe { SHGetFolderPathW(null_mut(), id as i32, null_mut(), 0, buffer.as_mut_ptr()) } != 0 {
        return None;
    }
    let end = buffer.iter().position(|value| *value == 0)?;
    let path = PathBuf::from(OsString::from_wide(&buffer[..end]));
    path.is_absolute().then_some(path)
}

fn unchanged(path: &Path) -> bool {
    path.canonicalize()
        .and_then(|actual| windows_shell_directory(&actual))
        .is_ok_and(|clean| clean.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
}

fn regular(program: &Path) -> bool {
    let Ok(meta) = program.symlink_metadata() else {
        return false;
    };
    meta.is_file()
        && meta.len() > 0
        && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
        && unchanged(program)
}

fn app_alias(folder: &Path, program: &Path) -> bool {
    if folder.join("pwsh.exe") != program || !unchanged(folder) {
        return false;
    }
    let Ok(file) = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(program)
    else {
        return false;
    };
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: file owns its handle, and the writable output and exact size
    // correspond to FileAttributeTagInfo for the duration of the call.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    ok != 0 && info.ReparseTag == IO_REPARSE_TAG_APPEXECLINK
}

pub(super) fn outside_workspace(program: &Path, workspace: &Path) -> bool {
    let Ok(root) = workspace
        .canonicalize()
        .and_then(|path| windows_shell_directory(&path))
    else {
        return false;
    };
    let mut parts = program.components();
    root.components().any(|expected| {
        parts.next().is_some_and(|actual| {
            !actual
                .as_os_str()
                .eq_ignore_ascii_case(expected.as_os_str())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bash::Shell;

    #[test]
    fn system_paths_ignore_working_directory_and_do_not_treat_regular_files_as_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("pwsh.exe");
        std::fs::write(&fake, "not an alias").unwrap();
        let normal = windows_shell_directory(&dir.path().canonicalize().unwrap()).unwrap();
        assert!(!app_alias(&normal, &normal.join("pwsh.exe")));
        assert!(!outside_workspace(&normal.join("pwsh.exe"), dir.path()));
        assert!(!outside_workspace(
            &normal.join("sub").join("pwsh.exe"),
            dir.path()
        ));
        let system = system_directory().unwrap();
        assert_eq!(Interpreter::Cmd.program().unwrap(), system.join("cmd.exe"));
        assert!(outside_workspace(&system.join("cmd.exe"), dir.path()));
    }

    #[test]
    fn git_bash_preserves_command_text_and_never_uses_powershell_transport() {
        for name in ["bash", "git-bash"] {
            let shell = Shell::platform(Some(name)).unwrap();
            assert!(shell.program.is_absolute() && shell.program.ends_with(r"Git\bin\bash.exe"));
            assert_eq!(shell.flags, ["--noprofile", "--norc", "-c"]);
            assert!(!shell.cmd());
            let source = r#"printf '%s' "two words Ω" "$HOME""#;
            assert_eq!(shell.command(source).argument, source);
        }
    }
}
