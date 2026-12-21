//! Explicit, folder-only terminal actions. Discovery never searches PATH or
//! runs a command. A file (even a script or shortcut) contributes its parent.
use std::path::{Path, PathBuf};

use super::{resolve_workspace_target, OpenInEditor};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::system_powershell;

#[derive(Debug)]
struct Terminal {
    id: &'static str,
    label: &'static str,
    program: PathBuf,
}

impl Terminal {
    fn new(id: &'static str, label: &'static str, program: PathBuf) -> Self {
        Self { id, label, program }
    }
}

pub(crate) fn list(root: &Path) -> Vec<OpenInEditor> {
    installed(root)
        .into_iter()
        .map(|term| OpenInEditor {
            id: term.id.into(),
            label: term.label.into(),
            available: true,
        })
        .collect()
}

#[cfg(windows)]
use windows::installed;

#[cfg(unix)]
fn installed(root: &Path) -> Vec<Terminal> {
    let Ok(root) = root.canonicalize() else {
        return Vec::new();
    };
    #[cfg(target_os = "macos")]
    let choices = [
        (
            "terminal",
            "Terminal",
            "/System/Applications/Utilities/Terminal.app",
        ),
        ("iterm2", "iTerm2", "/Applications/iTerm.app"),
        ("ghostty", "Ghostty", "/Applications/Ghostty.app"),
        ("warp", "Warp", "/Applications/Warp.app"),
    ];
    #[cfg(not(target_os = "macos"))]
    let choices = [
        (
            "gnome-terminal",
            "GNOME Terminal",
            "/usr/bin/gnome-terminal",
        ),
        ("konsole", "Konsole", "/usr/bin/konsole"),
        ("ghostty", "Ghostty", "/usr/bin/ghostty"),
        ("xfce4-terminal", "Xfce Terminal", "/usr/bin/xfce4-terminal"),
        ("alacritty", "Alacritty", "/usr/bin/alacritty"),
    ];
    choices
        .into_iter()
        .filter_map(|(id, label, path)| {
            let program = trusted_location(&root, Path::new(path), cfg!(target_os = "macos"))?;
            #[cfg(target_os = "macos")]
            trusted_location(&root, Path::new("/usr/bin/open"), false)?;
            Some(Terminal::new(id, label, program))
        })
        .collect()
}

#[cfg(unix)]
fn trusted_location(root: &Path, path: &Path, bundle: bool) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    if !path.is_absolute() || path.starts_with(root) {
        return None;
    }
    let real = path.canonicalize().ok()?;
    if real.starts_with(root) || (bundle && real != path) {
        return None;
    }
    let metadata = real.metadata().ok()?;
    if bundle {
        metadata.is_dir().then_some(real)
    } else {
        (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0).then_some(real)
    }
}

#[derive(Debug)]
pub(crate) struct Launch {
    terminal: Terminal,
    directory: PathBuf,
}

fn folder(root: &Path, raw: Option<&str>) -> Result<PathBuf, String> {
    if raw.is_some_and(|path| path != path.trim()) {
        return Err("Choose a path without leading or trailing spaces.".to_owned());
    }
    let target = resolve_workspace_target(root, raw)?;
    let mut directory = target.absolute;
    if !target.is_dir && !directory.pop() {
        return Err("The file has no containing directory.".into());
    }
    #[cfg(windows)]
    let directory = super::verified_windows_path(&directory)?;
    // Runtime roots are canonical at activation. Fail closed if the project
    // itself was replaced by a link after the menu appeared.
    if !directory.starts_with(root) || !directory.is_dir() {
        return Err("The workspace folder changed. Reopen the project.".into());
    }
    Ok(directory)
}

pub(crate) fn prepare(root: &Path, raw: Option<&str>, id: &str) -> Result<Launch, String> {
    let directory = folder(root, raw)?;
    let terminal = installed(root)
        .into_iter()
        .find(|term| term.id == id)
        .ok_or_else(|| {
            "That terminal is not installed or is unavailable for this project.".to_owned()
        })?;
    Ok(Launch {
        terminal,
        directory,
    })
}

#[cfg(unix)]
fn unix_plan(term: &Terminal, directory: &Path, mac: bool) -> super::LaunchPlan {
    use super::LaunchPlan;
    if mac {
        // The child starts inside the directory. The fixed "." is always a
        // directory, never a user-controlled script passed to Terminal.app.
        return LaunchPlan::new(
            "/usr/bin/open",
            [
                "-a".into(),
                term.program.clone().into_os_string(),
                ".".into(),
            ],
        );
    }
    let flag = if term.id == "konsole" {
        "--workdir"
    } else {
        "--working-directory"
    };
    if matches!(term.id, "ghostty" | "gnome-terminal" | "xfce4-terminal") {
        let mut arg = std::ffi::OsString::from("--working-directory=");
        arg.push(directory);
        LaunchPlan::new(&term.program, [arg])
    } else {
        LaunchPlan::new(
            &term.program,
            [flag.into(), directory.as_os_str().to_owned()],
        )
    }
}

