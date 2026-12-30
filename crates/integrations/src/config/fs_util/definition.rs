//! Manage one Settings definition below the selected scope. Pin the
//! directory for the whole write and publish a synced, private sibling.
//! In particular, a failed rename must never delete the last good copy.
use super::{
    linked,
    replacement::{wait_for_busy_rename, StagedConfigFile},
    ConfigScope,
};
use crate::config::ConfigPaths;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path};
use std::sync::Mutex;
use uuid::Uuid;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix::Directory;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Directory;

/// Read-only directory pin. Contents can only be opened by the configuration
/// layer, relative to the checked directory and matching a known file ID.
pub(crate) struct DirectoryPin(Directory);

impl DirectoryPin {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        Ok(Self(Directory::open(path)?))
    }

    pub(crate) fn matches(&self, path: &Path) -> bool {
        Directory::open(path)
            .and_then(|current| self.0.same(&current))
            .unwrap_or(false)
    }

    pub(in crate::config) fn instruction_root(path: &Path) -> io::Result<Self> {
        let root = Directory::open(path)?;
        #[cfg(windows)]
        let root = root.instruction_root()?;
        Ok(Self(root))
    }

    pub(in crate::config) fn id(&self) -> io::Result<FileId> {
        self.0.id()
    }

    /// Start from the verified workspace handle and refuse links at
    /// every step. Never create a directory while looking up guidance.
    pub(in crate::config) fn instruction_child(self, relative: &Path) -> io::Result<Self> {
        let mut dir = self.0;
        for part in relative.components() {
            let Component::Normal(name) = part else {
                return Err(invalid());
            };
            dir = dir.child(name, false)?;
        }
        Ok(Self(dir))
    }

    pub(in crate::config) fn read_instruction(
        &self,
        name: &OsStr,
        expected: FileId,
    ) -> io::Result<String> {
        let file = self.0.file(name, false)?;
        if file_id(&file)? != expected {
            return Err(invalid());
        }
        read_text(file, super::PROJECT_FILE_LIMIT)
    }
}

#[cfg(windows)]
pub(in crate::config) type FileId = (u32, u32, u32);
#[cfg(unix)]
pub(in crate::config) type FileId = (u64, u64);

// A metadata probe must never open the instruction file for content.
pub(in crate::config) fn instruction_identity(path: &Path) -> io::Result<(fs::Metadata, FileId)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(invalid());
        }
        let id = (meta.dev(), meta.ino());
        Ok((meta, id))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        };
        if !super::local_disk(path) {
            return Err(invalid());
        }
        let file = File::options()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        Ok((file.metadata()?, file_id(&file)?))
    }
}

pub(super) fn file_id(file: &File) -> io::Result<FileId> {
    check_file(file)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata()?.nlink() != 1 {
            return Err(invalid());
        }
    }
    #[cfg(windows)]
    if !Directory::single_link(file)? {
        return Err(invalid());
    }
    Directory::identity(file)
}

// Serialize the final comparison and publication across Settings windows.
// A second editor cannot commit text rendered from an older definition.
static WRITERS: Mutex<()> = Mutex::new(());

fn changed() -> io::Error {
    io::Error::other("the definition changed while saving it; reload and try again")
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid definition path or file type",
    )
}

pub(in crate::config) struct Definition<'a> {
    root: &'a Path,
    target: &'a Path,
    scope: ConfigScope,
    limit: u64,
}

impl<'a> Definition<'a> {
    pub(in crate::config) fn new(
        paths: &'a ConfigPaths,
        scope: ConfigScope,
        target: &'a Path,
        limit: u64,
    ) -> Self {
        let root = match scope {
            ConfigScope::Project => &paths.workspace_root,
            ConfigScope::Global => &paths.global_config_dir,
        };
        Self {
            root,
            target,
            scope,
            limit,
        }
    }

