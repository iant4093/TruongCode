//! An interactive console must not inherit NUL handles from a GUI process.
//! Pass a clean environment and the directory separately to CreateProcessW.
//! No chat text, file name or directory ever enters the argument string.
use super::super::{skip_launcher_env, verified_windows_path, verified_windows_program};
use super::Terminal;
use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::mem::size_of;
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::OpenOptionsExt,
    io::AsRawHandle,
};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{CloseHandle, MAX_PATH},
    Storage::FileSystem::{
        FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_TAG_INFO,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    },
    System::{
        SystemInformation::GetSystemDirectoryW,
        SystemServices::IO_REPARSE_TAG_APPEXECLINK,
        Threading::{
            CreateProcessW, CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION,
            STARTUPINFOW,
        },
    },
    UI::Shell::{
        SHGetFolderPathW, CSIDL_LOCAL_APPDATA, CSIDL_PROGRAM_FILES, CSIDL_PROGRAM_FILESX86,
    },
};

fn system_directory() -> Option<PathBuf> {
    let mut buffer = [0; MAX_PATH as usize];
    // SAFETY: Writable buffer for MAX_PATH wide characters.
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), MAX_PATH) } as usize;
    (len > 0 && len < buffer.len()).then(|| PathBuf::from(OsString::from_wide(&buffer[..len])))
}

fn known_folder(which: u32) -> Option<PathBuf> {
    let mut buffer = [0; MAX_PATH as usize];
    // SAFETY: The shell writes a terminated path to the MAX_PATH buffer.
    // Use the current user's folders without requesting creation.
    if unsafe { SHGetFolderPathW(null_mut(), which as i32, null_mut(), 0, buffer.as_mut_ptr()) }
        != 0
    {
        return None;
    }
    let len = buffer.iter().position(|value| *value == 0)?;
    let path = PathBuf::from(OsString::from_wide(&buffer[..len]));
    path.is_absolute().then_some(path)
}

// Store aliases are reparse points, not ordinary zero-byte executables.
// Inspect the link itself. No PATH search or alias invocation during discovery.
fn app_alias(root: &Path, directory: &Path, filename: &str) -> Option<PathBuf> {
    let actual = verified_windows_path(&directory.canonicalize().ok()?).ok()?;
    if !actual
        .as_os_str()
        .eq_ignore_ascii_case(directory.as_os_str())
        || actual.starts_with(root)
    {
        return None;
    }
    let path = directory.join(filename);
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)
        .ok()?;
    let mut tags = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: The file handle is alive, and the output size matches the selected class.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            (&raw mut tags).cast(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    (ok != 0 && tags.ReparseTag == IO_REPARSE_TAG_APPEXECLINK).then_some(path)
}

fn installed_exe(root: &Path, program: PathBuf) -> Option<PathBuf> {
    let real = verified_windows_program(&program, root).ok()?;
    let clean = verified_windows_path(&real).ok()?;
    program
        .as_os_str()
        .eq_ignore_ascii_case(clean.as_os_str())
        .then_some(clean)
}

pub(crate) fn system_powershell(root: &Path) -> Option<PathBuf> {
    installed_exe(
        root,
        system_directory()?.join(r"WindowsPowerShell\v1.0\powershell.exe"),
    )
}

pub(super) fn installed(root: &Path) -> Vec<Terminal> {
    let Ok(root) = root
        .canonicalize()
        .and_then(|path| opencode_tools::bash::windows_shell_directory(&path))
    else {
        return vec![];
    };
    let legacy = system_powershell(&root);
    let aliases = known_folder(CSIDL_LOCAL_APPDATA).map(|base| base.join(r"Microsoft\WindowsApps"));
    let alias = |file| {
        aliases
            .as_deref()
            .and_then(|dir| app_alias(&root, dir, file))
    };
    let pwsh = [CSIDL_PROGRAM_FILES, CSIDL_PROGRAM_FILESX86]
        .into_iter()
        .filter_map(known_folder)
        .find_map(|base| installed_exe(&root, base.join(r"PowerShell\7\pwsh.exe")))
        .or_else(|| alias("pwsh.exe"));
    [
        ("powershell", "Windows PowerShell", legacy),
        ("windows-terminal", "Windows Terminal", alias("wt.exe")),
        ("pwsh", "PowerShell 7", pwsh),
    ]
    .into_iter()
    .filter_map(|(id, label, path)| Some(Terminal::new(id, label, path?)))
    .collect()
}