impl Launch {
    fn check_directory(&self) -> Result<(), String> {
        let changed = || "The folder changed. Choose it again.".to_owned();
        let actual = self.directory.canonicalize().map_err(|_| changed())?;
        #[cfg(windows)]
        let actual = super::verified_windows_path(&actual)?;
        if actual != self.directory || !actual.is_dir() {
            return Err(changed());
        }
        Ok(())
    }

    pub(crate) fn spawn(self) -> Result<(), String> {
        self.check_directory()?;
        #[cfg(windows)]
        {
            windows::launch(&self.terminal, &self.directory)
        }
        #[cfg(unix)]
        {
            let plan = unix_plan(&self.terminal, &self.directory, cfg!(target_os = "macos"));
            let mut command = super::launcher_command(&plan);
            if cfg!(target_os = "macos") {
                command.current_dir(&self.directory);
            }
            super::spawn_launcher(&plan, command)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn canonical(path: &Path) -> PathBuf {
        #[cfg(windows)]
        {
            super::super::verified_windows_path(&path.canonicalize().unwrap()).unwrap()
        }
        #[cfg(not(windows))]
        {
            path.canonicalize().unwrap()
        }
    }

    #[test]
    fn opens_project_or_parent_even_for_scripts_and_shell_punctuation() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path());
        let name = "-a; new-tab $(whoami) & %TEMP%";
        let sub = root.join(name);
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("start.command"), "exit 1").unwrap();
        assert_eq!(folder(&root, None).unwrap(), root);
        assert_eq!(folder(&root, Some(name)).unwrap(), sub);
        assert_eq!(
            folder(&root, Some(&format!("{name}/start.command"))).unwrap(),
            sub
        );
        for bad in ["..", "../outside", "missing", "/etc", "\\\\server\\share"] {
            assert!(prepare(&root, Some(bad), "terminal").is_err());
        }
        for bad in [
            "",
            "vscode",
            "system",
            "powershell.exe",
            "wt -d .",
            "/bin/sh",
        ] {
            assert!(prepare(&root, None, bad).is_err());
        }
        for choice in list(&root) {
            let detected = prepare(&root, None, &choice.id).unwrap();
            assert!(choice.available && detected.terminal.program.is_absolute());
            assert_eq!(detected.directory, root);
        }
    }

    #[cfg(unix)]
    #[test]
    fn ignores_workspace_programs_escapes_and_replaced_project_roots() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let temp = tempfile::tempdir().unwrap();
        let base = canonical(temp.path());
        let root = base.join("project");
        fs::create_dir(&root).unwrap();
        let fake = root.join("terminal");
        fs::write(&fake, "exit 1").unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let alias = base.join("installed");
        symlink(&fake, &alias).unwrap();
        assert!(trusted_location(&root, &fake, false).is_none());
        assert!(trusted_location(&root, &alias, false).is_none());
        assert!(trusted_location(&root, Path::new("installed"), false).is_none());
        symlink(&base, root.join("outside")).unwrap();
        assert!(folder(&root, Some("outside")).is_err());
        let launch = Launch {
            terminal: Terminal::new("terminal", "Terminal", "/usr/bin/open".into()),
            directory: root.clone(),
        };
        launch.check_directory().unwrap();
        assert!(folder(&root, Some(" terminal")).is_err());
        fs::rename(&root, base.join("old")).unwrap();
        symlink(&base, &root).unwrap();
        assert!(folder(&root, None).is_err());
        assert!(launch.check_directory().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unix_folder_is_never_a_shell_command_or_an_opened_file() {
        let path = Path::new("/project/a; -- $(command) & text");
        let terminal = Terminal::new(
            "terminal",
            "Terminal",
            "/System/Applications/Utilities/Terminal.app".into(),
        );
        let plan = unix_plan(&terminal, path, true);
        assert_eq!(plan.program, "/usr/bin/open");
        assert_eq!(
            plan.args,
            ["-a", "/System/Applications/Utilities/Terminal.app", "."]
        );
        let mut term = Terminal::new("ghostty", "Ghostty", "/usr/bin/ghostty".into());
        assert_eq!(
            unix_plan(&term, path, false).args,
            ["--working-directory=/project/a; -- $(command) & text"]
        );
        term.id = "konsole";
        assert_eq!(
            unix_plan(&term, path, false).args,
            ["--workdir", "/project/a; -- $(command) & text"]
        );
    }

    #[test]
    fn launcher_excludes_mixed_case_key_names() {
        use super::super::skip_launcher_env;
        assert!(skip_launcher_env("AbC_ApI_KeY".as_ref()));
        assert!(skip_launcher_env("electron_run_as_node".as_ref()));
        assert!(!skip_launcher_env("PATH".as_ref()));
    }
}
