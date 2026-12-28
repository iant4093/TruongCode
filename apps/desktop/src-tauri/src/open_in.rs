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
//! * **No shell, no arbitrary programs.** Editors receive argv directly via
//!   [`std::process::Command`]. Windows Explorer selects files using shell
//!   item IDs, without invoking their default application. Editor ids
//!   come from the fixed `EDITOR_SPECS` allowlist; the frontend can never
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

#[cfg(any(windows, test))]
mod selection;
pub(crate) mod terminal;

/// An optional status for launches whose last step could not be confirmed.
/// Ordinary launches retain the existing null wire response.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchNotice {
    /// A third-party file manager may have opened a folder without selecting the item.
    SelectionUnconfirmed,
}

/// One selectable open-in target reported to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenInEditor {
    /// Stable editor id, or a terminal id for clients requesting both lists.
    pub id: String,
    /// Human label (`System default`, `VS Code`, `Cursor`, …).
    pub label: String,
    /// True when the launcher can be started on this machine right now.
    pub available: bool,
}

pub(crate) const PROJECT_UNAVAILABLE: &str =
    "Could not open this file with its project. Check the editor and reopen the file.";

/// A viewer can name its own file and an installed editor. The project
/// directory and launch arguments come exclusively from the host.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ProjectEditor {
    pub ticket: uuid::Uuid,
    pub path: String,
    pub editor: String,
    pub expected_workspace: String,
}

pub(crate) fn project_editor(id: &str) -> bool {
    matches!(id, "vscode" | "cursor" | "zed")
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
    /// macOS `open` / Linux `xdg-open` / Windows Explorer.
    System,
    /// macOS bundled app opened with `open -a <bundle name>`.
    MacApp(&'static str),
    /// Resolved executable launched directly with literal path arguments.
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
        windows_apps: &["Zed/Zed.exe", "Programs/Zed/Zed.exe", "Zed/bin/Zed.exe"],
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

fn find_on_path(path_dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    path_dirs
        .iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

fn local_editor_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return false;
        }
    }
    path.is_absolute()
}

/// A portable installation may add only its bin directory to PATH. Find
/// the known GUI executable beside that directory, never read or execute a
/// batch file, and never use the process current directory for discovery.
fn windows_editor(spec: &EditorSpec, probe: &Probe, root: Option<&Path>) -> Option<PathBuf> {
    // Keep looking after an unusable candidate. In particular a home-directory
    // workspace can contain LOCALAPPDATA, but not a separate machine install.
    let usable = |candidate: &Path| {
        candidate.is_file()
            && root.is_none_or(|root| verified_windows_program(candidate, root).is_ok())
    };
    let gui = match spec.id {
        "vscode" => "Code.exe",
        "cursor" => "Cursor.exe",
        "zed" => "Zed.exe",
        "sublime" => "sublime_text.exe",
        _ => return None,
    };
    for dir in probe
        .program_dirs
        .iter()
        .filter(|dir| local_editor_path(dir))
    {
        for relative in spec.windows_apps {
            let candidate = dir.join(relative);
            if usable(&candidate) {
                return Some(candidate);
            }
        }
    }
    for dir in probe.path_dirs.iter().filter(|dir| local_editor_path(dir)) {
        let cli = dir.join(format!("{}.exe", spec.cli));
        let in_bin = dir
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("bin"));
        if in_bin && (cli.is_file() || dir.join(format!("{}.cmd", spec.cli)).is_file()) {
            if let Some(sibling) = dir
                .parent()
                .map(|base| base.join(gui))
                .filter(|p| usable(p))
            {
                return Some(sibling);
            }
        }
        if usable(&cli) {
            return Some(cli);
        }
        let native = dir.join(gui);
        if usable(&native) {
            return Some(native);
        }
    }
    None
}

/// Pure availability detection over explicit probe directories. The system
/// default handler is always available and comes first, followed by the fixed
/// editor order (VS Code, Cursor, Zed, Sublime Text).
pub fn detect_editors(platform: Platform, probe: &Probe) -> Vec<DetectedEditor> {
    detect_for_workspace(platform, probe, None)
}

