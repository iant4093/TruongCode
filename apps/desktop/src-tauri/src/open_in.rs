//! T32 open-in: reveal a workspace file/folder in the system file manager and
//! open a workspace file/folder in an installed editor.
//!
//! Security invariants:
//!
//! * **Workspace containment.** Only workspace-relative paths are accepted
//!   (`..`, absolute and prefix/root components are rejected up front), the
//!   target is canonicalized and must stay under the canonical workspace root
//!   (so a symlink pointing outside is rejected), and the workspace root itself
//!   is allowed when no path is given. Missing/dangling targets are clean
//!   errors. No arbitrary path can reach the OS launcher.
//! * **No shell, no arbitrary programs.** Every launch is an argv vector passed
//!   straight to [`std::process::Command`] — never a shell string. Editor ids
//!   come from the fixed [`EDITOR_SPECS`] allowlist; the frontend can never
//!   name a program, flag or argument. The target is always an absolute path
//!   (never option-like) and is passed as the final argv element.
//! * **Bounded discovery.** Availability checks only inspect `PATH` entries and
//!   the platform's Applications/Programs folders (macOS `.app` bundles, the
//!   Windows Programs/Program Files folders, and executable files on `PATH`).
//!   Nothing is executed during detection. Linux/Windows only consider
//!   executable files (`.exe` on Windows) so a `.cmd`/`.bat` shim is never
//!   offered as a CreateProcess target.
//! * **Clean errors.** Spawn failures and invalid targets return short strings
//!   with no environment or secret data; the spawned child's stdio is nulled
//!   and reaped on a detached thread so no zombie is left behind.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

/// One selectable open-in target reported to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenInEditor {
    /// Stable allowlisted id (`system`, `vscode`, `cursor`, `zed`, `sublime`).
    pub id: String,
    /// Human label (`System default`, `VS Code`, `Cursor`, …).
    pub label: String,
    /// True when the launcher can be started on this machine right now.
    pub available: bool,
}

/// Host platform for launch planning. Kept as a value (instead of `cfg!` at
/// the call site) so every platform's argv can be unit-tested on any host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Macos,
    Windows,
    Linux,
}

/// The platform this build is running on.
pub fn current_platform() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::Macos
    } else if cfg!(target_os = "windows") {
        Platform::Windows
    } else {
        Platform::Linux
    }
}

/// How a detected editor is launched. `Executable` is an absolute path that
/// was found during detection (never a frontend-supplied string).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launcher {
    /// macOS `open` / Linux `xdg-open` / Windows Explorer default handler.
    System,
    /// macOS bundled app opened with `open -a <bundle name>`.
    MacApp(&'static str),
    /// Resolved executable launched directly with the target as its only arg.
    Executable(PathBuf),
}

/// Fixed allowlist of editors this build can open files in.
struct EditorSpec {
    id: &'static str,
    label: &'static str,
    /// macOS `.app` bundle name (without `.app`) for `open -a`.
    mac_app: Option<&'static str>,
    /// Binary base name looked up on `PATH` (`.exe` added on Windows).
    cli: &'static str,
    /// Windows install paths relative to a Programs/Program Files folder.
    windows_apps: &'static [&'static str],
}

const EDITOR_SPECS: &[EditorSpec] = &[
    EditorSpec {
        id: "system",
        label: "System default",
        mac_app: None,
        cli: "",
        windows_apps: &[],
    },
    EditorSpec {
        id: "vscode",
        label: "VS Code",
        mac_app: Some("Visual Studio Code"),
        cli: "code",
        windows_apps: &[
            "Microsoft VS Code/Code.exe",
            "Programs/Microsoft VS Code/Code.exe",
        ],
    },
    EditorSpec {
        id: "cursor",
        label: "Cursor",
        mac_app: Some("Cursor"),
        cli: "cursor",
        windows_apps: &["cursor/Cursor.exe", "Programs/cursor/Cursor.exe"],
    },
    EditorSpec {
        id: "zed",
        label: "Zed",
        mac_app: Some("Zed"),
        cli: "zed",
        windows_apps: &["Zed/zed.exe", "Programs/Zed/zed.exe"],
    },
    EditorSpec {
        id: "sublime",
        label: "Sublime Text",
        mac_app: Some("Sublime Text"),
        cli: "subl",
        windows_apps: &[
            "Sublime Text/sublime_text.exe",
            "Sublime Text 3/sublime_text.exe",
        ],
    },
];

/// Directories inspected for installed editors on the current host. Built once
/// per command from the real environment; unit tests pass fixture directories.
#[derive(Debug, Default, Clone)]
pub struct Probe {
    /// `PATH` entries (files only; resolved executable paths are returned).
    pub path_dirs: Vec<PathBuf>,
    /// macOS Applications folders containing `<App>.app` bundles.
    pub app_dirs: Vec<PathBuf>,
    /// Windows install roots (`%LOCALAPPDATA%\Programs`, Program Files, …).
    pub program_dirs: Vec<PathBuf>,
}

