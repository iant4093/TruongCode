use super::*;

fn fixture() -> (tempfile::TempDir, PathBuf, GlobalWrite) {
    let dir = tempfile::tempdir().unwrap();
    let path = strip_verbatim_prefix(dir.path().canonicalize().unwrap()).join("config.toml");
    fs::write(&path, b"previous").unwrap();
    let staged = GlobalWrite::prepare(&path, &[b"new", b" value"], || true)
        .ok()
        .unwrap();
    (dir, path, staged)
}

#[test]
fn staged_global_write_rechecks_bytes_and_leaves_replaced_names_alone() {
    let (_dir, path, staged) = fixture();
    let name = staged.temp.as_ref().unwrap().path().to_owned();
    let moved = path.with_extension("saved");
    let result = staged.install(&path, false, || {
        fs::rename(&name, &moved).unwrap();
        fs::write(&name, "new value").unwrap();
        true
    });
    assert!(matches!(result, Err(WriteError::Changed)));
    assert_eq!(fs::read(&path).unwrap(), b"previous");
    assert_eq!(fs::read(&name).unwrap(), b"new value");
    assert_eq!(fs::read(&moved).unwrap(), b"new value");

    let (_dir, path, staged) = fixture();
    let name = staged.temp.as_ref().unwrap().path().to_owned();
    fs::write(&name, b"old value").unwrap();
    assert!(matches!(
        staged.install(&path, false, || true),
        Err(WriteError::Changed)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"previous");
    assert!(!name.exists());
}

#[test]
fn creating_missing_settings_never_replaces_a_late_writer() {
    let (_dir, path, staged) = fixture();
    let name = staged.temp.as_ref().unwrap().path().to_owned();
    assert!(matches!(
        staged.install(&path, true, || true),
        Err(WriteError::Save)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"previous");
    assert!(!name.exists());
}

#[cfg(windows)]
#[test]
fn windows_global_writes_recheck_the_review_when_a_reader_releases_its_lock() {
    use std::{cell::Cell, os::windows::fs::OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    for late_edit in [false, true] {
        let (_dir, path, staged) = fixture();
        let name = staged.temp.as_ref().unwrap().path().to_owned();
        let lock = Cell::new(Some(
            fs::File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(&path)
                .unwrap(),
        ));
        let attempts = Cell::new(0);
        let result = staged.install(&path, false, || {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 2 {
                drop(lock.take());
                if late_edit {
                    fs::write(&path, b"external").unwrap();
                }
            }
            fs::read(&path).unwrap() == b"previous"
        });
        assert!(attempts.get() >= 2);
        if late_edit {
            assert!(matches!(result, Err(WriteError::Changed)));
            assert_eq!(fs::read(&path).unwrap(), b"external");
        } else {
            assert!(result.is_ok());
            assert_eq!(fs::read(&path).unwrap(), b"new value");
        }
        assert!(!name.exists());
    }
}