fn detect_for_workspace(
    platform: Platform,
    probe: &Probe,
    root: Option<&Path>,
) -> Vec<DetectedEditor> {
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
                        None => find_on_path(&probe.path_dirs, spec.cli).map(Launcher::Executable),
                    }
                }
                Platform::Linux => {
                    find_on_path(&probe.path_dirs, spec.cli).map(Launcher::Executable)
                }
                Platform::Windows => windows_editor(spec, probe, root).map(Launcher::Executable),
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
pub fn list_open_in_editors(root: &Path) -> Vec<OpenInEditor> {
    let platform = current_platform();
    detect_for_workspace(platform, &host_probe(platform), Some(root))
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
    // Keep the free-form resolver's historic treatment of whitespace. File
    // rows and launch requests already carry literal, workspace-relative paths.
    resolve_literal(root, raw.map(str::trim))
}

fn resolve_literal(root: &Path, raw: Option<&str>) -> Result<WorkspaceTarget, String> {
    let root =
        fs::canonicalize(root).map_err(|_| "The workspace folder is not available.".to_owned())?;
    let raw = raw.unwrap_or("");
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
        #[cfg(windows)]
        opencode_tools::path_guard::validate_windows_input(input, &root)
            .map_err(|_| outside_error(raw))?;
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

// Launch Services may treat a directory as an application or document.
// Keep known packages on the selection path even if their metadata is
// incomplete. NSWorkspace also recognizes registered custom package types.
fn macos_package(target: &WorkspaceTarget) -> bool {
    if !target.is_dir {
        return false;
    }
    let path = &target.absolute;
    if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
        if matches!(
            ext.to_ascii_lowercase().as_str(),
            "app"
                | "appex"
                | "bundle"
                | "pkg"
                | "mpkg"
                | "plugin"
                | "prefpane"
                | "workflow"
                | "action"
                | "scptd"
                | "service"
                | "osax"
                | "wdgt"
                | "saver"
                | "qlgenerator"
                | "xcodeproj"
                | "xcworkspace"
                | "playground"
                | "framework"
                | "kext"
                | "xpc"
                | "component"
                | "mdimporter"
                | "importer"
                | "vst"
                | "vst3"
                | "au"
                | "rtfd"
                | "pages"
                | "numbers"
                | "key"
        ) {
            return true;
        }
    }
    #[cfg(target_os = "macos")]
    {
        let Some(path) = path.to_str() else {
            return true;
        };
        objc2::rc::autoreleasepool(|_| {
            objc2_app_kit::NSWorkspace::sharedWorkspace()
                .isFilePackageAtPath(&objc2_foundation::NSString::from_str(path))
        })
    }
    #[cfg(not(target_os = "macos"))]
    false
}