/// One editor plus its resolved launcher. `launcher` is `None` when the editor
/// is not installed; `available` mirrors that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedEditor {
    pub id: &'static str,
    pub label: &'static str,
    pub available: bool,
    pub launcher: Option<Launcher>,
}

impl DetectedEditor {
    fn info(&self) -> OpenInEditor {
        OpenInEditor {
            id: self.id.to_owned(),
            label: self.label.to_owned(),
            available: self.available,
        }
    }
}

fn path_dirs_from_env() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default()
}

/// Build the real host probe for `platform` from the process environment.
pub fn host_probe(platform: Platform) -> Probe {
    let mut probe = Probe {
        path_dirs: path_dirs_from_env(),
        app_dirs: Vec::new(),
        program_dirs: Vec::new(),
    };
    match platform {
        Platform::Macos => {
            probe.app_dirs.push(PathBuf::from("/Applications"));
            probe.app_dirs.push(PathBuf::from("/System/Applications"));
            if let Some(home) = std::env::var_os("HOME") {
                probe
                    .app_dirs
                    .push(PathBuf::from(home).join("Applications"));
            }
        }
        Platform::Windows => {
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                probe
                    .program_dirs
                    .push(PathBuf::from(local).join("Programs"));
            }
            if let Some(program_files) = std::env::var_os("ProgramFiles") {
                probe.program_dirs.push(PathBuf::from(program_files));
            }
            if let Some(program_files_x86) = std::env::var_os("ProgramFiles(x86)") {
                probe.program_dirs.push(PathBuf::from(program_files_x86));
            }
        }
        Platform::Linux => {}
    }
    probe
}

