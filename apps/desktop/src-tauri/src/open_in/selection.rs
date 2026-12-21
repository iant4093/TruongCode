//! Some file managers handle opening a folder without implementing the
//! Explorer selection interface. Opening again could create two windows.
//! A partial result is informational, never authorization for another launch.
use super::LaunchNotice;

const FAILED: &str = "Could not select the item in the file manager.";

pub(super) fn outcome(
    status: Option<i32>,
    alternative: impl FnOnce() -> bool,
) -> Result<Option<LaunchNotice>, String> {
    let Some(hr) = status else {
        return Err(FAILED.into());
    };
    if hr >= 0 {
        return Ok(None);
    }
    // COM E_NOINTERFACE, E_NOTIMPL, E_FAIL, and the specific shell
    // window-not-found and timeout errors. Other failures are actionable.
    if matches!(
        hr as u32,
        0x8000_4002 | 0x8000_4001 | 0x8000_4005 | 0x8007_0002 | 0x8007_05b4
    ) && alternative()
    {
        return Ok(Some(LaunchNotice::SelectionUnconfirmed));
    }
    Err(FAILED.into())
}

fn local_executable(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 8
        || !bytes[0].is_ascii_alphabetic()
        || &bytes[1..3] != b":\\"
        || value.chars().any(char::is_control)
    {
        return false;
    }
    let path = &value[3..];
    if path.contains(['/', ':', '"', '<', '>', '|', '?', '*', '%'])
        || path.split('\\').any(|part| {
            part.is_empty()
                || part.ends_with([' ', '.'])
                || part.contains(".{")
                || device_name(part)
        })
    {
        return false;
    }
    let exe = path
        .rsplit('\\')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    exe.len() > 4
        && !exe.contains(".exe ")
        && exe.ends_with(".exe")
        && !matches!(
            exe.as_str(),
            "explorer.exe"
                | "rundll32.exe"
                | "dllhost.exe"
                | "cmd.exe"
                | "powershell.exe"
                | "pwsh.exe"
                | "wscript.exe"
                | "cscript.exe"
                | "mshta.exe"
        )
}

fn device_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["LPT", "COM"].into_iter().any(|p| {
        stem.strip_prefix(p)
            .is_some_and(|d| d.chars().count() == 1 && "0123456789¹²³".contains(d))
    })
}

fn local_volume(raw: &[u16]) -> bool {
    let Ok(first) = String::from_utf16(raw.split(|&c| c == 0).next().unwrap_or_default()) else {
        return false;
    };
    first
        .strip_prefix(r"\Device\HarddiskVolume")
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|ch| ch.is_ascii_digit()))
}