    fn parent(&self, target: &Path, create: bool) -> io::Result<Directory> {
        let parent = target.parent().ok_or_else(invalid)?;
        let relative = parent.strip_prefix(self.root).map_err(|_| invalid())?;
        if relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
            || (self.scope == ConfigScope::Project && !relative.starts_with(".opencode"))
        {
            return Err(invalid());
        }
        // Only the trusted global configuration root may need bootstrapping.
        if create && self.scope == ConfigScope::Global {
            fs::create_dir_all(self.root)?;
        }
        let mut dir = Directory::open(&self.root.canonicalize()?)?;
        for component in relative.iter() {
            dir = dir.child(component, create)?;
        }
        Ok(dir)
    }

    pub(in crate::config) fn read(&self) -> io::Result<String> {
        let dir = self.parent(self.target, false)?;
        read_text(
            dir.file(self.target.file_name().ok_or_else(invalid)?, false)?,
            self.limit,
        )
    }

    pub(in crate::config) fn write(&self, previous: Option<&str>, content: &str) -> io::Result<()> {
        if content.len() as u64 > self.limit {
            return Err(too_large(self.limit));
        }
        let _writer = WRITERS.lock().map_err(|_| changed())?;
        let dir = self.parent(self.target, previous.is_none())?;
        let leaf = self.target.file_name().ok_or_else(invalid)?;
        let temporary = format!(".definition-{}.tmp", Uuid::new_v4());
        publish(
            &dir,
            OsStr::new(&temporary),
            leaf,
            content,
            previous.is_some(),
            || {
                let current = self.parent(self.target, false)?;
                if !dir.same(&current)? {
                    return Err(changed());
                }
                if let Some(expected) = previous {
                    let saved = read_text(dir.file(leaf, false)?, self.limit)?;
                    if saved != expected {
                        return Err(changed());
                    }
                }
                Ok(())
            },
        )
    }

    pub(in crate::config) fn delete(&self) -> io::Result<()> {
        let _writer = WRITERS.lock().map_err(|_| changed())?;
        let dir = self.parent(self.target, false)?;
        let leaf = self.target.file_name().ok_or_else(invalid)?;
        check_file(&dir.file(leaf, false)?)?;
        dir.remove(leaf, false)
    }

    /// Only remove an empty directory below the scope root, never a tree.
    pub(in crate::config) fn remove_empty(&self, path: &Path) -> io::Result<()> {
        let dir = self.parent(path, false)?;
        dir.remove(path.file_name().ok_or_else(invalid)?, true)
    }
}

fn check_file(file: &File) -> io::Result<fs::Metadata> {
    let meta = file.metadata()?;
    if !meta.is_file() || linked(&meta) {
        return Err(invalid());
    }
    Ok(meta)
}

fn too_large(limit: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("definition exceeds the {limit}-byte limit"),
    )
}

/// Read a launch-time trust file through the same non-following
/// directories as Settings. Verify the canonical name still identifies
/// this single-link file before retaining any of its bytes.
pub(in crate::config) fn read_trust_file(
    path: &Path,
    limit: u64,
) -> io::Result<(std::path::PathBuf, String)> {
    if !path.is_absolute()
        || path.components().count() > 96
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(invalid());
    }
    #[cfg(windows)]
    if !super::local_disk(path) {
        return Err(invalid());
    }
    let open = |p: &Path| {
        Directory::open(p.parent().ok_or_else(invalid)?)?
            .file(p.file_name().ok_or_else(invalid)?, false)
    };
    let file = open(path)?;
    let id = file_id(&file)?;
    let canonical = path.canonicalize()?;
    if file_id(&open(&canonical)?)? != id {
        return Err(invalid());
    }
    Ok((canonical, read_text(file, limit)?))
}

fn read_text(file: File, limit: u64) -> io::Result<String> {
    if check_file(&file)?.len() > limit {
        return Err(too_large(limit));
    }
    let mut text = String::new();
    file.take(limit.saturating_add(1))
        .read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(too_large(limit));
    }
    Ok(text)
}