/// True when `name` is an executable regular file inside one of `path_dirs`.
/// On Windows only real `.exe` files count: `.cmd`/`.bat` shims cannot be
/// launched directly by `CreateProcess` and would require a shell.
fn find_on_path(path_dirs: &[PathBuf], name: &str, platform: Platform) -> Option<PathBuf> {
    let file_names: Vec<String> = match platform {
        Platform::Windows => vec![format!("{name}.exe")],
        Platform::Macos | Platform::Linux => vec![name.to_owned()],
    };
    for dir in path_dirs {
        for file_name in &file_names {
            let candidate = dir.join(file_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Pure availability detection over explicit probe directories. The system
/// default handler is always available and comes first, followed by the fixed
/// editor order (VS Code, Cursor, Zed, Sublime Text).
pub fn detect_editors(platform: Platform, probe: &Probe) -> Vec<DetectedEditor> {
    EDITOR_SPECS
        .iter()
        .map(|spec| {
            if spec.id == "system" {
                return DetectedEditor {
                    id: spec.id,
                    label: spec.label,
                    available: true,
                    launcher: Some(Launcher::System),
                };
            }
            let launcher = match platform {
                Platform::Macos => {
                    let app = spec.mac_app.and_then(|app| {
                        probe
                            .app_dirs
                            .iter()
                            .find(|dir| dir.join(format!("{app}.app")).is_dir())
                            .map(|_| app)
                    });
                    match app {
                        Some(app) => Some(Launcher::MacApp(app)),
                        None => find_on_path(&probe.path_dirs, spec.cli, platform)
                            .map(Launcher::Executable),
                    }
                }
                Platform::Linux => {
                    find_on_path(&probe.path_dirs, spec.cli, platform).map(Launcher::Executable)
                }
                Platform::Windows => spec
                    .windows_apps
                    .iter()
                    .find_map(|relative| {
                        probe
                            .program_dirs
                            .iter()
                            .map(|dir| dir.join(relative))
                            .find(|path| path.is_file())
                    })
                    .or_else(|| find_on_path(&probe.path_dirs, spec.cli, platform))
                    .map(Launcher::Executable),
            };
            DetectedEditor {
                id: spec.id,
                label: spec.label,
                available: launcher.is_some(),
                launcher,
            }
        })
        .collect()
}

/// The public editor list for the current host (`open_in_editors` command).
pub fn list_open_in_editors() -> Vec<OpenInEditor> {
    let platform = current_platform();
    detect_editors(platform, &host_probe(platform))
        .into_iter()
        .map(|editor| editor.info())
        .collect()
}

fn is_known_editor(id: &str) -> bool {
    EDITOR_SPECS.iter().any(|spec| spec.id == id)
}

fn unknown_editor_error() -> String {
    "Unknown editor. Choose System default, VS Code, Cursor, Zed or Sublime Text.".to_owned()
}

/// Default editor id: the first installed app/CLI editor in allowlist order,
/// falling back to the system default handler when none is installed.
pub fn default_editor_id(detected: &[DetectedEditor]) -> &'static str {
    detected
        .iter()
        .find(|editor| editor.id != "system" && editor.available)
        .map(|editor| editor.id)
        .unwrap_or("system")
}

/// A workspace-contained target: the canonical absolute path, the normalized
/// workspace-relative path (`""` for the workspace root) and its kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceTarget {
    pub absolute: PathBuf,
    pub relative: String,
    pub is_dir: bool,
}

fn outside_error(raw: &str) -> String {
    format!("`{raw}` is outside the workspace; only workspace-relative paths can be opened.")
}

/// Resolve an optional workspace-relative path to a canonical target strictly
/// inside `root`. Omitted/blank/`.` paths resolve to the workspace root.
///
/// Rejects absolute paths, `..` components, root/prefix components and any
/// canonical target (including symlink escapes) that is not under the
/// canonical workspace root. Missing targets are clean errors.
pub fn resolve_workspace_target(root: &Path, raw: Option<&str>) -> Result<WorkspaceTarget, String> {
    let root =
        fs::canonicalize(root).map_err(|_| "The workspace folder is not available.".to_owned())?;
    let raw = raw.map(str::trim).unwrap_or("");
    let is_root = raw.is_empty() || raw == ".";
    let canonical = if is_root {
        root.clone()
    } else {
        let input = Path::new(raw);
        if input.is_absolute()
            || raw.starts_with('/')
            || raw.starts_with('\\')
            || input.components().any(|component| {
                matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(outside_error(raw));
        }
        let candidate = root.join(input);
        let canonical = fs::canonicalize(&candidate)
            .map_err(|_| format!("`{raw}` was not found in the workspace."))?;
        if !canonical.starts_with(&root) {
            return Err(outside_error(raw));
        }
        canonical
    };
    let relative = if is_root {
        String::new()
    } else {
        let relative = canonical
            .strip_prefix(&root)
            .map_err(|_| outside_error(raw))?;
        if relative.as_os_str().is_empty() {
            String::new()
        } else {
            opencode_core::normalize_path(relative)
        }
    };
    let metadata =
        fs::metadata(&canonical).map_err(|error| format!("Could not inspect `{raw}`: {error}"))?;
    Ok(WorkspaceTarget {
        absolute: canonical,
        relative,
        is_dir: metadata.is_dir(),
    })
}

/// A pure argv launch description: program plus arguments, never a shell
/// string. Built only from allowlisted editors and absolute workspace paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub program: OsString,
    pub args: Vec<OsString>,
}

impl LaunchPlan {
    fn new(program: impl Into<OsString>, args: impl IntoIterator<Item = OsString>) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().collect(),
        }
    }

    /// Lossy display form used by tests and error messages (never fed back to
    /// a process; actual launching uses the `OsString` argv).
    pub fn display(&self) -> String {
        let mut parts = vec![self.program.to_string_lossy().into_owned()];
        parts.extend(
            self.args
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned()),
        );
        parts.join(" ")
    }
}

fn system_open_plan(platform: Platform, target: &WorkspaceTarget) -> LaunchPlan {
    let absolute = target.absolute.as_os_str().to_os_string();
    match platform {
        Platform::Macos => {
            // `-t` opens a file with its default text editor; folders are
            // opened in Finder with plain `open <folder>`.
            if target.is_dir {
                LaunchPlan::new("open", [absolute])
            } else {
                LaunchPlan::new("open", [OsString::from("-t"), absolute])
            }
        }
        Platform::Linux => LaunchPlan::new("xdg-open", [absolute]),
        Platform::Windows => {
            // `explorer.exe <path>` opens a folder in Explorer and a file with
            // its associated app without going through cmd.exe.
            LaunchPlan::new("explorer", [absolute])
        }
    }
}

/// Build the argv for revealing `target` in the platform's file manager.
///
/// * macOS: `open -R <path>` selects a file/folder in Finder; the workspace
///   root opens with plain `open <root>`.
/// * Windows: `explorer /select,<path>` selects a file/folder; the root opens
///   with `explorer <root>`.
/// * Linux: `xdg-open` the containing folder (or the folder itself, never the
///   parent of the workspace root).
pub fn reveal_plan(platform: Platform, target: &WorkspaceTarget) -> LaunchPlan {
    let absolute = target.absolute.as_os_str().to_os_string();
    match platform {
        Platform::Macos => {
            if target.relative.is_empty() {
                LaunchPlan::new("open", [absolute])
            } else {
                LaunchPlan::new("open", [OsString::from("-R"), absolute])
            }
        }
        Platform::Windows => {
            if target.relative.is_empty() {
                LaunchPlan::new("explorer", [absolute])
            } else {
                LaunchPlan::new(
                    "explorer",
                    [OsString::from(format!(
                        "/select,{}",
                        target.absolute.to_string_lossy()
                    ))],
                )
            }
        }
        Platform::Linux => {
            let folder = if target.is_dir {
                target.absolute.clone()
            } else {
                target
                    .absolute
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| target.absolute.clone())
            };
            LaunchPlan::new("xdg-open", [folder.into_os_string()])
        }
    }
}