#[cfg(windows)]
mod native {
    use super::{local_executable, local_volume};
    use std::{
        fs,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
        path::Path,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        QueryDosDeviceW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    use windows_sys::Win32::UI::Shell::{
        AssocQueryStringW, ASSOCF_IGNOREBASECLASS, ASSOCF_INIT_IGNOREUNKNOWN, ASSOCF_NOFIXUPS,
        ASSOCF_NOTRUNCATE, ASSOCSTR_EXECUTABLE,
    };

    // Ask for the user's default executable. Do not parse the command,
    // query a selected file's association or let the Shell verify a path.
    fn handler(class: &str) -> Option<String> {
        let key: Vec<u16> = class.encode_utf16().chain([0]).collect();
        let mut output = vec![0u16; 32768];
        let mut len = output.len() as u32;
        // SAFETY: the class is NUL-terminated, no extra verb is requested,
        // and len is in UTF-16 units available for the entire native call.
        let hr = unsafe {
            AssocQueryStringW(
                ASSOCF_NOFIXUPS
                    | ASSOCF_IGNOREBASECLASS
                    | ASSOCF_NOTRUNCATE
                    | ASSOCF_INIT_IGNOREUNKNOWN,
                ASSOCSTR_EXECUTABLE,
                key.as_ptr(),
                std::ptr::null(),
                output.as_mut_ptr(),
                &mut len,
            )
        };
        if hr != 0 {
            return None;
        }
        let value = output.get(..len as usize)?.strip_suffix(&[0])?;
        String::from_utf16(value).ok()
    }

    // The handler is evidence for a status only. Check it without following
    // junctions, remote drive mappings, App Execution Aliases or shortcuts.
    pub(super) fn installed(exe: &str, root: &Path) -> bool {
        if !local_executable(exe) {
            return false;
        }
        let device = [u16::from(exe.as_bytes()[0]), u16::from(b':'), 0];
        let mut raw = [0u16; 1024];
        // SAFETY: device is a terminated ASCII drive name and the output
        // buffer has exactly the indicated number of UTF-16 elements.
        let n = unsafe { QueryDosDeviceW(device.as_ptr(), raw.as_mut_ptr(), raw.len() as u32) };
        if n == 0 || !local_volume(&raw[..n as usize]) {
            return false;
        }
        let path = Path::new(exe);
        let Some(parent) = path.parent() else {
            return false;
        };
        let Some(drive) = parent.ancestors().last() else {
            return false;
        };
        let mut current = drive.to_owned();
        let Ok(relative) = path.strip_prefix(drive) else {
            return false;
        };
        let mut pinned = Vec::new();
        for part in relative.components() {
            if pinned.len() >= 96 {
                return false;
            }
            current.push(part);
            let Ok(file) = fs::OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
                .open(&current)
            else {
                return false;
            };
            let Ok(meta) = file.metadata() else {
                return false;
            };
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                || (if current == path {
                    !meta.is_file()
                } else {
                    !meta.is_dir()
                })
            {
                return false;
            }
            pinned.push(file);
        }
        super::super::verified_windows_program(path, root).is_ok()
    }

    pub(crate) fn alternative(root: &Path, path: &Path) -> bool {
        let Some(parent) = path.parent() else {
            return false;
        };
        if !path.try_exists().unwrap_or(false) {
            return false;
        }
        let class = if parent.parent().is_none() {
            "Drive"
        } else {
            "Directory"
        };
        handler(class)
            .or_else(|| handler("Folder"))
            .is_some_and(|exe| installed(&exe, root))
    }
}
#[cfg(windows)]
pub(super) use native::alternative;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unconfirmed_selection_with_an_installed_handler_returns_a_notice() {
        let untouched = || panic!("must not inspect file associations");
        assert_eq!(outcome(Some(0), untouched).unwrap(), None);
        assert_eq!(outcome(Some(1), untouched).unwrap(), None);
        assert!(outcome(None, untouched).is_err());
        for code in [
            0x8007_0005u32,
            0x8007_0057,
            0x8007_00c1,
            0x8007_0483,
            0x8007_04c7,
            0x8007_02e4,
            0x8004_0154,
            0x8007_0003,
            0x8000_4003,
        ] {
            assert!(outcome(Some(code as i32), untouched).is_err());
        }
        for code in [
            0x8000_4002u32,
            0x8000_4001,
            0x8000_4005,
            0x8007_0002,
            0x8007_05b4,
        ] {
            assert!(outcome(Some(code as i32), || false).is_err());
            let notice = outcome(Some(code as i32), || true).unwrap();
            assert_eq!(notice, Some(LaunchNotice::SelectionUnconfirmed));
            assert_eq!(
                serde_json::to_value(notice).unwrap(),
                "selection_unconfirmed"
            );
        }
    }

    #[test]
    fn folder_association_excludes_network_device_shim_and_command_strings() {
        assert!(local_executable(
            r"C:\Program Files\Third Manager\files.exe"
        ));
        assert!(local_executable(r"Z:\Archive\本地浏览器.EXE"));
        for bad in [
            "",
            "C:",
            r"\Device\HarddiskVolume1",
            r"\\host\share\files.exe",
            r"\\?\C:\App.exe",
            r"\\.\device\local.exe",
            r"Q:App.exe",
            r"C:\bin\Explorer.EXE",
            r"C:\RUNDLL32.exe",
            r"C:\WScript.EXE",
            r"C:\windows\cmd.exe",
            r"C:\Files.cmd",
            r"C:\tools\..\files.exe",
            r"C:\tools\F.exe -open x.exe",
            r"C:\file.exe:other.exe",
            r"C:\files.exe ",
            r"C:\NUL.exe",
            r"C:\COM1\files.exe",
            r"C:\folder.{id}\view.exe",
            r#"C:\"Dir"\Files.exe"#,
            r"C:\%path%\F.exe",
        ] {
            assert!(!local_executable(bad), "{bad}");
        }
        let volume = |s: &str| local_volume(&s.encode_utf16().chain([0]).collect::<Vec<_>>());
        assert!(volume(r"\Device\HarddiskVolume12"));
        for bad in [
            r"\Device\Mup\share",
            r"\??\UNC\share",
            r"\??\C:\dir",
            r"\Device\HarddiskVolumeX",
            r"\Device\HarddiskVolume3\somewhere",
        ] {
            assert!(!volume(bad));
        }
    }

    #[cfg(windows)]
    #[test]
    fn folder_handler_must_exist_outside_the_click_origin_without_opening_it() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("workspace");
        std::fs::create_dir(&root).unwrap();
        let installed = parent.path().join("fixture-manager.exe");
        let local = root.join("fixture-manager.exe");
        let check = |path: &std::path::Path| native::installed(path.to_str().unwrap(), &root);
        assert!(!check(&installed));
        std::fs::write(&installed, b"placeholder").unwrap();
        std::fs::write(&local, b"placeholder").unwrap();
        assert!(!check(&local));
        assert!(check(&installed));
    }
}
