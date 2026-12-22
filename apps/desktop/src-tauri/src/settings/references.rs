//! One reviewed change to a local name in the trusted global config.
//! The native picker owns the path. Removing a name never visits its folder.
use opencode_core::PermissionRequester;
use opencode_integrations::config::{ConfigPaths, ReferenceRevision};
use opencode_tui::reference::{ReferenceDocument, ReferenceFolder, ReferenceVersion};
use std::{io::Write, sync::Arc};
use tempfile::{NamedTempFile, TempPath};
use toml_edit::{DocumentMut, Item, Table};

pub(crate) const FAILED: &str = "Could not save the reference settings.";
pub(crate) const CHANGED: &str = "Reference settings changed. Refresh and try again.";
pub(crate) const NAME: &str = "Choose a different reference name.";
pub(crate) const FOLDER: &str = "Choose a visible local folder without links.";

fn edit(
    document: &ReferenceDocument,
    name: &str,
    folder: Option<&ReferenceFolder>,
) -> Result<String, &'static str> {
    let mut doc = document
        .global()
        .unwrap_or_default()
        .parse::<DocumentMut>()
        .map_err(|_| FAILED)?;
    if let Some(folder) = folder {
        if !document.catalog().can_add(name) {
            return Err(NAME);
        }
        let path = folder.path().to_str().ok_or(FOLDER)?;
        let table = doc
            .entry("references")
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .ok_or(FAILED)?;
        if table.insert(name, toml_edit::value(path)).is_some() {
            return Err(CHANGED);
        }
    } else {
        if !document.catalog().can_remove(name) {
            return Err(CHANGED);
        }
        let removed = ["references", "reference"].into_iter().any(|key| {
            doc.get_mut(key)
                .and_then(Item::as_table_like_mut)
                .and_then(|table| table.remove(name))
                .is_some()
        });
        if !removed {
            return Err(CHANGED);
        }
    }
    Ok(doc.to_string())
}

pub(crate) struct Prepared {
    temporary: TempPath,
    parent: String,
    expected: ReferenceVersion,
    next: ReferenceRevision,
    staged: ReferenceVersion,
    name: String,
    folder: Option<ReferenceFolder>,
}

impl Prepared {
    pub(crate) fn new(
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
        if folder.is_none()
            && !opencode_tui::reference::reference_listing(paths, document.catalog())
                .map_err(|_| CHANGED)?
                .references
                .iter()
                .any(|entry| entry.name == name)
        {
            return Err(CHANGED);
        }
        let next = edit(&document, &name, folder.as_ref())?;
        let preview = ReferenceDocument::preview(paths, &next).map_err(|_| FAILED)?;
        if let Some(folder) = &folder {
            folder
                .verify(paths, live, &preview, &name)
                .map_err(|_| FOLDER)?;
        } else if preview.get(&name).is_some() {
            return Err(CHANGED);
        }
        let dir = paths.global_config.parent().ok_or(FAILED)?;
        std::fs::create_dir_all(dir).map_err(|_| FAILED)?;
        let parent = crate::file_identity::stamp(dir, true, true).ok_or(FAILED)?;
        if ReferenceDocument::load(paths)
            .map_err(|_| CHANGED)?
            .version()
            != expected
        {
            return Err(CHANGED);
        }
        let mut temporary = NamedTempFile::new_in(dir).map_err(|_| FAILED)?;
        temporary
            .write_all(next.as_bytes())
            .and_then(|()| temporary.as_file().sync_all())
            .map_err(|_| FAILED)?;
        // Windows readers intentionally reject an existing write handle.
        // Finalize the timestamp and release our writer before pinning identity.
        let temporary = temporary.into_temp_path();
        let mut stage_paths = paths.clone();
        stage_paths.global_config = temporary.to_path_buf();
        let staged = ReferenceDocument::load(&stage_paths).map_err(|_| FAILED)?;
        if staged.catalog().revision() != preview.revision() {
            return Err(CHANGED);
        }
        Ok(Self {
            temporary,
            parent,
            expected,
            staged: staged.version(),
            next: preview.revision(),
            name,
            folder,
        })
    }

    /// Called under the active workspace lock, after rechecking the owner.
    /// Discarding a prepared edit only removes its private staging file.
    pub(crate) fn commit(
        self,
        paths: &ConfigPaths,
        live: Arc<dyn PermissionRequester>,
    ) -> Result<ReferenceDocument, &'static str> {
        let path = &paths.global_config;
        let parent = path.parent().ok_or(FAILED)?;
        let current = ReferenceDocument::load(paths).map_err(|_| CHANGED)?;
        if current.version() != self.expected {
            return Err(CHANGED);
        }
        let mut stage_paths = paths.clone();
        stage_paths.global_config = self.temporary.to_path_buf();
        let staged = ReferenceDocument::load(&stage_paths).map_err(|_| CHANGED)?;
        if staged.version() != self.staged {
            return Err(CHANGED);
        }
        if let Some(folder) = self.folder {
            folder
                .verify(paths, live, staged.catalog(), &self.name)
                .map_err(|_| FOLDER)?;
        }
        if Some(self.parent) != crate::file_identity::stamp(parent, true, true)
            || ReferenceDocument::load(paths)
                .map_err(|_| CHANGED)?
                .version()
                != self.expected
        {
            return Err(CHANGED);
        }
        if current.global().is_some() {
            self.temporary.persist(path).map_err(|_| FAILED)?;
        } else {
            self.temporary
                .persist_noclobber(path)
                .map_err(|_| CHANGED)?;
        }
        let persisted = ReferenceDocument::load(paths).map_err(|_| FAILED)?;
        if persisted.catalog().revision() != self.next {
            return Err(CHANGED);
        }
        Ok(persisted)
    }
}
