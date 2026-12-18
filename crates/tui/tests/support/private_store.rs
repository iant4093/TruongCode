//! File-level invariants for both the API key and OAuth token stores.
use std::path::Path;

pub(crate) fn assert_regular_store(path: &Path) {
    let metadata = std::fs::symlink_metadata(path).expect("credential store metadata");
    assert!(
        metadata.is_file(),
        "{} must be a regular file",
        path.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{} must stay mode 0600", path.display());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        assert_eq!(
            metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT,
            0,
            "{} must not redirect through a reparse point",
            path.display()
        );
    }
}