/// Build the argv for opening `target` in the selected editor. The editor id
/// must be in the fixed allowlist and an editor other than `system` must have
/// been detected as available; anything else is a clean error and no process
/// is ever started by this function.
pub fn launch_plan(
    platform: Platform,
    target: &WorkspaceTarget,
    editor_id: &str,
    detected: &[DetectedEditor],
) -> Result<LaunchPlan, String> {
    if !is_known_editor(editor_id) {
        return Err(unknown_editor_error());
    }
    if editor_id == "system" {
        return Ok(system_open_plan(platform, target));
    }
    let editor = detected
        .iter()
        .find(|candidate| candidate.id == editor_id)
        .ok_or_else(|| format!("{} is not available.", editor_id))?;
    if !editor.available {
        return Err(format!("{} is not installed.", editor.label));
    }
    let absolute = target.absolute.as_os_str().to_os_string();
    match &editor.launcher {
        Some(Launcher::MacApp(app)) => Ok(LaunchPlan::new(
            "open",
            [OsString::from("-a"), OsString::from(app), absolute],
        )),
        Some(Launcher::Executable(path)) => Ok(LaunchPlan::new(path.as_os_str(), [absolute])),
        Some(Launcher::System) | None => Err(format!("{} is not available.", editor.label)),
    }
}

