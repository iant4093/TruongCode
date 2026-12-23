//! Small filesystem helpers shared by the config loaders.

use std::path::Path;

use super::error::ConfigError;
use super::instructions::ConfigScope;

pub(super) mod definition;
pub(crate) use definition::DirectoryPin;
pub(super) mod replacement;

/// Junctions and other Windows reparse points need the same boundary checks
/// as symlinks, even when the file type is reported as a directory.
pub(super) fn linked(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

// Advertise only local files. Windows network paths and device aliases
// may cause observable side effects even on a metadata lookup.
#[cfg(windows)]
pub(super) fn local_disk(path: &Path) -> bool {
    use std::{
        os::windows::fs::MetadataExt,
        path::{Component, Prefix},
    };
    let mut parts = path.components();
    if !matches!(parts.next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return false;
    }
    if !parts.all(|part| match part {
        Component::Normal(name) => {
            let Some(name) = name.to_str() else {
                return false;
            };
            let stem = name
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            !name.contains([':', '\\', '/', '\0'])
                && !name.ends_with(['.', ' '])
                && !matches!(
                    stem.as_str(),
                    "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !stem
                    .strip_prefix("LPT")
                    .or_else(|| stem.strip_prefix("COM"))
                    .is_some_and(|n| {
                        matches!(
                            n,
                            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                        )
                    })
        }
        Component::RootDir | Component::CurDir | Component::ParentDir => true,
        _ => false,
    }) {
        return false;
    }
    let parents: Vec<_> = path
        .ancestors()
        .skip(1)
        .filter(|p| p.file_name().is_some())
        .collect();
    parents.into_iter().rev().all(|p| {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0)
    })
}

/// Read a UTF-8 text file.
///
/// A missing file yields `Ok(None)`; every other failure (including a
/// directory at `path` or invalid UTF-8) is reported as
/// [`ConfigError::Read`] carrying the offending path.
pub(crate) fn read_optional_text(path: &Path) -> Result<Option<String>, ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigError::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Per project file, including frontmatter. The tighter agent cap still applies.
pub(super) const PROJECT_FILE_LIMIT: u64 = 1024 * 1024;

fn read_error(path: &Path, source: std::io::Error) -> ConfigError {
    ConfigError::Read {
        path: path.to_owned(),
        source,
    }
}

/// Resolve each existing component from the workspace down. A missing file is
/// optional, but a dangling link (especially opencode.toml) is a load error.
/// The workspace root itself may be reached via an OS alias such as /tmp.
pub(super) fn project_path(
    root: &Path,
    path: &Path,
) -> Result<Option<std::path::PathBuf>, ConfigError> {
    use std::io::{Error, ErrorKind};
    let outside = || {
        read_error(
            path,
            Error::new(
                ErrorKind::PermissionDenied,
                "project path escapes the workspace",
            ),
        )
    };
    let relative = path.strip_prefix(root).map_err(|_| outside())?;
    let canonical_root = match root.canonicalize() {
        Ok(root) => root,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(read_error(path, error)),
    };
    let mut resolved = canonical_root.clone();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(outside());
        };
        resolved.push(name);
        match std::fs::symlink_metadata(&resolved) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(read_error(path, error)),
        }
        resolved = resolved
            .canonicalize()
            .map_err(|error| read_error(path, error))?;
        if !resolved.starts_with(&canonical_root) {
            return Err(outside());
        }
    }
    Ok(Some(resolved))
}

/// The tolerant loaders reject symlinked directories themselves and emit a
/// notice. Validate their actual parent separately, including injected paths.
pub(super) fn guard_discovery_parent(root: &Path, directory: &Path) -> Result<(), ConfigError> {
    let parent = directory
        .parent()
        .ok_or_else(|| read_error(directory, std::io::ErrorKind::InvalidInput.into()))?;
    project_path(root, parent)?;
    Ok(())
}

pub(super) fn read_project_text(root: &Path, path: &Path) -> Result<Option<String>, ConfigError> {
    project_path(root, path)?
        .map(|resolved| {
            read_regular(&resolved, PROJECT_FILE_LIMIT).map_err(|error| read_error(path, error))
        })
        .transpose()
}

/// Discovery loaders already skip links in their tolerant manager views.
/// Bound project file reads there too, without restricting global definitions.
pub(super) fn read_definition(
    path: &Path,
    scope: ConfigScope,
    limit: u64,
) -> std::io::Result<String> {
    match scope {
        ConfigScope::Global => std::fs::read_to_string(path),
        ConfigScope::Project => read_regular(path, limit),
    }
}

fn oversized(limit: u64) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("project file exceeds the {limit}-byte limit"),
    )
}

fn open_regular(path: &Path, limit: u64) -> std::io::Result<std::fs::File> {
    use std::io::{Error, ErrorKind};
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() || linked(&metadata) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "expected a regular project file",
        ));
    }
    if metadata.len() > limit {
        return Err(oversized(limit));
    }
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() || linked(&opened) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "expected a regular project file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (metadata.dev(), metadata.ino()) != (opened.dev(), opened.ino()) {
            return Err(Error::other("project file changed while opening it"));
        }
    }
    Ok(file)
}

fn read_regular(path: &Path, limit: u64) -> std::io::Result<String> {
    use std::io::Read;
    let file = open_regular(path, limit)?;
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(oversized(limit));
    }
    Ok(text)
}

pub(super) fn read_discovered(
    root: &Path,
    path: &Path,
    scope: ConfigScope,
) -> Result<String, ConfigError> {
    match scope {
        ConfigScope::Global => {
            std::fs::read_to_string(path).map_err(|error| read_error(path, error))
        }
        ConfigScope::Project => read_project_text(root, path)?
            .ok_or_else(|| read_error(path, std::io::ErrorKind::NotFound.into())),
    }
}

#[cfg(all(test, windows))]
mod trust_paths {
    use super::*;
    #[test]
    fn reject_network_aliases_and_devices_before_opening_a_root_file() {
        for value in [
            r"\\host\share\config.pem",
            r"\\?\UNC\host\share\roots.pem",
            r"C:\con",
            r"C:\cOnOuT$.pem",
            r"C:\LPT².config",
            r"C:\Com1\private.pem",
            r"C:\user.pem:extra",
            r"C:\roots.pem.",
            r"C:\roots.pem ",
        ] {
            assert!(!local_disk(Path::new(value)), "{value}");
        }
    }
}
