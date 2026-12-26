//! A previously absent path can remain absent because a regular file now
//! occupies an ancestor. Bind that fact to the containing directory and
//! file without ever reading the file's contents or removing the ancestor.
use super::{
    io_error, parent, staging, stale, storage_path, Directory, DiskEntry, Identity, RestoreTarget,
    SnapshotError, Swap,
};
use std::{fs, io, path::Path, time::SystemTime};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::snapshots) enum Anchor {
    Directory {
        missing: usize,
        id: Identity,
    },
    Blocked {
        depth: usize,
        folder: Identity,
        id: Identity,
        len: u64,
        modified: SystemTime,
    },
}

impl Anchor {
    pub(in crate::snapshots) fn blocked(self) -> bool {
        matches!(self, Self::Blocked { .. })
    }
}

pub(in crate::snapshots) fn nearest(root: &Path, path: &Path) -> io::Result<Anchor> {
    let relative = path
        .parent()
        .and_then(|p| p.strip_prefix(root).ok())
        .ok_or_else(stale)?;
    let mut current = root.to_owned();
    let mut missing = relative.components().count();
    for part in relative {
        current.push(part);
        let metadata = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                current.pop();
                break;
            }
            Err(e) => return Err(e),
        };
        if staging::link(&metadata) {
            return Err(stale());
        }
        missing -= 1;
        if metadata.is_dir() {
            continue;
        }
        if !metadata.is_file() {
            return Err(stale());
        }
        let (dir, name) = parent(&current)?;
        let file = dir.file(name, false)?;
        let meta = file.metadata()?;
        if !meta.is_file() || staging::link(&meta) {
            return Err(stale());
        }
        return Ok(Anchor::Blocked {
            depth: missing,
            folder: dir.identity()?,
            id: Identity::of(&file)?,
            len: meta.len(),
            modified: meta.modified()?,
        });
    }
    Ok(Anchor::Directory {
        missing,
        id: Directory::at(&current)?.identity()?,
    })
}

impl RestoreTarget {
    pub(super) fn check_blocker(
        &self,
        root: &Path,
        git: &Path,
        database: &Path,
    ) -> Result<(), SnapshotError> {
        if let Anchor::Blocked { depth, .. } = self.parent {
            let path = self
                .path
                .ancestors()
                .nth(depth + 1)
                .ok_or_else(|| io_error(stale()))?;
            let physical = fs::canonicalize(path).map_err(io_error)?;
            if !physical.starts_with(root) || storage_path(&physical, git, database) {
                return Err(SnapshotError::Other(
                    "refusing to restore beneath protected storage".into(),
                ));
            }
        }
        Ok(())
    }

    pub(super) fn entry_on_disk(&self, root: &Path) -> Result<DiskEntry, SnapshotError> {
        if nearest(root, &self.path).map_err(io_error)? != self.parent {
            return Err(io_error(stale()));
        }
        if self.parent.blocked() {
            if self.entry.is_some() {
                return Err(io_error(stale()));
            }
            return Ok(DiskEntry::Missing);
        }
        staging::disk_entry(root, &self.name)
    }
}

impl Swap {
    pub(super) fn verify_absence(&self, root: &Path) -> io::Result<()> {
        if self.reviewed_parent.blocked() {
            if self.before.is_some()
                || self.link.is_some()
                || self.after.is_some()
                || nearest(root, &self.path)? != self.reviewed_parent
            {
                return Err(stale());
            }
            return Ok(());
        }
        if !fs::symlink_metadata(&self.path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return Err(stale());
        }
        Ok(())
    }
}
