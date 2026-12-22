//! Host-only review of proposed local references. No data is attached and
//! this API does not authorize reading a registered folder.
use super::*;
use opencode_integrations::config::{ReferenceList, ReferenceRevision};
use std::{
    io::{ErrorKind, Read},
    path::Component,
};
use zeroize::Zeroizing;

const LIMIT: u64 = 4 * 1024 * 1024;

/// Map a user-initiated catalog read to public metadata. Keep a safe alias
/// usable even when its description includes a saved credential. Suppress
/// private names completely, without disclosing them through omission counts.
pub fn reference_listing(
    paths: &ConfigPaths,
    catalog: &ReferenceCatalog,
) -> Result<ReferenceList, &'static str> {
    let mut view = catalog.listing();
    if view.references.is_empty() {
        return Ok(view);
    }
    // An offline listing should also work before the requested provider
    // catalog has been installed. Use default key names solely for this
    // metadata projection. Reject invalid or inaccessible stores as usual.
    let mut listing_paths = paths.clone();
    if let Some(path) = paths.model_catalog.as_deref() {
        if !path.try_exists().map_err(|_| CONFIG)? {
            listing_paths.model_catalog = None;
        }
    }
    let safe = crate::runtime::reference_text_check(&listing_paths).ok_or(CONFIG)?;
    view.references.retain_mut(|row| {
        if !safe(&row.name) {
            return false;
        }
        if row.description.as_ref().is_some_and(|s| !safe(s)) {
            row.description = None;
        }
        true
    });
    Ok(view)
}

/// Opaque comparison only. Contains no paths or configuration text.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ReferenceVersion {
    revision: ReferenceRevision,
    identity: Option<Stamp>,
}

/// Drop the original (potentially sensitive) content as soon as the edit
/// finishes. A waiting native dialog only needs the version.
pub struct ReferenceDocument {
    version: ReferenceVersion,
    catalog: ReferenceCatalog,
    original: Option<Zeroizing<String>>,
}

impl ReferenceDocument {
    pub fn load(paths: &ConfigPaths) -> Result<Self, &'static str> {
        validate_user_path(&paths.global_config).map_err(|_| CONFIG)?;
        let path = physical_spelling(&paths.global_config);
        if !path.is_absolute() || path == physical_spelling(&paths.project_config) {
            return Err(CONFIG);
        }
        // Walk existing ancestors even for the first save. A missing parent
        // is normal for users configured entirely by environment variables.
        let parents: Vec<_> = path
            .ancestors()
            .skip(1)
            .filter(|p| p.file_name().is_some())
            .collect();
        for parent in parents.into_iter().rev() {
            match parent.symlink_metadata() {
                Err(e) if e.kind() == ErrorKind::NotFound => break,
                Err(_) => return Err(CONFIG),
                Ok(_) => {
                    stamp(parent, true).map_err(|_| CONFIG)?;
                }
            }
        }
        let (identity, original) = match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => (None, None),
            Err(_) => return Err(CONFIG),
            Ok(_) => {
                let id = stamp(&path, false).map_err(|_| CONFIG)?;
                if id.length > LIMIT {
                    return Err(CONFIG);
                }
                let file = open(&path, false).map_err(|_| CONFIG)?;
                verify(&path, &file, id).map_err(|_| CONFIG)?;
                let mut text = Zeroizing::new(String::new());
                (&file)
                    .take(LIMIT + 1)
                    .read_to_string(&mut text)
                    .map_err(|_| CONFIG)?;
                if text.len() as u64 != id.length {
                    return Err(CONFIG);
                }
                verify(&path, &file, id).map_err(|_| CONFIG)?;
                (Some(id), Some(text))
            }
        };
        let catalog = ReferenceCatalog::from_global(paths, original.as_ref().map(|s| s.as_str()))
            .map_err(|_| CONFIG)?;
        Ok(Self {
            version: ReferenceVersion {
                revision: catalog.revision(),
                identity,
            },
            catalog,
            original,
        })
    }

    pub fn version(&self) -> ReferenceVersion {
        self.version
    }
    pub fn catalog(&self) -> &ReferenceCatalog {
        &self.catalog
    }
    pub fn global(&self) -> Option<&str> {
        self.original.as_ref().map(|s| s.as_str())
    }
    pub fn preview(paths: &ConfigPaths, text: &str) -> Result<ReferenceCatalog, &'static str> {
        if text.len() as u64 > LIMIT {
            return Err(CONFIG);
        }
        ReferenceCatalog::from_global(paths, Some(text)).map_err(|_| CONFIG)
    }
}

/// One native directory choice. Never pass an IPC-supplied path into this
/// type. The opaque identity is checked again just before persistence.
pub struct ReferenceFolder {
    path: PathBuf,
    identity: Stamp,
}

impl ReferenceFolder {
    pub fn capture(path: &Path) -> Result<Self, &'static str> {
        validate_user_path(path).map_err(|_| UNSUPPORTED)?;
        if !path.is_absolute()
            || path.parent().is_none()
            || path
                .components()
                .any(|p| matches!(p, Component::ParentDir | Component::CurDir))
        {
            return Err(UNSUPPORTED);
        }
        let path = physical_spelling(path);
        let text = path.to_str().ok_or(UNSUPPORTED)?;
        if text.len() > 4096 || text.starts_with("//") {
            return Err(UNSUPPORTED);
        }
        // Never query a descendant through an intermediate link.
        let parents: Vec<_> = path
            .ancestors()
            .filter(|p| p.file_name().is_some())
            .collect();
        for parent in parents.into_iter().rev() {
            if parent
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
            {
                return Err(UNSUPPORTED);
            }
            stamp(parent, true).map_err(|_| UNSUPPORTED)?;
        }
        #[cfg(windows)]
        if registered_root(&path)?
            .iter()
            .any(|component| component.to_string_lossy().starts_with('.'))
        {
            return Err(UNSUPPORTED);
        }
        if !visible(&path) {
            return Err(UNSUPPORTED);
        }
        let identity = stamp(&path, true).map_err(|_| UNSUPPORTED)?;
        Ok(Self { path, identity })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn verify(
        &self,
        paths: &ConfigPaths,
        live: Arc<dyn PermissionRequester>,
        catalog: &ReferenceCatalog,
        name: &str,
    ) -> Result<(), &'static str> {
        let entry = catalog.get(name).ok_or(INVALID)?;
        if entry.scope != ConfigScope::Global || entry.hidden || entry.directory() != self.path {
            return Err(INVALID);
        }
        let check = crate::runtime::reference_text_check(paths).ok_or(CONFIG)?;
        if !check(name) || !check(self.path.to_str().ok_or(INVALID)?) {
            return Err(UNSUPPORTED);
        }
        let request = ReferenceRequest::from_catalog(catalog, name)?;
        let policy = Policy::new(paths, Some(live))?;
        let seen = request.inspect_target(paths, &policy)?;
        if seen.path != registered_root(&self.path)? || seen.root != self.identity {
            return Err(STALE);
        }
        let handle = open(&self.path, true).map_err(|_| STALE)?;
        verify(&self.path, &handle, self.identity).map_err(|_| STALE)
    }
}
