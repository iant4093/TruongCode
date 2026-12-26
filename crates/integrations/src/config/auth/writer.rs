//! Read and parse auth.toml under the same lease used to replace it.
use std::path::Path;

use super::{parse_auth_file, AuthFile, ConfigError};
pub(super) use crate::config::store_guard::StoreGuard as Writer;

impl<'a> Writer<'a> {
    pub(super) fn open(requested: &'a Path) -> Result<(Self, AuthFile), ConfigError> {
        let (writer, text) = Self::begin(requested)?;
        let auth = match text {
            Some(text) => parse_auth_file(requested, &text)?,
            None => AuthFile::default(),
        };
        Ok((writer, auth))
    }
}