fn environment(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<u16> {
    let mut clean: Vec<_> = vars.filter(|(name, _)| !skip_launcher_env(name)).collect();
    clean.sort_by_cached_key(|(name, _)| name.to_string_lossy().to_uppercase());
    let mut block = Vec::new();
    for (name, value) in clean {
        block.extend(name.encode_wide());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn arguments(term: &Terminal) -> Vec<u16> {
    // wt treats even quoted semicolons as command separators.
    let flags = if term.id == "windows-terminal" {
        "-w new new-tab -d ."
    } else {
        "-NoLogo -NoProfile -NoExit"
    };
    let mut line = OsString::from("\"");
    line.push(&term.program);
    line.push("\" ");
    line.push(flags);
    wide(&line)
}

pub(super) fn launch(term: &Terminal, directory: &Path) -> Result<(), String> {
    let program = wide(term.program.as_os_str());
    let mut line = arguments(term);
    let dir = wide(directory.as_os_str());
    let vars = environment(std::env::vars_os());
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut handles = PROCESS_INFORMATION::default();
    // SAFETY: All strings and the double-NUL environment are live for the
    // call. The command line is writable and handles are not inherited.
    let created = unsafe {
        CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            vars.as_ptr().cast(),
            dir.as_ptr(),
            &startup,
            &mut handles,
        )
    };
    if created == 0 {
        return Err(format!(
            "Could not open {}: {}",
            term.label,
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: CreateProcessW succeeded. The new process owns its console
    // independently of the two returned handles.
    unsafe {
        CloseHandle(handles.hThread);
        CloseHandle(handles.hProcess);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_console_uses_constant_arguments_and_a_clean_unicode_environment() {
        let term = Terminal::new("windows-terminal", "WT", r"C:\WindowsApps\wt.exe".into());
        assert_eq!(
            arguments(&term),
            wide(OsStr::new(r#""C:\WindowsApps\wt.exe" -w new new-tab -d ."#))
        );
        let shell = Terminal::new(
            "pwsh",
            "PowerShell 7",
            r"C:\Program Files\PowerShell\7\pwsh.exe".into(),
        );
        assert_eq!(
            arguments(&shell),
            wide(OsStr::new(
                r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoLogo -NoProfile -NoExit"#
            ))
        );
        let vars = [
            ("Z", "1"),
            ("my_api_KEY", "fake"),
            ("OPENCODE_RS_DB", "history/one.db"),
            ("openCode_rs_db", "history/two.db"),
            ("Path", "Ω"),
            ("ELECTRON_RUN_AS_NODE", "1"),
        ];
        assert_eq!(
            environment(vars.into_iter().map(|(k, v)| (k.into(), v.into()))),
            "Path=Ω\0Z=1\0\0".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(environment(std::iter::empty()), vec![0, 0]);
    }

    #[test]
    fn rejects_planted_windows_terminal_shims_and_programs_inside_project() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(temp.path().join("wt.exe"), "fake").unwrap();
        assert!(app_alias(&project, temp.path(), "wt.exe").is_none());
        let windows = system_directory().unwrap();
        assert!(!installed(&windows)
            .iter()
            .any(|term| term.id == "powershell"));
        if windows
            .join(r"WindowsPowerShell\v1.0\powershell.exe")
            .is_file()
        {
            assert!(installed(&project)
                .iter()
                .any(|term| term.id == "powershell"));
        }
    }
}
