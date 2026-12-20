//! The main event loop only updates memory. A single coalescing writer
//! handles a drag or DPI transition. Quit and the updater can also flush
//! without an older pending write replacing the final frame.
use super::geometry::Frame;
use std::{
    fs::{self, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

const LIMIT: u64 = 2048;
const SETTLE: Duration = Duration::from_millis(400);
const FILE: &str = "main-window-v1.json";

fn link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn directory(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || link(&meta) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

fn load(root: &Path) -> Option<Frame> {
    if !root.is_absolute() {
        return None;
    }
    directory(root).ok()?;
    let path = root.join(FILE);
    let regular = |meta: &Metadata| meta.is_file() && !link(meta) && meta.len() <= LIMIT;
    if !regular(&fs::symlink_metadata(&path).ok()?) {
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let input = options.open(path).ok()?;
    if !regular(&input.metadata().ok()?) {
        return None;
    }
    let mut bytes = Vec::new();
    input.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    serde_json::from_slice::<Frame>(&bytes)
        .ok()
        .filter(Frame::valid)
}

fn save(root: &Path, frame: Frame) -> io::Result<()> {
    if !root.is_absolute() || !frame.valid() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    fs::create_dir_all(root)?;
    directory(root)?;
    let path = root.join(FILE);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() && !link(&meta) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    }
    let mut temp = tempfile::NamedTempFile::new_in(root)?;
    temp.write_all(&serde_json::to_vec(&frame)?)?;
    temp.flush()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

struct State {
    current: Option<Frame>,
    persisted: Option<Frame>,
    pending: bool,
    revision: u64,
}

pub(super) struct History {
    root: PathBuf,
    state: Mutex<State>,
    writer: Mutex<()>,
}

impl History {
    pub fn open(root: PathBuf) -> Arc<Self> {
        let saved = load(&root);
        Arc::new(Self {
            root,
            state: Mutex::new(State {
                current: saved,
                persisted: saved,
                pending: false,
                revision: 0,
            }),
            writer: Mutex::new(()),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn latest(&self) -> Option<Frame> {
        self.state().current
    }

    pub fn remember(self: &Arc<Self>, frame: Frame) {
        {
            let mut state = self.state();
            if state.current == Some(frame) {
                return;
            }
            state.current = Some(frame);
            state.revision = state.revision.wrapping_add(1);
            if state.pending {
                return;
            }
            state.pending = true;
        }
        let history = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            loop {
                // A drag may return to the same coordinates while a save
                // is in progress. Compare the revision, not just the frame.
                let last = history.state().revision;
                tokio::time::sleep(SETTLE).await;
                if history.state().revision != last {
                    continue;
                }
                history.flush().await;
                let mut state = history.state();
                if state.revision == last {
                    state.pending = false;
                    break;
                }
            }
        });
    }

    pub async fn flush(self: &Arc<Self>) {
        let history = Arc::clone(self);
        let _ = tauri::async_runtime::spawn_blocking(move || {
            let _writer = history.writer.lock().unwrap_or_else(|err| err.into_inner());
            // Read after gaining exclusive access. A delayed worker must
            // never restore its own stale copy after an explicit flush.
            let Some(frame) = history.latest() else {
                return;
            };
            if history.state().persisted == Some(frame) {
                return;
            }
            if save(&history.root, frame).is_ok() {
                history.state().persisted = Some(frame);
            }
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window_placement::geometry::{observe, Bounds, Mode, Screen};

    fn frame(nudge: i32) -> Frame {
        let screen = Screen {
            origin: [0, 0],
            work: [0, 0],
            size: [1920, 1080],
            scale: 1.,
        };
        let bounds = Bounds {
            position: [nudge, 40],
            inner: [1100, 720],
            outer: [1100, 740],
        };
        observe(None, Mode::Normal, screen, bounds).unwrap()
    }

    #[test]
    fn only_bounded_regular_geometry_is_accepted_and_atomic_writes_leave_one_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("app data");
        let destination = root.join(FILE);
        let record = frame(60);
        assert!(load(&root).is_none());
        assert!(load(Path::new("relative")).is_none());
        assert!(save(Path::new("relative"), record).is_err());
        assert!(!root.exists());
        save(&root, record).unwrap();
        assert_eq!(load(&root), Some(record));
        let value = fs::read(&destination).unwrap();
        assert!(value.len() < LIMIT as usize);
        let base: serde_json::Value = serde_json::from_slice(&value).unwrap();
        assert_eq!(base.as_object().unwrap().len(), 5);
        for (key, value) in [
            ("arbitrary", serde_json::json!("must not be trusted")),
            ("offset", serde_json::json!([i32::MIN, 45])),
            ("client", serde_json::json!([u32::MAX, 1080])),
            ("client", serde_json::json!([0, 0])),
            ("chrome", serde_json::json!([1, 65535])),
            ("maximized", serde_json::json!("yes")),
        ] {
            let mut invalid = base.clone();
            invalid[key] = value;
            fs::write(&destination, invalid.to_string()).unwrap();
            assert!(load(&root).is_none());
        }
        let huge = format!("{}{}", base, " ".repeat(LIMIT as usize));
        fs::write(&destination, huge).unwrap();
        assert!(load(&root).is_none());
        fs::write(&destination, b"{partial").unwrap();
        assert!(load(&root).is_none());
        save(&root, frame(100)).unwrap();
        assert_eq!(load(&root), Some(frame(100)));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_file(&destination).unwrap();
        fs::create_dir(&destination).unwrap();
        assert!(load(&root).is_none());
        assert!(save(&root, record).is_err());
        assert!(destination.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn linked_file_or_data_directory_cannot_read_or_replace_another_profile() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        save(&source, frame(3)).unwrap();
        symlink(&source, &target).unwrap();
        assert!(load(&target).is_none());
        assert!(save(&target, frame(0)).is_err());
        fs::remove_file(&target).unwrap();
        fs::create_dir(&target).unwrap();
        symlink(source.join(FILE), target.join(FILE)).unwrap();
        assert!(load(&target).is_none());
        assert!(save(&target, frame(1)).is_err());
        assert_eq!(load(&source), Some(frame(3)));
        assert!(target.join(FILE).is_symlink());
    }

    #[tokio::test]
    async fn a_drag_queues_one_worker_and_concurrent_flushes_cannot_replay_an_older_frame() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("profile");
        let history = History::open(path.clone());
        for i in 0..600 {
            history.remember(frame(i));
        }
        assert_eq!(history.latest(), Some(frame(599)));
        let left = history.clone();
        let right = history.clone();
        tokio::join!(left.flush(), right.flush());
        assert_eq!(load(&path), Some(frame(599)));
        history.remember(frame(200));
        tokio::time::timeout(Duration::from_secs(5), async {
            while history.state().pending {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(load(&path), Some(frame(200)));
        assert_eq!(fs::read_dir(&path).unwrap().count(), 1);
        assert!(!history.state().pending);
        history.remember(frame(200));
        assert!(!history.state().pending);
    }
}
