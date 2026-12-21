//! Only the top-level terminal opt-in can change. Keep the original bytes
//! private while a review is open and verify both configuration layers again
//! under the same lock used for the first-run model preference.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

use opencode_integrations::config::{load_config, LoadedConfig, APP_DIR};
use serde::Deserialize;
use zeroize::Zeroizing;

use crate::{
    runtime::strip_verbatim_prefix,
    tui::{
        credentials::catalog::user_destination,
        onboarding::default_model::{GlobalWrite, WriteError},
        preference_store,
    },
    worktrees::WorkspaceDirectory,
};

const LIMIT: u64 = 1024 * 1024;
const INVALID:&str="Cannot safely review terminal handoffs. Check the global and project settings, then use /reload.";
const CHANGED: &str =
    "The chat or settings changed. Nothing was saved. Use /reload and review /handoffs again.";
const SAVE: &str = "Could not save the global setting. Check access and try again.";

type Bytes = Zeroizing<Vec<u8>>;

#[derive(Deserialize)]
struct Flags {
    terminal_session_control: Option<toml::Spanned<bool>>,
    session_control: Option<bool>,
}

impl Flags {
    fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        let raw = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        toml::from_str(std::str::from_utf8(raw).map_err(|_| INVALID)?).map_err(|_| INVALID)
    }

    fn terminal(&self) -> Option<bool> {
        self.terminal_session_control.as_ref().map(|v| *v.get_ref())
    }
}

fn replace(bytes: &[u8], value: bool) -> Result<Bytes, &'static str> {
    let flags = Flags::parse(bytes)?;
    let mut next = Zeroizing::new(Vec::with_capacity(bytes.len() + 40));
    let (bom, body) = bytes.split_at(if bytes.starts_with(b"\xef\xbb\xbf") {
        3
    } else {
        0
    });
    next.extend_from_slice(bom);
    let word: &[u8] = if value { b"true" } else { b"false" };
    if let Some(flag) = flags.terminal_session_control {
        // A parser span avoids guessing at quoted keys, multiline strings,
        // inline comments, lookalike entries in tables and UTF-8 offsets.
        let range = flag.span();
        if !matches!(body.get(range.clone()), Some(b"true" | b"false")) {
            return Err(INVALID);
        }
        next.extend_from_slice(&body[..range.start]);
        next.extend_from_slice(word);
        next.extend_from_slice(&body[range.end..]);
    } else {
        next.extend_from_slice(b"terminal_session_control = ");
        next.extend_from_slice(word);
        if body.windows(2).any(|pair| pair == b"\r\n") {
            next.extend_from_slice(b"\r\n");
        } else {
            next.push(b'\n');
        }
        next.extend_from_slice(body);
    }
    if next.len() as u64 > LIMIT || Flags::parse(&next)?.terminal() != Some(value) {
        return Err(INVALID);
    }
    Ok(next)
}

