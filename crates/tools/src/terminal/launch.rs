//! Verify the executable and both directories before a user reviews a
//! terminal. Keep their handles through PTY allocation and deferred attach.
use super::{
    is_executable_file, resolve_shell_choice, ShellEnvironment, ShellLaunch, TerminalManager,
};
use crate::file_io::{self, Directory, SourceVersion};
use std::{
    fs::File,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

pub(super) const CHANGED: &str =
    "The terminal directory or shell changed. Review the terminal again.";
const UNTRUSTED: &str = "Choose an installed shell outside the active workspace.";

fn absolute(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
}

#[cfg(unix)]
fn inside(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

#[cfg(windows)]
fn inside(path: &Path, root: &Path) -> bool {
    let mut parts = path.components();
    root.components().all(|expected| {
        parts.next().is_some_and(|actual| {
            actual
                .as_os_str()
                .eq_ignore_ascii_case(expected.as_os_str())
        })
    })
}

struct Folder {
    path: PathBuf,
    physical: PathBuf,
    pin: Directory,
}

impl Folder {
    fn open(path: &Path) -> Result<Self, String> {
        if !absolute(path) {
            return Err(CHANGED.into());
        }
        #[cfg(windows)]
        crate::path_guard::validate_windows_input(path, path).map_err(|_| CHANGED)?;
        let pin = Directory::open(path).map_err(|_| CHANGED)?;
        let physical = path.canonicalize().map_err(|_| CHANGED)?;
        Ok(Self {
            path: path.to_owned(),
            physical,
            pin,
        })
    }

    fn current(&self) -> bool {
        if self.path.canonicalize().as_deref().ok() != Some(self.physical.as_path()) {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let identity = |dir: &Directory| {
                dir.descriptor()
                    .metadata()
                    .map(|meta| (meta.dev(), meta.ino()))
            };
            let Ok(id) = identity(&self.pin) else {
                return false;
            };
            Directory::open(&self.path)
                .is_ok_and(|dir| identity(&dir).is_ok_and(|actual| actual == id))
        }
        #[cfg(windows)]
        {
            // Directory holds the full no-reparse chain without delete
            // sharing. No component can be replaced while the pin is held.
            self.pin.path() == self.path
        }
    }
}

enum Program {
    File {
        path: PathBuf,
        version: SourceVersion,
        _handle: File,
    },
    #[cfg(windows)]
    StorePowerShell { _parent: Directory, _alias: File },
}

impl Program {
    fn resolve(program: &Path, root: &Folder) -> Option<PathBuf> {
        if !absolute(program) || inside(program, &root.path) || !is_executable_file(program) {
            return None;
        }
        let path = program.canonicalize().ok()?;
        if inside(&path, &root.physical) {
            return None;
        }
        // A trusted-looking PATH entry can itself point into the workspace,
        // where the last component can be another link back out.
        for parent in program.ancestors().skip(1) {
            if inside(&parent.canonicalize().ok()?, &root.physical) {
                return None;
            }
        }
        Some(path)
    }

    fn open(program: &Path, root: &Folder) -> Option<Self> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
            };
            crate::path_guard::validate_windows_input(program, &root.path).ok()?;
            if !program.extension()?.eq_ignore_ascii_case("exe") {
                return None;
            }
            if crate::bash::trusted_pwsh_alias(program) {
                let parent = program.parent()?;
                if inside(program, &root.path)
                    || inside(&parent.canonicalize().ok()?, &root.physical)
                {
                    return None;
                }
                // An AppExecLink is intentionally not a regular executable.
                // Hold both the known folder and the link itself intact.
                let folder = Directory::open(parent).ok()?;
                let alias = File::options()
                    .access_mode(FILE_READ_ATTRIBUTES)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .share_mode(FILE_SHARE_READ)
                    .open(program)
                    .ok()?;
                return Some(Self::StorePowerShell {
                    _parent: folder,
                    _alias: alias,
                });
            }
        }
        let path = Self::resolve(program, root)?;
        let (handle, version) = file_io::open_source(path.parent()?, &path).ok()?;
        Some(Self::File {
            path,
            version,
            _handle: handle,
        })
    }

    fn current(&self, program: &Path, root: &Folder) -> bool {
        match self {
            Self::File { path, version, .. } => {
                Self::resolve(program, root).as_ref() == Some(path)
                    && path
                        .parent()
                        .is_some_and(|parent| version.current(parent, path))
            }
            #[cfg(windows)]
            Self::StorePowerShell { .. } => crate::bash::trusted_pwsh_alias(program),
        }
    }
}

struct Review {
    root: Folder,
    cwd: Folder,
    program: Program,
    launch: ShellLaunch,
}

/// A private, in-memory snapshot of one proposed terminal. Clones retain
/// the same handles. The host must independently check the active session,
/// permissions and cancellation at each launch.
#[derive(Clone)]
pub struct ReviewedLaunch(Arc<Review>, super::WindowsPromptMarks);

impl ReviewedLaunch {
    pub(super) fn new(
        workspace_root: &Path,
        cwd: &Path,
        launch: ShellLaunch,
    ) -> Result<Self, String> {
        if !inside(cwd, workspace_root) {
            return Err(CHANGED.into());
        }
        let root = Folder::open(workspace_root)?;
        let cwd = Folder::open(cwd)?;
        if !inside(&cwd.physical, &root.physical) {
            return Err(CHANGED.into());
        }
        let program = Program::open(&launch.program, &root).ok_or(UNTRUSTED)?;
        let review = Self(
            Arc::new(Review {
                root,
                cwd,
                program,
                launch,
            }),
            super::WindowsPromptMarks::default(),
        );
        if !review.current() {
            return Err(CHANGED.into());
        }
        Ok(review)
    }

    /// Opt in to prompt boundaries for the matching Windows shell only.
    /// This never changes the selected executable or its reviewed directory.
    pub fn with_prompt_marks(mut self, marks: super::WindowsPromptMarks) -> Self {
        self.1 = marks;
        self
    }

    pub(super) fn prompt_marks(&self) -> super::WindowsPromptMarks {
        self.1
    }

    /// Selected shell path, before any display sanitization.
    pub fn program(&self) -> &Path {
        &self.0.launch.program
    }

    /// Host-approved working directory in the original native spelling.
    pub fn cwd(&self) -> &Path {
        &self.0.cwd.path
    }

    /// Shell's display name. Sanitize before placing it on a terminal.
    pub fn shell(&self) -> &str {
        &self.0.launch.name
    }

    /// Check physical identity and installed shell without starting a child.
    pub fn current(&self) -> bool {
        self.0.root.current()
            && self.0.cwd.current()
            && self.0.program.current(self.program(), &self.0.root)
    }

    pub(super) fn physical_cwd(&self) -> &Path {
        &self.0.cwd.physical
    }
    pub(super) fn launch(&self) -> &ShellLaunch {
        &self.0.launch
    }
}

impl TerminalManager {
    /// Resolve the curated shell exactly once and hold the host's verified
    /// directory and executable identities across a permission prompt.
    pub fn prepare_reviewed(
        &self,
        workspace_root: &Path,
        cwd: &Path,
        shell: Option<&str>,
    ) -> Result<ReviewedLaunch, String> {
        let launch = resolve_shell_choice(
            shell,
            self.options.shell.as_ref(),
            &ShellEnvironment::from_process(),
        )?;
        ReviewedLaunch::new(workspace_root, cwd, launch)
    }
}