fn publish(
    dir: &Directory,
    temporary: &OsStr,
    target: &OsStr,
    content: &str,
    replace: bool,
    verify: impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    // On create_new failure the name belongs to someone else. No cleanup.
    let mut file = dir.file(temporary, true)?;
    let proof = StagedConfigFile::new(&file, &[content.as_bytes()])?;
    let prepare = (|| {
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        verify()
    })();
    drop(file);
    let owned = || {
        dir.file(temporary, false)
            .and_then(|file| file_id(&file))
            .is_ok_and(|id| id == proof.id)
    };
    let result = prepare.and_then(|()| {
        let start = std::time::Instant::now();
        loop {
            proof.verify_file(dir.file(temporary, false)?)?;
            match dir.commit(temporary, target, replace) {
                Err(error) if wait_for_busy_rename(start, &error) => verify()?,
                result => return result,
            }
        }
    });
    if result.is_err() && owned() {
        let _ = dir.remove(temporary, false);
    }
    result
}

#[cfg(test)]
pub(in crate::config) fn replace_file(temp: &Path, target: &Path) -> io::Result<()> {
    let parent = target.parent().ok_or_else(invalid)?;
    if temp.parent() != Some(parent) {
        return Err(invalid());
    }
    Directory::open(&parent.canonicalize()?)?.commit(
        temp.file_name().ok_or_else(invalid)?,
        target.file_name().ok_or_else(invalid)?,
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, ConfigPaths) {
        let root = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path(),
        );
        (root, paths)
    }

    #[test]
    fn create_and_edit_never_clobber_a_different_version() {
        let (_root, paths) = fixture();
        for (scope, folder) in [
            (ConfigScope::Project, &paths.project_commands_dir),
            (ConfigScope::Global, &paths.global_commands_dir),
        ] {
            let target = folder.join("test.md");
            let entry = Definition::new(&paths, scope, &target, 32);
            entry.write(None, "first").unwrap();
            let original = entry.read().unwrap();
            assert!(entry.write(None, "late create").is_err());
            assert_eq!(entry.read().unwrap(), "first");
            fs::write(&target, "second").unwrap();
            assert!(entry.write(Some(&original), "stale edit").is_err());
            assert_eq!(entry.read().unwrap(), "second");
            entry.write(Some("second"), "fresh").unwrap();
            assert_eq!(entry.read().unwrap(), "fresh");
            assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
            entry.delete().unwrap();
            assert!(!target.exists());
        }
    }

    #[test]
    fn rejected_names_and_oversize_input_leave_disk_alone() {
        let (root, paths) = fixture();
        for target in [
            root.path().join("unrelated.md"),
            paths.project_skills_dir.join("../../unrelated.md"),
        ] {
            let file = Definition::new(&paths, ConfigScope::Project, &target, 32);
            assert!(file.write(None, "text").is_err());
            assert!(file.delete().is_err());
        }
        assert!(!paths.project_opencode_dir.exists());
        let target = paths.project_agents_dir.join("limit.md");
        let entry = Definition::new(&paths, ConfigScope::Project, &target, 4);
        entry.write(None, "four").unwrap();
        assert!(entry.write(Some("four"), "eight").is_err());
        assert_eq!(entry.read().unwrap(), "four");
        fs::write(&target, "too many bytes").unwrap();
        assert!(entry.read().is_err());
        assert!(entry.write(Some("four"), "text").is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "too many bytes");
    }

    #[test]
    fn never_unlink_an_unowned_temp_or_a_previous_save() {
        let (root, _) = fixture();
        let directory = Directory::open(&root.path().canonicalize().unwrap()).unwrap();
        let target = root.path().join("saved.md");
        fs::write(&target, "previous").unwrap();
        let temporary = root.path().join("reserved.tmp");
        fs::write(&temporary, "someone else").unwrap();
        let save = |name: &str| {
            publish(
                &directory,
                OsStr::new(name),
                OsStr::new("saved.md"),
                "new",
                true,
                || Err(changed()),
            )
        };
        assert!(save("reserved.tmp").is_err());
        assert_eq!(fs::read_to_string(&temporary).unwrap(), "someone else");
        assert!(save("owned.tmp").is_err());
        assert!(!root.path().join("owned.tmp").exists());
        assert!(replace_file(&root.path().join("missing.tmp"), &target).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "previous");
    }

    #[cfg(unix)]
    #[test]
    fn substituted_temp_and_redirected_parent_never_publish() {
        use std::os::unix::fs::symlink;
        let (root, paths) = fixture();
        let target = paths.project_skills_dir.join("example/SKILL.md");
        let entry = Definition::new(&paths, ConfigScope::Project, &target, 32);
        entry.write(None, "first").unwrap();
        let dir = entry.parent(&target, false).unwrap();
        let stage = target.with_file_name("test.tmp");
        let result = publish(
            &dir,
            OsStr::new("test.tmp"),
            OsStr::new("SKILL.md"),
            "new",
            true,
            || {
                fs::remove_file(&stage)?;
                fs::write(&stage, "foreign")
            },
        );
        assert!(result.is_err());
        assert_eq!(entry.read().unwrap(), "first");
        assert_eq!(fs::read_to_string(&stage).unwrap(), "foreign");
        let old = root.path().join("previous");
        fs::rename(&paths.project_skills_dir, &old).unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(outside.path().join("example")).unwrap();
        let external = outside.path().join("example/SKILL.md");
        fs::write(&external, "first").unwrap();
        symlink(outside.path(), &paths.project_skills_dir).unwrap();
        assert!(entry.read().is_err());
        assert!(entry.write(Some("first"), "wrong").is_err());
        assert!(entry.delete().is_err());
        assert!(entry.remove_empty(target.parent().unwrap()).is_err());
        assert_eq!(fs::read_to_string(external).unwrap(), "first");
        assert_eq!(
            fs::read_to_string(old.join("example/SKILL.md")).unwrap(),
            "first"
        );
    }

    #[cfg(windows)]
    #[test]
    fn retry_after_a_sharing_violation_is_bound_to_the_original_review() {
        use std::{cell::Cell, os::windows::fs::OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        for invalidate in [true, false] {
            let (root, _paths) = fixture();
            let target = root.path().join("saved.md");
            fs::write(&target, "old").unwrap();
            let dir = Directory::open(&root.path().canonicalize().unwrap()).unwrap();
            let handle = Cell::new(Some(
                File::options()
                    .read(true)
                    .share_mode(FILE_SHARE_READ)
                    .open(&target)
                    .unwrap(),
            ));
            let checks = Cell::new(0);
            let result = publish(
                &dir,
                OsStr::new("stage.tmp"),
                OsStr::new("saved.md"),
                "updated",
                true,
                || {
                    checks.set(checks.get() + 1);
                    if checks.get() == 2 {
                        drop(handle.take());
                        if invalidate {
                            fs::write(&target, "late edit")?;
                        }
                    }
                    if fs::read_to_string(&target)? != "old" {
                        return Err(changed());
                    }
                    Ok(())
                },
            );
            assert!(checks.get() >= 2);
            assert_eq!(result.is_err(), invalidate);
            assert_eq!(
                fs::read_to_string(&target).unwrap(),
                if invalidate { "late edit" } else { "updated" }
            );
            assert!(!root.path().join("stage.tmp").exists());
        }
    }

    #[cfg(windows)]
    #[test]
    fn locked_destination_fails_without_deleting_old_data() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        let (_root, paths) = fixture();
        let target = paths.project_agents_dir.join("busy.md");
        let entry = Definition::new(&paths, ConfigScope::Project, &target, 64);
        entry.write(None, "previous").unwrap();
        let lock = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&target)
            .unwrap();
        assert!(entry.write(Some("previous"), "new").is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "previous");
        assert_eq!(fs::read_dir(&paths.project_agents_dir).unwrap().count(), 1);
        drop(lock);
        entry.write(Some("previous"), "retry").unwrap();
        assert_eq!(entry.read().unwrap(), "retry");
    }
}
