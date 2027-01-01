//! One user-initiated change to the global local reference catalog.
//! No tool may call this API. A name grants no file access.
use super::{reference_listing, ReferenceDocument, ReferenceFolder, ReferenceVersion};
use crate::tui::global_settings::{destination, GlobalWrite, WriteError};
use opencode_core::PermissionRequester;
use opencode_integrations::config::{ConfigPaths, ReferenceCatalog};
use std::{path::PathBuf, sync::Arc};

pub const FAILED: &str = "Could not save the reference settings.";
pub const CHANGED: &str = "Reference settings changed. Refresh and try again.";
pub const NAME: &str = "Choose a different reference name.";
pub const FOLDER: &str = "Choose a visible local folder without links.";

fn write_error(err: WriteError) -> &'static str {
    match err {
        WriteError::Save => FAILED,
        WriteError::Changed => CHANGED,
    }
}

fn visible_name(paths: &ConfigPaths, doc: &ReferenceDocument, name: &str) -> bool {
    doc.catalog().can_remove(name)
        && reference_listing(paths, doc.catalog())
            .is_ok_and(|list| list.references.iter().any(|item| item.name == name))
}

/// A private, staged edit. Dropping it leaves the live file alone.
pub struct Prepared {
    write: GlobalWrite,
    paths: Box<ConfigPaths>,
    target: PathBuf,
    expected: ReferenceVersion,
    absent: bool,
    preview: ReferenceCatalog,
    name: String,
    folder: Option<ReferenceFolder>,
}

impl Prepared {
    /// Prepare an addition from a native directory choice, or remove a
    /// visible global alias without touching its registered directory.
    pub fn new(
        paths: &ConfigPaths,
        live: Arc<dyn PermissionRequester>,
        expected: ReferenceVersion,
        name: String,
        folder: Option<ReferenceFolder>,
    ) -> Result<Self, &'static str> {
        let document = ReferenceDocument::load(paths).map_err(|_| CHANGED)?;
        if document.version() != expected {
            return Err(CHANGED);
        }
        if folder.is_some() {
            if !document.catalog().can_add(&name) {
                return Err(NAME);
            }
        } else if !visible_name(paths, &document, &name) {
            return Err(CHANGED);
        }
        let next = document
            .catalog()
            .edited_global(
                document.global(),
                &name,
                folder.as_ref().map(ReferenceFolder::path),
            )
            .ok_or(FAILED)?;
        let preview = ReferenceDocument::preview(paths, &next).map_err(|_| FAILED)?;
        if let Some(folder) = &folder {
            folder
                .verify(paths, live, &preview, &name)
                .map_err(|_| FOLDER)?;
        } else if preview.get(&name).is_some() {
            return Err(CHANGED);
        }
        let (target, owner) = destination(paths).map_err(|_| FAILED)?;
        let current = || {
            owner.is_current()
                && destination(paths).is_ok_and(|(now, _)| now == target)
                && ReferenceDocument::load(paths).is_ok_and(|doc| doc.version() == expected)
        };
        let write =
            GlobalWrite::stage_reference(&target, next.as_bytes(), current).map_err(write_error)?;
        Ok(Self {
            write,
            paths: Box::new(paths.clone()),
            target,
            expected,
            absent: document.global().is_none(),
            preview,
            name,
            folder,
        })
    }

    /// Check the owner before calling this. Recheck both documents, the
    /// selected directory or visible name and current denials on each
    /// publication attempt, including retries after a Windows sharing wait.
    pub fn commit(
        self,
        paths: &ConfigPaths,
        live: Arc<dyn PermissionRequester>,
    ) -> Result<ReferenceDocument, &'static str> {
        if self.paths.as_ref() != paths {
            return Err(CHANGED);
        }
        let review = || {
            let current = ReferenceDocument::load(paths).map_err(|_| CHANGED)?;
            if current.version() != self.expected
                || !destination(paths).is_ok_and(|(now, _)| now == self.target)
            {
                return Err(CHANGED);
            }
            if let Some(folder) = &self.folder {
                folder
                    .verify(paths, live.clone(), &self.preview, &self.name)
                    .map_err(|_| FOLDER)?;
            } else if !visible_name(paths, &current, &self.name) {
                return Err(CHANGED);
            }
            Ok(())
        };
        review()?;
        self.write
            .install(&self.target, self.absent, || review().is_ok())
            .map_err(write_error)?;
        let persisted = ReferenceDocument::load(paths).map_err(|_| FAILED)?;
        if persisted.catalog().revision() != self.preview.revision() {
            return Err(CHANGED);
        }
        Ok(persisted)
    }
}
