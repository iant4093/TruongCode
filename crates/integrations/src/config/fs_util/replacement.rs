//! Prove the staging file is still ours before an atomic config replacement.
//! A Windows reader may have opened the old file without FILE_SHARE_DELETE.
//! Keep the old file intact if that reader remains busy or either file changes.
use super::{
    definition::{file_id, FileId},
    linked, open_regular,
};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const DEADLINE: Duration = Duration::from_secs(1);
const INTERVAL: Duration = Duration::from_millis(4);

fn pause(windows: bool, code: Option<i32>, elapsed: Duration) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION.
    // Do not classify Unix errno values, permission checks or invalid paths as busy.
    windows && matches!(code, Some(5 | 32 | 33)) && elapsed < DEADLINE
}

/// Called only on failure of an atomic rename. The caller must revalidate
/// ownership, current settings and staged bytes before every retry. Use a
/// single start time for the entire operation, including revalidation.
pub fn wait_for_busy_rename(start: Instant, error: &io::Error) -> bool {
    let elapsed = start.elapsed();
    if !pause(cfg!(windows), error.raw_os_error(), elapsed) {
        return false;
    }
    std::thread::sleep(INTERVAL.min(DEADLINE - elapsed));
    start.elapsed() < DEADLINE
}

/// Identity and expected bytes of one private, same-directory temporary file.
/// Does not retain a second copy of settings or credential material.
pub struct StagedConfigFile {
    pub(super) id: FileId,
    len: u64,
    digest: [u8; 32],
}

impl StagedConfigFile {
    /// Capture the identity from the original handle, and hash only the
    /// intended bytes, never data supplied by an intervening writer.
    pub fn new(file: &File, parts: &[&[u8]]) -> io::Result<Self> {
        let mut len = 0u64;
        let mut hash = Sha256::new();
        for text in parts {
            len = len.checked_add(text.len() as u64).ok_or_else(changed)?;
            hash.update(text);
        }
        Ok(Self {
            id: file_id(file)?,
            len,
            digest: hash.finalize().into(),
        })
    }

    /// Verify an independently reopened handle at offset zero.
    pub(super) fn verify_file(&self, mut file: File) -> io::Result<()> {
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || linked(&metadata)
            || metadata.len() != self.len
            || file_id(&file)? != self.id
        {
            return Err(changed());
        }
        let mut buffer = Zeroizing::new([0u8; 8192]);
        let mut hash = Sha256::new();
        let mut remaining = self.len;
        while remaining > 0 {
            let n = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..n])?;
            hash.update(&buffer[..n]);
            remaining -= n as u64;
        }
        if file.read(&mut buffer[..1])? != 0
            || <[u8; 32]>::from(hash.finalize()) != self.digest
            || file_id(&file)? != self.id
        {
            return Err(changed());
        }
        Ok(())
    }

    /// Refuse a missing, substituted, redirected, shortened or modified file.
    pub fn verify(&self, path: &Path) -> io::Result<()> {
        self.verify_file(open_regular(path, self.len)?)
    }

    /// Use only for cleanup of our own staging name, including a partial write.
    pub fn owns(&self, path: &Path) -> bool {
        open_regular(path, u64::MAX)
            .and_then(|file| file_id(&file))
            .is_ok_and(|id| id == self.id)
    }
}

fn changed() -> io::Error {
    io::Error::other("the staged configuration changed while saving")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn retry_window_applies_only_to_busy_windows_renames() {
        for code in [5, 32, 33] {
            assert!(pause(true, Some(code), Duration::ZERO));
            assert!(pause(true, Some(code), Duration::from_millis(999)));
            assert!(!pause(true, Some(code), DEADLINE));
            assert!(!pause(false, Some(code), Duration::ZERO));
        }
        for code in [None, Some(2), Some(3), Some(80), Some(183), Some(112)] {
            assert!(!pause(true, code, Duration::ZERO));
        }
        assert!(!wait_for_busy_rename(Instant::now(), &changed()));
    }

    #[test]
    fn staged_proof_rejects_same_size_edits_and_identical_replacements() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("stage");
        let data = vec![b'x'; 9000];
        let f = File::create_new(&path).unwrap();
        let proof = StagedConfigFile::new(&f, &[&data[..1], &data[1..]]).unwrap();
        drop(f);
        assert!(proof.verify(&path).is_err());
        fs::write(&path, &data).unwrap();
        proof.verify(&path).unwrap();
        let mut edit = data.clone();
        edit[8999] = b'a';
        fs::write(&path, &edit).unwrap();
        assert!(proof.verify(&path).is_err());
        fs::rename(&path, root.path().join("old")).unwrap();
        fs::write(&path, data).unwrap();
        assert!(!proof.owns(&path));
        assert!(proof.verify(&path).is_err());
    }
}