/// Spawn a [`LaunchPlan`] without a shell, with inherited stdio nulled and a
/// detached reaper thread so the child never becomes a zombie.
fn spawn_plan(plan: &LaunchPlan) -> Result<(), String> {
    let mut command = Command::new(&plan.program);
    command
        .args(&plan.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(|error| {
        format!(
            "Could not launch `{}`: {error}",
            plan.program.to_string_lossy()
        )
    })?;
    // The launcher (`open`, `xdg-open`, `explorer`, editor CLI) normally exits
    // quickly after handing off; reap it off the request path.
    let _ = std::thread::Builder::new()
        .name("tc-open-in-reaper".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

/// Resolve, plan and spawn a reveal for `raw` inside `root` (or the root when
/// omitted). Blocks while spawning; callers run this on a worker thread.
pub fn reveal_in_file_manager(root: &Path, raw: Option<&str>) -> Result<(), String> {
    let platform = current_platform();
    let target = resolve_workspace_target(root, raw)?;
    let plan = reveal_plan(platform, &target);
    spawn_plan(&plan)
}

/// Validate the editor id (when given), resolve the workspace target, detect
/// installed editors, build the argv and spawn it. Blocks while spawning;
/// callers run this on a worker thread.
pub fn open_in_editor(root: &Path, raw: Option<&str>, editor: Option<&str>) -> Result<(), String> {
    let platform = current_platform();
    let requested = editor.map(str::trim).filter(|id| !id.is_empty());
    if requested.is_some_and(|id| !is_known_editor(id)) {
        return Err(unknown_editor_error());
    }
    let target = resolve_workspace_target(root, raw)?;
    let detected = detect_editors(platform, &host_probe(platform));
    let editor_id = requested.unwrap_or_else(|| default_editor_id(&detected));
    let plan = launch_plan(platform, &target, editor_id, &detected)?;
    spawn_plan(&plan)
}

/// Resolve a workspace target and return a small map of the installed editors
/// for diagnostics/tests without launching anything.
pub fn editor_availability(platform: Platform, probe: &Probe) -> HashMap<String, bool> {
    detect_editors(platform, probe)
        .into_iter()
        .map(|editor| (editor.id.to_owned(), editor.available))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn fixture_root() -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("temp root");
        fs::create_dir_all(root.path().join("src")).expect("src");
        fs::write(root.path().join("README.md"), "# Demo\n").expect("readme");
        fs::write(root.path().join("src/App.tsx"), "export {}\n").expect("app");
        root
    }

    fn target(root: &Path, raw: Option<&str>) -> WorkspaceTarget {
        resolve_workspace_target(root, raw).expect("resolve target")
    }

    fn detected(platform: Platform, probe: &Probe) -> Vec<DetectedEditor> {
        detect_editors(platform, probe)
    }

    fn probe_with(path_dirs: &[&Path], app_dirs: &[&Path], program_dirs: &[&Path]) -> Probe {
        Probe {
            path_dirs: path_dirs.iter().map(|dir| dir.to_path_buf()).collect(),
            app_dirs: app_dirs.iter().map(|dir| dir.to_path_buf()).collect(),
            program_dirs: program_dirs.iter().map(|dir| dir.to_path_buf()).collect(),
        }
    }

    fn empty_probe() -> Probe {
        Probe::default()
    }

    #[test]
    fn resolve_accepts_root_relative_files_and_folders() {
        let root = fixture_root();
        let canonical_root = fs::canonicalize(root.path()).expect("canonical root");

        let root_target = target(root.path(), None);
        assert_eq!(root_target.absolute, canonical_root);
        assert_eq!(root_target.relative, "");
        assert!(root_target.is_dir);

        for blank in [Some(""), Some("   "), Some(".")] {
            let resolved = target(root.path(), blank);
            assert_eq!(resolved.relative, "", "blank {blank:?} is the root");
            assert!(resolved.is_dir);
        }

        let file = target(root.path(), Some("src/App.tsx"));
        assert_eq!(file.relative, "src/App.tsx");
        assert_eq!(file.absolute, canonical_root.join("src/App.tsx"));
        assert!(!file.is_dir);

        let dir = target(root.path(), Some(" src "));
        assert_eq!(dir.relative, "src");
        assert!(dir.is_dir);
    }

    #[test]
    fn resolve_rejects_absolute_traversal_missing_and_outside_paths() {
        let root = fixture_root();
        let outside = tempfile::tempdir().expect("outside");
        fs::write(outside.path().join("secret.txt"), "secret").expect("secret");
        let outside_file = outside.path().join("secret.txt");
        let outside_str = outside_file.to_str().expect("utf8");

        for bad in [
            "/etc/passwd",
            outside_str,
            "../outside/secret.txt",
            "src/../../outside.txt",
            "..",
            "\\windows\\system32",
            "C:\\Windows\\System32",
        ] {
            let error = resolve_workspace_target(root.path(), Some(bad))
                .expect_err("outside path rejected");
            assert!(
                error.contains("outside the workspace") || error.contains("not found"),
                "bad {bad:?} -> {error}"
            );
        }

        let missing = resolve_workspace_target(root.path(), Some("src/nope.ts"))
            .expect_err("missing rejected");
        assert!(missing.contains("was not found"), "{missing}");

        let unavailable =
            resolve_workspace_target(&root.path().join("gone"), None).expect_err("root missing");
        assert!(unavailable.contains("not available"), "{unavailable}");

        // `..` is rejected even when it would stay inside the workspace.
        let parent = resolve_workspace_target(root.path(), Some("src/../README.md"))
            .expect_err("parent component rejected");
        assert!(parent.contains("outside the workspace"), "{parent}");
    }

    #[cfg(unix)]
    #[test]
    fn resolve_rejects_symlinks_escaping_the_workspace() {
        use std::os::unix::fs::symlink;
        let root = fixture_root();
        let outside = tempfile::tempdir().expect("outside");
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "top secret").expect("secret");
        symlink(&secret, root.path().join("src/escape.txt")).expect("symlink");
        symlink(outside.path(), root.path().join("escape-dir")).expect("dir symlink");

        for bad in ["src/escape.txt", "escape-dir", "escape-dir/secret.txt"] {
            let error = resolve_workspace_target(root.path(), Some(bad))
                .expect_err("escaping symlink rejected");
            assert!(error.contains("outside the workspace"), "{bad}: {error}");
        }

        // A symlink that stays inside the workspace resolves to its target.
        symlink(root.path().join("README.md"), root.path().join("link.md")).expect("inside link");
        let inside = target(root.path(), Some("link.md"));
        assert_eq!(inside.relative, "README.md");
    }

    #[test]
    fn detects_mac_apps_cli_fallbacks_and_missing_editors() {
        let apps = tempfile::tempdir().expect("apps");
        fs::create_dir_all(apps.path().join("Visual Studio Code.app")).expect("vscode app");
        fs::create_dir_all(apps.path().join("Zed.app")).expect("zed app");
        let bin = tempfile::tempdir().expect("bin");
        fs::write(bin.path().join("cursor"), "#!/bin/sh\n").expect("cursor cli");
        fs::write(bin.path().join("subl"), "#!/bin/sh\n").expect("subl cli");
        let probe = probe_with(&[bin.path()], &[apps.path()], &[]);

        let editors = detected(Platform::Macos, &probe);
        let by_id: HashMap<&str, &DetectedEditor> =
            editors.iter().map(|editor| (editor.id, editor)).collect();
        assert_eq!(
            editors.iter().map(|editor| editor.id).collect::<Vec<_>>(),
            vec!["system", "vscode", "cursor", "zed", "sublime"]
        );
        assert!(by_id["system"].available);
        assert_eq!(by_id["system"].launcher, Some(Launcher::System));
        assert_eq!(
            by_id["vscode"].launcher,
            Some(Launcher::MacApp("Visual Studio Code"))
        );
        assert_eq!(
            by_id["cursor"].launcher,
            Some(Launcher::Executable(bin.path().join("cursor")))
        );
        assert_eq!(by_id["zed"].launcher, Some(Launcher::MacApp("Zed")));
        assert_eq!(
            by_id["sublime"].launcher,
            Some(Launcher::Executable(bin.path().join("subl")))
        );
        // The CLI wins only when no .app bundle is installed.
        let cli_only = probe_with(&[bin.path()], &[], &[]);
        let editors = detected(Platform::Macos, &cli_only);
        let vscode = editors.iter().find(|e| e.id == "vscode").expect("vscode");
        assert!(!vscode.available);
        assert!(vscode.launcher.is_none());

        // No apps, no CLIs: only system default is available.
        let bare = detected(Platform::Macos, &empty_probe());
        assert_eq!(
            bare.iter()
                .filter(|e| e.available)
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            vec!["system"]
        );
        assert_eq!(default_editor_id(&bare), "system");
        // The first available IDE in allowlist order is the default.
        let with_apps = detected(Platform::Macos, &probe_with(&[], &[apps.path()], &[]));
        assert_eq!(default_editor_id(&with_apps), "vscode");
    }

    #[test]
    fn detects_linux_executables_and_ignores_directories() {
        let bin = tempfile::tempdir().expect("bin");
        fs::write(bin.path().join("code"), "#!/bin/sh\n").expect("code");
        fs::write(bin.path().join("zed"), "#!/bin/sh\n").expect("zed");
        fs::create_dir_all(bin.path().join("cursor")).expect("cursor dir, not executable");
        let probe = probe_with(&[bin.path()], &[], &[]);
        let editors = detected(Platform::Linux, &probe);
        let available: Vec<&str> = editors
            .iter()
            .filter(|editor| editor.available)
            .map(|editor| editor.id)
            .collect();
        assert_eq!(available, vec!["system", "vscode", "zed"]);
        let cursor = editors.iter().find(|e| e.id == "cursor").expect("cursor");
        assert!(!cursor.available);
        assert_eq!(default_editor_id(&editors), "vscode");

        let empty = detected(Platform::Linux, &empty_probe());
        assert_eq!(
            empty
                .iter()
                .filter(|e| e.available)
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            vec!["system"]
        );
    }

    #[test]
    fn detects_windows_program_files_and_exe_paths_without_cmd_shims() {
        let programs = tempfile::tempdir().expect("programs");
        fs::create_dir_all(programs.path().join("Microsoft VS Code")).expect("vscode dir");
        fs::write(
            programs.path().join("Microsoft VS Code/Code.exe"),
            "MZ fake",
        )
        .expect("code exe");
        let bin = tempfile::tempdir().expect("bin");
        fs::write(bin.path().join("cursor.exe"), "MZ fake").expect("cursor exe");
        // A .cmd shim alone is not a launchable CreateProcess target.
        fs::write(bin.path().join("code.cmd"), "@echo off\n").expect("code shim");
        let probe = probe_with(&[bin.path()], &[], &[programs.path()]);
        let editors = detected(Platform::Windows, &probe);
        let vscode = editors.iter().find(|e| e.id == "vscode").expect("vscode");
        assert!(vscode.available);
        assert_eq!(
            vscode.launcher,
            Some(Launcher::Executable(
                programs.path().join("Microsoft VS Code/Code.exe")
            ))
        );
        let cursor = editors.iter().find(|e| e.id == "cursor").expect("cursor");
        assert_eq!(
            cursor.launcher,
            Some(Launcher::Executable(bin.path().join("cursor.exe")))
        );
        let zed = editors.iter().find(|e| e.id == "zed").expect("zed");
        assert!(!zed.available);

        // `code.exe` on PATH is offered when no Program Files install exists.
        let path_only = probe_with(&[bin.path()], &[], &[]);
        let editors = detected(Platform::Windows, &path_only);
        let vscode = editors.iter().find(|e| e.id == "vscode").expect("vscode");
        assert!(!vscode.available, "only a .cmd shim exists for code");
        let cursor = editors.iter().find(|e| e.id == "cursor").expect("cursor");
        assert!(cursor.available);
    }

    #[test]
    fn system_open_plans_are_platform_specific_and_argv_only() {
        let root = fixture_root();
        let canonical_root = fs::canonicalize(root.path()).expect("canonical");
        let file = target(root.path(), Some("README.md"));
        let dir = target(root.path(), Some("src"));
        let root_target = target(root.path(), None);
        let readme = canonical_root.join("README.md");

        // macOS: `open -t <file>`, plain `open <dir|root>`.
        let mac_file = launch_plan(Platform::Macos, &file, "system", &[]).expect("mac file");
        assert_eq!(mac_file.program, "open");
        assert_eq!(
            mac_file.args,
            vec![OsString::from("-t"), readme.clone().into_os_string()]
        );
        let mac_dir = launch_plan(Platform::Macos, &dir, "system", &[]).expect("mac dir");
        assert_eq!(
            mac_dir.args,
            vec![canonical_root.join("src").into_os_string()]
        );
        let mac_root = launch_plan(Platform::Macos, &root_target, "system", &[]).expect("mac root");
        assert_eq!(mac_root.args, vec![canonical_root.clone().into_os_string()]);

        // Linux: xdg-open <abs>.
        let linux = launch_plan(Platform::Linux, &file, "system", &[]).expect("linux");
        assert_eq!(linux.program, "xdg-open");
        assert_eq!(linux.args, vec![readme.clone().into_os_string()]);

        // Windows: explorer <abs> without cmd.exe.
        let windows = launch_plan(Platform::Windows, &file, "system", &[]).expect("windows");
        assert_eq!(windows.program, "explorer");
        assert_eq!(windows.args, vec![readme.into_os_string()]);
    }

    #[test]
    fn editor_plans_use_detected_launchers_and_reject_unknown_or_missing() {
        let root = fixture_root();
        let canonical_root = fs::canonicalize(root.path()).expect("canonical");
        let file = target(root.path(), Some("README.md"));
        let readme = canonical_root.join("README.md").into_os_string();

        let apps = tempfile::tempdir().expect("apps");
        fs::create_dir_all(apps.path().join("Visual Studio Code.app")).expect("vscode app");
        let bin = tempfile::tempdir().expect("bin");
        fs::write(bin.path().join("cursor"), "#!/bin/sh\n").expect("cursor");
        let probe = probe_with(&[bin.path()], &[apps.path()], &[]);
        let editors = detected(Platform::Macos, &probe);

        let vscode = launch_plan(Platform::Macos, &file, "vscode", &editors).expect("vscode plan");
        assert_eq!(vscode.program, "open");
        assert_eq!(
            vscode.args,
            vec![
                OsString::from("-a"),
                OsString::from("Visual Studio Code"),
                readme.clone()
            ]
        );
        let cursor = launch_plan(Platform::Macos, &file, "cursor", &editors).expect("cursor plan");
        assert_eq!(
            cursor.program.as_os_str(),
            bin.path().join("cursor").as_os_str()
        );
        assert_eq!(cursor.args, vec![readme.clone()]);

        // The target is always the final argv element and is always absolute
        // (never option-like), so an option-looking name cannot become a flag.
        let odd = target(root.path(), Some("src"));
        assert!(odd.absolute.is_absolute());

        // Unknown ids and uninstalled editors never produce a plan.
        let error = launch_plan(Platform::Macos, &file, "rm -rf /", &editors)
            .expect_err("unknown editor rejected");
        assert!(error.contains("Unknown editor"), "{error}");
        let error = launch_plan(Platform::Macos, &file, "zed", &editors)
            .expect_err("missing editor rejected");
        assert!(error.contains("not installed"), "{error}");
        let error = launch_plan(Platform::Macos, &file, "vscode", &[])
            .expect_err("editor not detected rejected");
        assert!(error.contains("not available"), "{error}");

        // Linux detected CLI plans run the resolved binary with the absolute path.
        let linux_bin = tempfile::tempdir().expect("linux bin");
        fs::write(linux_bin.path().join("code"), "#!/bin/sh\n").expect("code");
        let linux_probe = probe_with(&[linux_bin.path()], &[], &[]);
        let linux_editors = detected(Platform::Linux, &linux_probe);
        let plan = launch_plan(Platform::Linux, &file, "vscode", &linux_editors)
            .expect("linux vscode plan");
        assert_eq!(
            plan.program.as_os_str(),
            linux_bin.path().join("code").as_os_str()
        );
        assert_eq!(plan.args, vec![readme]);
    }

    #[test]
    fn reveal_plans_select_the_target_on_mac_and_windows_and_open_the_parent_on_linux() {
        let root = fixture_root();
        let canonical_root = fs::canonicalize(root.path()).expect("canonical");
        let file = target(root.path(), Some("src/App.tsx"));
        let dir = target(root.path(), Some("src"));
        let root_target = target(root.path(), None);
        let app = canonical_root.join("src/App.tsx");
        let src = canonical_root.join("src");

        // macOS: `open -R <path>` for files/folders, `open <root>` for the root.
        let mac_file = reveal_plan(Platform::Macos, &file);
        assert_eq!(mac_file.program, "open");
        assert_eq!(
            mac_file.args,
            vec![OsString::from("-R"), app.clone().into_os_string()]
        );
        let mac_dir = reveal_plan(Platform::Macos, &dir);
        assert_eq!(
            mac_dir.args,
            vec![OsString::from("-R"), src.clone().into_os_string()]
        );
        let mac_root = reveal_plan(Platform::Macos, &root_target);
        assert_eq!(mac_root.args, vec![canonical_root.clone().into_os_string()]);

        // Windows: `explorer /select,<path>` for entries, `explorer <root>` for the root.
        let win_file = reveal_plan(Platform::Windows, &file);
        assert_eq!(win_file.program, "explorer");
        assert_eq!(
            win_file.args,
            vec![OsString::from(format!("/select,{}", app.to_string_lossy()))]
        );
        let win_root = reveal_plan(Platform::Windows, &root_target);
        assert_eq!(win_root.args, vec![canonical_root.clone().into_os_string()]);

        // Linux: xdg-open the containing folder for a file; the folder itself
        // for a directory; the workspace root for the root (never its parent).
        let linux_file = reveal_plan(Platform::Linux, &file);
        assert_eq!(linux_file.program, "xdg-open");
        assert_eq!(linux_file.args, vec![src.clone().into_os_string()]);
        let linux_dir = reveal_plan(Platform::Linux, &dir);
        assert_eq!(linux_dir.args, vec![src.into_os_string()]);
        let linux_root = reveal_plan(Platform::Linux, &root_target);
        assert_eq!(linux_root.args, vec![canonical_root.into_os_string()]);
    }

    #[test]
    fn runtime_entry_points_reject_unsafe_input_before_spawning_anything() {
        let root = fixture_root();
        let outside = tempfile::tempdir().expect("outside");
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "secret").expect("secret");
        let secret_str = secret.to_str().expect("utf8");

        let error = reveal_in_file_manager(root.path(), Some("../outside.txt"))
            .expect_err("traversal rejected before spawn");
        assert!(error.contains("outside the workspace"), "{error}");
        let error = reveal_in_file_manager(root.path(), Some(secret_str))
            .expect_err("absolute rejected before spawn");
        assert!(error.contains("outside the workspace"), "{error}");
        let error = open_in_editor(root.path(), Some("README.md"), Some("rm -rf /"))
            .expect_err("unknown editor rejected before spawn");
        assert!(error.contains("Unknown editor"), "{error}");
        let plain = "not a command; $(echo pwned)";
        let error = open_in_editor(root.path(), Some("README.md"), Some(plain))
            .expect_err("arbitrary program rejected before spawn");
        assert!(error.contains("Unknown editor"), "{error}");
        assert!(!error.contains("pwned"), "input not echoed: {error}");
        assert!(!error.contains("rm -rf"), "input not echoed: {error}");
        // Missing target is a clean error too and never reaches a spawn.
        let error = open_in_editor(root.path(), Some("src/missing.ts"), Some("system"))
            .expect_err("missing target rejected before spawn");
        assert!(error.contains("was not found"), "{error}");
    }

    #[test]
    fn editor_availability_map_matches_detection() {
        let bin = tempfile::tempdir().expect("bin");
        fs::write(bin.path().join("zed"), "#!/bin/sh\n").expect("zed");
        let probe = probe_with(&[bin.path()], &[], &[]);
        let map = editor_availability(Platform::Linux, &probe);
        assert_eq!(map.get("system"), Some(&true));
        assert_eq!(map.get("zed"), Some(&true));
        assert_eq!(map.get("vscode"), Some(&false));
        assert_eq!(map.get("cursor"), Some(&false));
        assert_eq!(map.get("sublime"), Some(&false));
        assert_eq!(map.len(), 5, "fixed allowlist only");
    }

    #[cfg(unix)]
    #[test]
    fn spawn_plan_runs_a_real_argv_only_process_and_reports_missing_programs() {
        // `/usr/bin/true` is a harmless real spawn: no shell, no UI, exits 0.
        spawn_plan(&LaunchPlan::new(
            "/usr/bin/true",
            std::iter::empty::<OsString>(),
        ))
        .expect("spawning /usr/bin/true succeeds");
        let error = spawn_plan(&LaunchPlan::new(
            "/nonexistent/truongcode-missing-editor",
            [OsString::from("/tmp")],
        ))
        .expect_err("missing program is a clean error");
        assert!(error.contains("Could not launch"), "{error}");
    }

    #[test]
    fn launch_plan_display_is_readable_for_diagnostics() {
        let root = fixture_root();
        let file = target(root.path(), Some("README.md"));
        let plan = launch_plan(Platform::Macos, &file, "system", &[]).expect("plan");
        let shown = plan.display();
        assert!(shown.starts_with("open -t "), "{shown}");
        assert!(shown.ends_with("README.md"), "{shown}");
        assert!(
            !shown.contains("sh -c") && !shown.contains("/bin/sh"),
            "{shown}"
        );
    }
}
