//! One approved file and one native handle, from sniffing through delivery.
use super::read_error;
use crate::{
    file_io::{open_source, SourceVersion},
    path_guard::{guard_workspace_path, DenyFilter, GuardedPath},
};
use opencode_core::{PermissionAction, ToolContext, ToolError};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
};
use tokio::fs::File;

pub(super) struct Source {
    root: PathBuf,
    version: SourceVersion,
}

impl Source {
    pub(super) async fn open(
        ctx: &ToolContext,
        guarded: &GuardedPath,
        target: &str,
    ) -> Result<(Self, File), ToolError> {
        let workspace = ctx.workspace_root.clone();
        let path = guarded.canonical.clone();
        let (source, file) = tokio::task::spawn_blocking(move || {
            let root = std::fs::canonicalize(&workspace)?;
            let (file, version) = open_source(&root, &path)?;
            Ok::<_, io::Error>((Self { root, version }, file))
        })
        .await
        .map_err(|_| ToolError::Other("File reader could not start.".into()))?
        .map_err(|error| read_error(target, error))?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        Ok((source, File::from_std(file)))
    }

    pub(super) fn len(&self) -> u64 {
        self.version.len
    }

    pub(super) async fn verify(
        self,
        ctx: &ToolContext,
        guarded: &GuardedPath,
        input: &str,
    ) -> Result<(), ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let path = guarded.canonical.clone();
        let valid = tokio::task::spawn_blocking(move || self.version.current(&self.root, &path))
            .await
            .map_err(|_| ToolError::Other("File reader could not verify its source.".into()))?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if !valid
            || guard_workspace_path(ctx, input)? != *guarded
            || DenyFilter::new(ctx, PermissionAction::Read)?.blocked(guarded)
        {
            return Err(ToolError::StaleFile(
                "Read source changed. Read it again.".into(),
            ));
        }
        Ok(())
    }
}

/// Small policy files are never decoded from a second, re-resolved filename.
/// The caller passes the canonical path it actually approved.
pub(super) async fn bounded(root: &Path, canonical: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let root = root.to_path_buf();
    let canonical = canonical.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let (file, version) = open_source(&root, &canonical)?;
        let size = version.len.min(limit.saturating_add(1) as u64);
        let mut bytes = Vec::new();
        file.take(size).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != size || !version.current(&root, &canonical) {
            return Err(io::Error::other("policy file changed"));
        }
        Ok(bytes)
    })
    .await
    .map_err(io::Error::other)?
}
