//! Binary review uses stricter admission than Files. File selection and
//! permission checks stay with the reviewed owner. Never resolve symlinks
//! through the ordinary media viewer here.
use super::{
    encode_base64, media_type_for_extension, modified_ms, WorkspaceMedia, MAX_MEDIA_BYTES,
};
use crate::file_identity::stamp;
use opencode_storage::guarded_file::read_regular_prefix;
use std::{io::ErrorKind, path::Path, time::SystemTime};

pub(crate) fn mime(name: &str) -> Option<&'static str> {
    let extension = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    let (mime, _) = media_type_for_extension(&extension)?;
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
    .then_some(mime)
}

// Include parents so moving the same leaf back under a replacement
// directory can't reuse a ticket. For a rename the old leaf must be gone,
// but the existing prefix of its old directory must remain unchanged.
fn parents(root: &Path, path: &str, missing: bool, hash: &mut blake3::Hasher) -> Option<()> {
    let mut dir = root.to_path_buf();
    for part in Path::new(path).parent()?.components() {
        dir.push(part);
        if missing
            && dir
                .symlink_metadata()
                .is_err_and(|e| e.kind() == ErrorKind::NotFound)
        {
            break;
        }
        hash.update(stamp(&dir, true, true)?.as_bytes())
            .update(&[0]);
    }
    hash.update(&[1]);
    Some(())
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Identity {
    parents: blake3::Hash,
    file: String,
    size: u64,
    modified: SystemTime,
    mtime_ms: u64,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl Identity {
    /// Called only after checking visibility of both names. No image bytes
    /// are read when collecting the ticket's identities.
    pub(crate) fn capture(root: &Path, name: &str, old: Option<&str>) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let mut hash = blake3::Hasher::new();
        parents(root, name, false, &mut hash)?;
        if let Some(from) = old {
            if root.join(from).symlink_metadata().err()?.kind() != ErrorKind::NotFound {
                return None;
            }
            parents(root, from, true, &mut hash)?;
        }
        let path = root.join(name);
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || !(1..=MAX_MEDIA_BYTES as u64).contains(&meta.len()) {
            return None;
        }
        #[cfg(unix)]
        if meta.nlink() != 1 {
            return None;
        }
        Some(Self {
            parents: hash.finalize(),
            file: stamp(&path, false, true)?,
            size: meta.len(),
            modified: meta.modified().ok()?,
            mtime_ms: modified_ms(&meta),
            #[cfg(unix)]
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }

    pub(crate) fn read(&self, root: &Path, name: &str) -> Option<Vec<u8>> {
        let data = read_regular_prefix(root, Path::new(name), self.size as usize + 1)?;
        (data.len() as u64 == self.size).then_some(data)
    }

    pub(crate) fn media(&self, path: &str, data: &[u8]) -> Option<WorkspaceMedia> {
        Some(WorkspaceMedia {
            path: path.to_owned(),
            name: Path::new(path).file_name()?.to_str()?.to_owned(),
            mime: mime(path)?.to_owned(),
            bytes: self.size,
            mtime_ms: self.mtime_ms,
            base64: encode_base64(data),
        })
    }
}