fn system_open_plan(platform: Platform, target: &WorkspaceTarget) -> LaunchPlan {
    let absolute = target.absolute.as_os_str().to_os_string();
    match platform {
        Platform::Macos => {
            // `-t` opens a file with its default text editor; folders are
            // opened in Finder with plain `open <folder>`.
            if macos_package(target) {
                LaunchPlan::new("open", [OsString::from("-R"), absolute])
            } else if target.is_dir {
                LaunchPlan::new("open", [absolute])
            } else {
                LaunchPlan::new("open", [OsString::from("-t"), absolute])
            }
        }
        Platform::Linux => LaunchPlan::new("xdg-open", [absolute]),
        Platform::Windows => {
            // Logical Explorer destination. The Windows entry point uses
            // shell item IDs for files, never an association launch.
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
            if target.relative.is_empty() && !macos_package(target) {
                LaunchPlan::new("open", [absolute])
            } else {
                LaunchPlan::new("open", [OsString::from("-R"), absolute])
            }
        }
        Platform::Windows => {
            if target.relative.is_empty() {
                LaunchPlan::new("explorer", [absolute])
            } else {
                let mut select = OsString::from("/select,");
                select.push(&target.absolute);
                LaunchPlan::new("explorer", [select])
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

/// All three supported IDEs accept a folder followed by a file. Retain
/// separate argv entries even for whitespace, Unicode and shell punctuation.
fn project_plan(
    platform: Platform,
    root: &WorkspaceTarget,
    file: &WorkspaceTarget,
    editor: &str,
    detected: &[DetectedEditor],
) -> Result<LaunchPlan, String> {
    if !project_editor(editor)
        || !root.is_dir
        || !root.relative.is_empty()
        || file.is_dir
        || !root.absolute.is_absolute()
        || !file.absolute.starts_with(&root.absolute)
        || file.absolute == root.absolute
    {
        return Err(PROJECT_UNAVAILABLE.into());
    }
    let mut plan = launch_plan(platform, file, editor, detected)?;
    if platform == Platform::Macos && plan.program == "open" {
        plan.program = OsString::from("/usr/bin/open");
    }
    let file_arg = plan.args.pop().ok_or(PROJECT_UNAVAILABLE)?;
    plan.args.push(root.absolute.as_os_str().to_owned());
    plan.args.push(file_arg);
    Ok(plan)
}

fn skip_launcher_env(name: &std::ffi::OsStr) -> bool {
    name.eq_ignore_ascii_case("ELECTRON_RUN_AS_NODE")
        || name.eq_ignore_ascii_case("OPENCODE_RS_DB")
        || name
            .to_string_lossy()
            .to_ascii_uppercase()
            .ends_with("_API_KEY")
}

fn launcher_command(plan: &LaunchPlan) -> Command {
    let mut command = Command::new(&plan.program);
    // An Electron editor started from an embedded terminal should launch
    // its GUI instead of interpreting the workspace file as a Node script.
    command.env_remove("ELECTRON_RUN_AS_NODE");
    for (name, _) in std::env::vars_os() {
        if skip_launcher_env(&name) {
            command.env_remove(name);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW for CLI wrappers
    }
    command
        .args(&plan.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Spawn a [`LaunchPlan`] without a shell, with inherited stdio nulled and a
/// detached reaper thread so the child never becomes a zombie.
fn spawn_plan(plan: &LaunchPlan) -> Result<(), String> {
    spawn_launcher(plan, launcher_command(plan))
}

fn spawn_launcher(plan: &LaunchPlan, mut command: Command) -> Result<(), String> {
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

// Use the OS directory directly. A browser URL must never start a program
// found through a project-controlled PATH, CWD or environment variable.
#[cfg(windows)]
fn browser_explorer() -> Result<PathBuf, String> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;

    const UNAVAILABLE: &str = "Could not find Windows Explorer.";
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: The writable UTF-16 slice has the advertised length, including
    // room for a terminator. On success the returned count excludes that NUL.
    let len =
        unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(UNAVAILABLE.to_owned());
    }
    let directory = PathBuf::from(OsString::from_wide(&buffer[..len]));
    if !local_editor_path(&directory) {
        return Err(UNAVAILABLE.to_owned());
    }
    let root = fs::canonicalize(directory).map_err(|_| UNAVAILABLE)?;
    let explorer = root.join("explorer.exe");
    let verified = fs::canonicalize(&explorer).map_err(|_| UNAVAILABLE)?;
    if !local_editor_path(&verified)
        || !verified.is_file()
        || verified.parent() != Some(root.as_path())
        || !verified
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("explorer.exe"))
    {
        return Err(UNAVAILABLE.to_owned());
    }
    Ok(verified)
}

fn browser_page_plan(url: &tauri::Url) -> Result<LaunchPlan, String> {
    let url = crate::browser::validate_external_browser_url(url.as_str())
        .map_err(|_| "Only https:// or local http:// pages can open externally.")?;
    let (name, args) =
        crate::browser::external_open_plan(&url, cfg!(target_os = "linux"), cfg!(windows));
    let program = match name.as_str() {
        #[cfg(windows)]
        "explorer" => browser_explorer()?,
        #[cfg(not(windows))]
        "open" | "xdg-open" => PathBuf::from("/usr/bin").join(name),
        _ => return Err("The system browser launcher is unavailable.".to_owned()),
    };
    Ok(LaunchPlan::new(
        program,
        args.into_iter().map(OsString::from),
    ))
}

pub(crate) fn open_browser_page(url: &tauri::Url) -> Result<(), String> {
    spawn_plan(&browser_page_plan(url)?)
        .map_err(|_| "Could not open the system browser.".to_owned())
}

/// Refuse a local code.exe planted in a project, including a PATH entry
/// outside the project pointing into it through a junction. Canonical names
/// must still identify the executable that was originally allowlisted.
fn verified_windows_program(program: &Path, root: &Path) -> Result<PathBuf, String> {
    let rejected = || "Choose an installed application outside the workspace.".to_owned();
    if !local_editor_path(program)
        || !program
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(rejected());
    }
    let resolved = fs::canonicalize(program).map_err(|_| rejected())?;
    let workspace = fs::canonicalize(root).map_err(|_| rejected())?;
    if !local_editor_path(&resolved)
        || !resolved.is_file()
        || resolved.starts_with(workspace)
        || !resolved
            .file_name()
            .zip(program.file_name())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
    {
        return Err(rejected());
    }
    Ok(resolved)
}

/// Explorer and several native editors reject Rust's verbatim (\\?\)
/// paths. Reuse the shell's local-drive and canonical identity checks
/// before handing them a normal Win32 spelling.
#[cfg(windows)]
fn windows_target(target: &WorkspaceTarget) -> Result<WorkspaceTarget, String> {
    Ok(WorkspaceTarget {
        absolute: verified_windows_path(&target.absolute)?,
        ..target.clone()
    })
}

#[cfg(windows)]
pub(crate) fn verified_windows_path(path: &Path) -> Result<PathBuf, String> {
    let absolute = opencode_tools::bash::windows_shell_directory(path)
        .map_err(|_| "Open in requires a verified local Windows path.".to_owned())?;
    if absolute.components().any(|component| {
        matches!(component, Component::Normal(name) if name.to_string_lossy().contains(':'))
    }) {
        return Err("Cannot open an alternate data stream.".to_owned());
    }
    Ok(absolute)
}

/// A shell namespace folder can have a special meaning to Explorer.
/// Files (including shortcuts and scripts) must only ever be selected.
#[cfg(any(windows, test))]
fn windows_select_item(target: &WorkspaceTarget, reveal: bool) -> bool {
    !target.is_dir
        || (reveal && !target.relative.is_empty())
        || target
            .absolute
            .file_name()
            .is_some_and(|name| name.to_string_lossy().contains(".{"))
}

#[cfg(windows)]
fn windows_explorer(
    root: &Path,
    target: &WorkspaceTarget,
    reveal: bool,
) -> Result<Option<LaunchNotice>, String> {
    if windows_select_item(target, reveal) {
        return select_windows_item(root, &target.absolute);
    }
    open_windows_item(root, &target.absolute).map(|()| None)
}

/// Hand an already verified folder or previewable download to the trusted
/// Explorer executable. Untrusted workspace files use selection only.
#[cfg(windows)]
pub(crate) fn open_windows_item(root: &Path, path: &Path) -> Result<(), String> {
    let windows = std::env::var_os("SystemRoot")
        .ok_or_else(|| "Could not find Windows Explorer.".to_owned())?;
    let explorer = verified_windows_program(&PathBuf::from(windows).join("explorer.exe"), root)?;
    spawn_plan(&LaunchPlan::new(explorer, [path.as_os_str().to_owned()]))
}

/// Select an item by its binary shell ID. No command-line parsing, shortcut
/// resolution or file association is involved, even for paths with commas.
#[cfg(windows)]
pub(crate) fn select_windows_item(
    root: &Path,
    path: &Path,
) -> Result<Option<LaunchNotice>, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows_sys::Win32::UI::Shell::{
        ILClone, ILCreateFromPathW, ILFindLastID, ILFree, ILRemoveLastID,
        SHOpenFolderAndSelectItems,
    };

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let error = || "Could not select the workspace item in Windows Explorer.".to_owned();
    // SAFETY: The path is NUL-terminated. Parent and full ID lists are
    // independently allocated. The last item borrows full until selection
    // returns. Free each list once and balance successful COM initialization.
    let status = unsafe {
        let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        if hr < 0 && hr != RPC_E_CHANGED_MODE {
            return Err(error());
        }
        let full = ILCreateFromPathW(wide.as_ptr());
        let mut status = None;
        if !full.is_null() {
            let parent = ILClone(full);
            if !parent.is_null() {
                if ILRemoveLastID(parent) != 0 {
                    let item = ILFindLastID(full).cast_const();
                    if !item.is_null() {
                        status = Some(SHOpenFolderAndSelectItems(parent, 1, &item, 0));
                    }
                }
                ILFree(parent);
            }
            ILFree(full);
        }
        if hr >= 0 {
            CoUninitialize();
        }
        status
    };
    selection::outcome(status, || selection::alternative(root, path))
}

/// Discovery may take long enough for an item to move, be replaced or
/// become a symlink. Preserve both the literal request and physical target.
pub(crate) struct Prepared {
    root: PathBuf,
    raw: Option<String>,
    target: WorkspaceTarget,
    identity: String,
    editor: Option<(&'static str, Vec<DetectedEditor>)>,
}

const ITEM_CHANGED: &str = "The selected item changed. Open the menu again.";

impl Prepared {
    fn check(&self) -> Result<(), String> {
        let current = resolve_literal(&self.root, self.raw.as_deref()).map_err(|_| ITEM_CHANGED)?;
        if current != self.target
            || crate::file_identity::stamp(&current.absolute, current.is_dir, true).as_deref()
                != Some(self.identity.as_str())
        {
            return Err(ITEM_CHANGED.to_owned());
        }
        Ok(())
    }

    pub(crate) fn launch_project(self) -> Result<(), String> {
        let root = resolve_literal(&self.root, None)?;
        if current_platform() == Platform::Macos && macos_package(&root) {
            return Err(PROJECT_UNAVAILABLE.into());
        }
        let (editor, detected) = self.editor.as_ref().ok_or(PROJECT_UNAVAILABLE)?;
        #[cfg(windows)]
        let (root, file) = (windows_target(&root)?, windows_target(&self.target)?);
        #[cfg(not(windows))]
        let file = self.target.clone();
        let plan = project_plan(current_platform(), &root, &file, editor, detected)?;
        #[cfg(windows)]
        let plan = LaunchPlan::new(
            verified_windows_program(Path::new(&plan.program), &self.root)?,
            plan.args,
        );
        #[cfg(not(windows))]
        {
            let program = Path::new(&plan.program)
                .canonicalize()
                .map_err(|_| PROJECT_UNAVAILABLE)?;
            if !program.is_file() || program.starts_with(&root.absolute) {
                return Err(PROJECT_UNAVAILABLE.into());
            }
        }
        self.check()?;
        spawn_plan(&plan)
    }

    pub(crate) fn launch(self) -> Result<Option<LaunchNotice>, String> {
        self.check()?;
        let target = self.target;
        #[cfg(windows)]
        let target = windows_target(&target)?;
        let Some((editor_id, detected)) = self.editor else {
            #[cfg(windows)]
            return windows_explorer(&self.root, &target, true);
            #[cfg(not(windows))]
            return spawn_plan(&reveal_plan(current_platform(), &target)).map(|()| None);
        };
        #[cfg(windows)]
        if editor_id == "system" {
            return windows_explorer(&self.root, &target, false);
        }
        let plan = launch_plan(current_platform(), &target, editor_id, &detected)?;
        #[cfg(windows)]
        let plan = LaunchPlan::new(
            verified_windows_program(Path::new(&plan.program), &self.root)?,
            plan.args,
        );
        spawn_plan(&plan).map(|()| None)
    }
}

pub(crate) fn prepare_reveal(root: &Path, raw: Option<&str>) -> Result<Prepared, String> {
    let target = resolve_literal(root, raw)?;
    let identity =
        crate::file_identity::stamp(&target.absolute, target.is_dir, true).ok_or(ITEM_CHANGED)?;
    Ok(Prepared {
        root: root.to_owned(),
        raw: raw.map(str::to_owned),
        target,
        identity,
        editor: None,
    })
}

pub(crate) fn prepare_project_editor(
    root: &Path,
    path: &str,
    editor: &str,
) -> Result<Prepared, String> {
    if !project_editor(editor) {
        return Err(PROJECT_UNAVAILABLE.into());
    }
    let prepared = prepare_editor(root, Some(path), Some(editor))?;
    if prepared.target.is_dir || prepared.target.relative != path {
        return Err(PROJECT_UNAVAILABLE.into());
    }
    Ok(prepared)
}

pub(crate) fn prepare_editor(
    root: &Path,
    raw: Option<&str>,
    editor: Option<&str>,
) -> Result<Prepared, String> {
    let platform = current_platform();
    let requested = editor.map(str::trim).filter(|id| !id.is_empty());
    if requested.is_some_and(|id| !is_known_editor(id)) {
        return Err(unknown_editor_error());
    }
    let mut plan = prepare_reveal(root, raw)?;
    let detected = detect_for_workspace(platform, &host_probe(platform), Some(root));
    let editor_id = match requested {
        Some(requested) => detected
            .iter()
            .find(|entry| entry.id == requested)
            .map(|entry| entry.id)
            .ok_or_else(unknown_editor_error)?,
        None => default_editor_id(&detected),
    };
    plan.editor = Some((editor_id, detected));
    Ok(plan)
}

/// Resolve and reveal a verified workspace item without a shell.
pub fn reveal_in_file_manager(
    root: &Path,
    raw: Option<&str>,
) -> Result<Option<LaunchNotice>, String> {
    prepare_reveal(root, raw)?.launch()
}

/// Resolve and open a verified workspace item in an allowlisted editor.
pub fn open_in_editor(
    root: &Path,
    raw: Option<&str>,
    editor: Option<&str>,
) -> Result<Option<LaunchNotice>, String> {
    prepare_editor(root, raw, editor)?.launch()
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

    #[test]
    fn browser_launcher_uses_absolute_program_single_address_and_scrubbed_environment() {
        use std::ffi::OsStr;
        for raw in [
            "https://example.invalid/--args?a=1&b=2#anchor",
            "http://localhost:8080/a%20b?x=%22&run=-flag",
        ] {
            let url = tauri::Url::parse(raw).expect("fixture");
            let plan = browser_page_plan(&url).expect("web address");
            let command = launcher_command(&plan);
            assert!(Path::new(command.get_program()).is_absolute());
            assert_eq!(command.get_args().collect::<Vec<_>>(), [OsStr::new(raw)]);
            assert!(command
                .get_envs()
                .any(|(key, value)| key == "ELECTRON_RUN_AS_NODE" && value.is_none()));
            assert!(command
                .get_envs()
                .all(|(key, value)| !skip_launcher_env(key) || value.is_none()));
            assert!(skip_launcher_env(OsStr::new("SYNTHETIC_api_key")));
            assert!(skip_launcher_env(OsStr::new("Opencode_RS_dB")));
            assert!(!skip_launcher_env(OsStr::new("OPENCODE_RS_DB_OTHER")));
        }
        for raw in [
            "file:///tmp/x",
            "javascript:alert(1)",
            "https://u:p@example.invalid/",
            "about:blank",
            "http://public.invalid",
        ] {
            let url = tauri::Url::parse(raw).expect("blocked fixture");
            assert!(browser_page_plan(&url).is_err());
        }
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
    fn windows_editor_choices_skip_workspace_programs_and_try_other_installations() {
        let home = tempfile::tempdir().unwrap();
        let programs = home.path().join("AppData/Local/Programs");
        let machine = tempfile::tempdir().unwrap();
        let portable = tempfile::tempdir().unwrap();
        for base in [programs.as_path(), machine.path()] {
            fs::create_dir_all(base.join("Microsoft VS Code")).unwrap();
            fs::write(base.join("Microsoft VS Code/Code.exe"), "fake").unwrap();
        }
        fs::write(home.path().join("cursor.exe"), "untrusted").unwrap();
        fs::write(home.path().join("zed.exe"), "untrusted").unwrap();
        fs::write(portable.path().join("cursor.exe"), "fake").unwrap();
        let probe = probe_with(
            &[home.path(), portable.path()],
            &[],
            &[&programs, machine.path()],
        );
        let editors = detect_for_workspace(Platform::Windows, &probe, Some(home.path()));
        let find = |id| editors.iter().find(|e| e.id == id).unwrap();
        assert_eq!(
            find("vscode").launcher,
            Some(Launcher::Executable(
                machine.path().join("Microsoft VS Code/Code.exe")
            ))
        );
        assert_eq!(
            find("cursor").launcher,
            Some(Launcher::Executable(portable.path().join("cursor.exe")))
        );
        assert!(!find("zed").available);
        assert_eq!(default_editor_id(&editors), "vscode");

        let local_only = probe_with(&[home.path()], &[], &[&programs]);
        let rejected = detect_for_workspace(Platform::Windows, &local_only, Some(home.path()));
        assert_eq!(default_editor_id(&rejected), "system");
        let project = home.path().join("project");
        fs::create_dir(&project).unwrap();
        let outside = detect_for_workspace(Platform::Windows, &local_only, Some(&project));
        assert_eq!(default_editor_id(&outside), "vscode");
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
    fn windows_portable_editor_bins_find_native_apps_without_interpreting_shims() {
        let install = tempfile::tempdir().expect("portable install");
        let bin = install.path().join("bin");
        fs::create_dir(&bin).expect("bin");
        fs::write(bin.join("code.cmd"), "arbitrary text").expect("shim");
        fs::write(bin.join("cursor.bat"), "arbitrary text").expect("batch");
        fs::write(bin.join("zed.exe"), "cli").expect("CLI wrapper");
        fs::write(install.path().join("Code.exe"), "gui").expect("Code");
        fs::write(install.path().join("Zed.exe"), "gui").expect("Zed");
        fs::write(bin.join("sublime_text.exe"), "gui").expect("Sublime");
        let probe = probe_with(&[Path::new("."), &bin], &[], &[]);
        let editors = detected(Platform::Windows, &probe);
        let launcher = |id| {
            editors
                .iter()
                .find(|row| row.id == id)
                .expect("allowed editor")
                .launcher
                .clone()
        };
        assert_eq!(
            launcher("vscode"),
            Some(Launcher::Executable(install.path().join("Code.exe")))
        );
        assert_eq!(
            launcher("zed"),
            Some(Launcher::Executable(install.path().join("Zed.exe")))
        );
        assert_eq!(
            launcher("sublime"),
            Some(Launcher::Executable(bin.join("sublime_text.exe")))
        );
        assert_eq!(launcher("cursor"), None);
    }

    #[test]
    fn windows_launchers_reject_project_binaries_and_batch_files() {
        let root = fixture_root();
        let install = tempfile::tempdir().expect("external install");
        let editor = install.path().join("Code.exe");
        fs::write(&editor, "gui").expect("app");
        let rogue = root.path().join("Code.exe");
        fs::write(&rogue, "local").expect("workspace app");
        let shim = install.path().join("code.cmd");
        fs::write(&shim, "shim").expect("shim");
        for denied in [Path::new("Code.exe"), &rogue, &shim] {
            assert!(verified_windows_program(denied, root.path()).is_err());
        }
        let verified = verified_windows_program(&editor, root.path()).expect("verified");
        assert_eq!(verified, fs::canonicalize(editor).expect("canonical exe"));
        let command = launcher_command(&LaunchPlan::new(verified, [OsString::from("file")]));
        assert!(command
            .get_envs()
            .any(|(key, value)| key == "ELECTRON_RUN_AS_NODE" && value.is_none()));
        #[cfg(unix)]
        {
            let alias = install.path().join("project");
            std::os::unix::fs::symlink(root.path(), &alias).expect("workspace alias");
            assert!(verified_windows_program(&alias.join("Code.exe"), root.path()).is_err());
        }
    }

    #[test]
    fn windows_system_open_selects_files_and_namespace_folders_without_running_them() {
        let root = fixture_root();
        for name in [
            "app.exe",
            "one, two.cmd",
            "link.lnk",
            "launch.url",
            "script.ps1",
            "README.md",
        ] {
            fs::write(root.path().join(name), "workspace content").expect("file");
            let resolved = target(root.path(), Some(name));
            assert!(windows_select_item(&resolved, false));
            assert!(windows_select_item(&resolved, true));
        }
        let special = "name.{00000000-0000-0000-0000-000000000000}";
        fs::create_dir(root.path().join(special)).expect("namespace-like folder");
        assert!(windows_select_item(
            &target(root.path(), Some(special)),
            false
        ));
        let folder = target(root.path(), Some("src"));
        assert!(!windows_select_item(&folder, false));
        assert!(windows_select_item(&folder, true));
        assert!(!windows_select_item(&target(root.path(), None), true));
    }

    #[test]
    fn open_in_plans_preserve_literal_paths_and_reject_replacement() {
        let root = fixture_root();
        let path = " README.md";
        // No fallback to the similarly named file when the exact row is gone.
        assert!(prepare_editor(root.path(), Some(path), None).is_err());
        assert!(prepare_reveal(root.path(), Some(path)).is_err());
        fs::write(root.path().join(path), "selected").unwrap();
        let reveal = prepare_reveal(root.path(), Some(path)).unwrap();
        let edit = prepare_editor(root.path(), Some(path), Some("system")).unwrap();
        assert_eq!(reveal.target.relative, path);
        assert_eq!(edit.target, reveal.target);
        reveal.check().unwrap();
        edit.check().unwrap();
        fs::rename(root.path().join(path), root.path().join("original")).unwrap();
        fs::write(root.path().join(path), "replaced").unwrap();
        assert_eq!(reveal.check().unwrap_err(), ITEM_CHANGED);
        assert_eq!(edit.check().unwrap_err(), ITEM_CHANGED);
    }

    #[test]
    fn open_in_macos_packages_are_always_revealed_including_the_root() {
        let root = fixture_root();
        for name in [
            "Helper.ApP",
            "Job.WORKFLOW",
            "Code.xcworkspace",
            "Data.bundle",
        ] {
            let dir = root.path().join(name);
            fs::create_dir(&dir).unwrap();
            for item in [target(root.path(), Some(name)), target(&dir, None)] {
                let expected = vec![OsString::from("-R"), item.absolute.clone().into_os_string()];
                assert_eq!(reveal_plan(Platform::Macos, &item).args, expected);
                assert_eq!(system_open_plan(Platform::Macos, &item).args, expected);
            }
        }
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
    fn project_editor_plans_keep_folder_and_file_separate_on_every_platform() {
        let root = fixture_root();
        let name = "src/--資料 & $(echo); one.txt";
        fs::write(root.path().join(name), "text").unwrap();
        let file = target(root.path(), Some(name));
        let folder = target(root.path(), None);
        let outside = fixture_root();
        let program = outside.path().join("Editor.exe");
        for id in ["vscode", "cursor", "zed"] {
            for platform in [Platform::Windows, Platform::Linux, Platform::Macos] {
                let launcher = if platform == Platform::Macos {
                    Launcher::MacApp("Approved App")
                } else {
                    Launcher::Executable(program.clone())
                };
                let editors = [DetectedEditor {
                    id,
                    label: "Editor",
                    available: true,
                    launcher: Some(launcher),
                }];
                let plan = project_plan(platform, &folder, &file, id, &editors).unwrap();
                let mut expected = vec![];
                if platform == Platform::Macos {
                    assert_eq!(plan.program, "/usr/bin/open");
                    expected.extend([OsString::from("-a"), OsString::from("Approved App")]);
                } else {
                    assert_eq!(plan.program, program.as_os_str());
                }
                expected.push(folder.absolute.as_os_str().to_owned());
                expected.push(file.absolute.as_os_str().to_owned());
                assert_eq!(plan.args, expected);
                let single = launch_plan(platform, &file, id, &editors).unwrap();
                assert_eq!(single.args.len() + 1, plan.args.len());
                assert_eq!(single.args.last(), plan.args.last());
            }
        }
        let installed = [DetectedEditor {
            id: "cursor",
            label: "Cursor",
            available: true,
            launcher: Some(Launcher::Executable(program)),
        }];
        let plan =
            |item, editor| project_plan(Platform::Windows, &folder, item, editor, &installed);
        let foreign = target(outside.path(), Some("README.md"));
        assert!(plan(&foreign, "cursor").is_err());
        assert!(plan(&folder, "cursor").is_err());
        let subfolder = target(root.path(), Some("src"));
        assert!(plan(&subfolder, "cursor").is_err());
        for id in [
            "vscode", "system", "sublime", " cursor", "terminal", "", "myapp",
        ] {
            assert!(plan(&file, id).is_err());
        }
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
