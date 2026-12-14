//! Small filesystem helpers shared by the config loaders.

use std::path::Path;

use super::error::ConfigError;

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