fn trusted(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid takes no arguments and reads the process identity.
        if meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o022 != 0
            || (meta.is_file() && meta.nlink() != 1)
        {
            return false;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

// Use the nearest existing user directory when setup hasn't created the
// application directory yet. No file, lock or directory is created on open.
fn destination(loaded: &LoadedConfig) -> Result<(PathBuf, WorkspaceDirectory), &'static str> {
    let paths = &loaded.paths;
    if paths.global_config_dir.file_name() != Some(APP_DIR.as_ref())
        || paths.global_config != paths.global_config_dir.join("config.toml")
        || paths.project_config != paths.workspace_root.join("opencode.toml")
    {
        return Err(INVALID);
    }
    // A normal Windows TEMP/profile path can use 8.3 names and casing
    // different from the filesystem. Expand each directory independently,
    // rejecting reparse points *before* checking the resolved destination.
    // The filename remains the fixed application filename.
    #[cfg(windows)]
    let configured = crate::worktrees::checked_user_directory(&paths.global_config_dir)
        .map_err(|_| INVALID)?
        .join("config.toml");
    #[cfg(not(windows))]
    let configured = strip_verbatim_prefix(paths.global_config.clone());
    // macOS user temp roots can have the system /var and /tmp aliases.
    #[cfg(target_os = "macos")]
    let configured = if configured.starts_with("/var") || configured.starts_with("/tmp") {
        Path::new("/private").join(configured.strip_prefix("/").map_err(|_| INVALID)?)
    } else {
        configured
    };
    let path = strip_verbatim_prefix(user_destination(&paths.global_config).map_err(|_| INVALID)?);
    if path != configured
        || path.starts_with(
            crate::runtime::canonicalize_workspace(&paths.workspace_root).map_err(|_| INVALID)?,
        )
    {
        return Err(INVALID);
    }
    for candidate in path.ancestors() {
        match fs::symlink_metadata(candidate) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Ok(meta) if trusted(&meta) && meta.is_dir() => {
                let directory = WorkspaceDirectory::open(candidate).map_err(|_| INVALID)?;
                return Ok((path, directory));
            }
            Ok(meta) if candidate == path && trusted(&meta) && meta.is_file() => {
                #[cfg(windows)]
                preference_store::check_private(
                    &preference_store::open(&path, false).map_err(|_| INVALID)?,
                )
                .map_err(|_| INVALID)?;
            }
            _ => return Err(INVALID),
        }
    }
    Err(INVALID)
}

fn read(path: &Path) -> Result<Option<Bytes>, &'static str> {
    preference_store::read(path, LIMIT)
        .map(|value| value.map(Zeroizing::new))
        .map_err(|_| INVALID)
}

#[derive(PartialEq)]
pub(super) struct Snapshot {
    path: PathBuf,
    directory: WorkspaceDirectory,
    original: Option<Bytes>,
    project: Option<Bytes>,
    pub(super) enabled: bool,
    pub(super) veto: bool,
}

impl Snapshot {
    pub(super) fn review(loaded: &LoadedConfig) -> Result<Self, &'static str> {
        let (path, directory) = destination(loaded)?;
        let original = read(&path)?;
        let project = read(&loaded.paths.project_config)?;
        let global = Flags::parse(original.as_deref().map_or(&[], Vec::as_slice))?;
        let local = Flags::parse(project.as_deref().map_or(&[], Vec::as_slice))?;
        let veto = local.terminal() == Some(false) || local.session_control == Some(false);
        let enabled = global.terminal() == Some(true);
        if !directory.is_current()
            || loaded.config.terminal_session_control != (enabled && !veto)
            || !load_config(&loaded.paths).is_ok_and(|now| now == loaded.config)
        {
            return Err(CHANGED);
        }
        Ok(Self {
            path,
            directory,
            original,
            project,
            enabled,
            veto,
        })
    }

    pub(super) fn save(
        &self,
        loaded: &LoadedConfig,
        owner: impl Fn() -> bool,
    ) -> Result<(), &'static str> {
        if self.veto && !self.enabled {
            return Err(INVALID);
        }
        let current = || {
            owner()
                && self.directory.is_current()
                && Self::review(loaded).is_ok_and(|now| {
                    now.path == self.path
                        && now.original == self.original
                        && now.project == self.project
                })
        };
        let new = replace(
            self.original.as_deref().map_or(&[], Vec::as_slice),
            !self.enabled,
        )?;
        let mut expected = loaded.config.clone();
        expected.terminal_session_control = !self.enabled && !self.veto;
        let problem = |error| match error {
            WriteError::Save => SAVE,
            WriteError::Changed => CHANGED,
        };
        let stage =
            GlobalWrite::stage(&self.path, loaded, &expected, &[&new], current).map_err(problem)?;
        stage
            .install(&self.path, self.original.is_none(), current)
            .map_err(problem)
    }
}
