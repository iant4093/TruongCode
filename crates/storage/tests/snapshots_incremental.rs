//! Regression tests for path-scoped incremental snapshot staging (T4.6).
//!
//! The first snapshot of a workspace still seeds the hidden repository's index
//! with every non-ignored file. Later snapshots must only restage the paths
//! passed to `snapshot` (plus tracked paths that disappeared) while keeping the
//! full-tree capture and the existing restore semantics intact.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use opencode_core::snapshot::{SnapshotError, SnapshotManager};
use opencode_storage::snapshots::GitSnapshotManager;
use tempfile::TempDir;
use uuid::Uuid;

struct Fixture {
    /// Keeps the temporary workspace/state directories alive for the test.
    _root: TempDir,
    workspace: PathBuf,
    session_id: Uuid,
    manager: GitSnapshotManager,
}

fn insert_session_row(db_path: &Path, session_id: Uuid, workspace: &Path) {
    let connection = rusqlite::Connection::open(db_path).expect("open database");
    connection
        .execute(
            "INSERT INTO sessions \
             (id, title, workspace_path, mode, model_id, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                session_id.to_string(),
                "snapshot incremental test",
                workspace.to_string_lossy(),
                "build",
                "test-model",
                1_i64,
                1_i64,
            ],
        )
        .expect("insert session row");
}

async fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("temp dir");
    let workspace = root.path().join("workspace");
    let state_root = root.path().join("state");
    let db_path = root.path().join("data").join("opencode.db");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let session_id = Uuid::new_v4();
    let manager = GitSnapshotManager::new(workspace.clone(), state_root, db_path.clone())
        .expect("construct manager");
    // First call migrates a brand-new database; then the session row can exist.
    assert_eq!(manager.latest(session_id).await.expect("fresh query"), None);
    insert_session_row(&db_path, session_id, &workspace);
    Fixture {
        _root: root,
        workspace,
        session_id,
        manager,
    }
}

impl Fixture {
    fn write(&self, relative: &str, content: &str) -> PathBuf {
        let path = self.workspace.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent directory");
        }
        std::fs::write(&path, content).expect("write workspace file");
        path
    }

    fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.workspace.join(relative)).expect("read workspace file")
    }

    fn exists(&self, relative: &str) -> bool {
        self.workspace.join(relative).exists()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("--git-dir")
            .arg(self.manager.git_dir())
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn tree_names(&self, tree_oid: &str) -> Vec<String> {
        self.git(&["ls-tree", "-r", "--name-only", tree_oid])
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn raw_names(&self, tree_oid: &str) -> Vec<String> {
        self.git(&["ls-tree", "-r", "-z", "--name-only", tree_oid])
            .split_terminator('\0')
            .map(str::to_owned)
            .collect()
    }

    fn tree_file(&self, tree_oid: &str, path: &str) -> String {
        self.git(&["show", &format!("{tree_oid}:{path}")])
    }
}

#[tokio::test]
async fn later_snapshots_stage_only_touched_paths_but_keep_the_seeded_tree() {
    let fixture = fixture().await;
    let a = fixture.write("a.txt", "a0\n");
    let untouched = fixture.write("keep/untouched.txt", "u0\n");
    let old = fixture.write("old.txt", "old0\n");

    // First snapshot: full seed of the workspace, even though only a.txt and
    // old.txt are recorded as touched.
    let first = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[a.clone(), old.clone()],
        )
        .await
        .expect("first snapshot");
    assert_eq!(first.files, vec!["a.txt".to_owned(), "old.txt".to_owned()]);
    let seeded = fixture.tree_names(&first.git_tree_oid);
    for expected in ["a.txt", "keep/untouched.txt", "old.txt"] {
        assert!(
            seeded.contains(&expected.to_owned()),
            "first snapshot must seed `{expected}`: {seeded:?}"
        );
    }

    // Edit a, edit an unrelated file, delete another tracked file.
    fixture.write("a.txt", "a1\n");
    fixture.write("keep/untouched.txt", "u1\n");
    std::fs::remove_file(&old).expect("delete old.txt");

    let second = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[a.clone(), old.clone()],
        )
        .await
        .expect("second snapshot");
    let names = fixture.tree_names(&second.git_tree_oid);
    assert!(names.contains(&"a.txt".to_owned()));
    assert!(
        names.contains(&"keep/untouched.txt".to_owned()),
        "untouched seeded files stay in later trees: {names:?}"
    );
    assert!(
        !names.contains(&"old.txt".to_owned()),
        "a deleted tracked path must be staged out of the tree: {names:?}"
    );
    assert_eq!(fixture.tree_file(&second.git_tree_oid, "a.txt"), "a1\n");
    assert_eq!(
        fixture.tree_file(&second.git_tree_oid, "keep/untouched.txt"),
        "u0\n",
        "untouched files keep their seeded content: they are not restaged"
    );

    // Restore semantics are unchanged: only recorded files are restored/cleaned.
    fixture
        .manager
        .restore(second.id)
        .await
        .expect("restore second");
    assert_eq!(fixture.read("a.txt"), "a1\n");
    assert!(!fixture.exists("old.txt"));
    assert_eq!(
        fixture.read("keep/untouched.txt"),
        "u1\n",
        "files outside the snapshot scope are left alone"
    );
    fixture
        .manager
        .restore(first.id)
        .await
        .expect("restore first");
    assert_eq!(fixture.read("a.txt"), "a0\n");
    assert_eq!(fixture.read("old.txt"), "old0\n");
    assert_eq!(fixture.read("keep/untouched.txt"), "u1\n");
    let _ = untouched;
}

#[tokio::test]
async fn new_file_recorded_before_it_exists_is_skipped_then_staged_once_created() {
    let fixture = fixture().await;
    let existing = fixture.write("existing.txt", "e0\n");
    let created = fixture.workspace.join("src").join("new.rs");

    // `write` snapshots before creating the file: the target does not exist
    // yet and must not make `git add` fail.
    let first = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[existing.clone(), created.clone()],
        )
        .await
        .expect("snapshot before the new file exists");
    assert_eq!(
        first.files,
        vec!["existing.txt".to_owned(), "src/new.rs".to_owned()]
    );
    assert!(
        !fixture
            .tree_names(&first.git_tree_oid)
            .contains(&"src/new.rs".to_owned()),
        "a not-yet-created path cannot be in the tree"
    );

    fixture.write("src/new.rs", "created\n");
    let second = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[existing.clone(), created.clone()],
        )
        .await
        .expect("snapshot after the new file exists");
    assert!(fixture
        .tree_names(&second.git_tree_oid)
        .contains(&"src/new.rs".to_owned()));
    assert_eq!(
        fixture.tree_file(&second.git_tree_oid, "src/new.rs"),
        "created\n"
    );

    // Restoring the first snapshot removes the recorded path that was absent
    // from its tree (existing restore semantics).
    fixture
        .manager
        .restore(first.id)
        .await
        .expect("restore first");
    assert!(!fixture.exists("src/new.rs"));
    assert_eq!(fixture.read("existing.txt"), "e0\n");
}

#[tokio::test]
async fn multi_path_patch_snapshot_stages_modified_created_and_deleted_paths() {
    let fixture = fixture().await;
    let a = fixture.write("src/a.rs", "a0\n");
    let b = fixture.write("src/b.rs", "b0\n");
    let c = fixture.write("src/c.rs", "c0\n");
    let d = fixture.workspace.join("src").join("d.rs");

    let seed = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[a.clone(), b.clone(), c.clone()],
        )
        .await
        .expect("seed snapshot");

    // One apply_patch-style snapshot covering modify a, keep b, delete c, add d.
    fixture.write("src/a.rs", "a1\n");
    fixture.write("src/d.rs", "d0\n");
    std::fs::remove_file(&c).expect("delete c");

    let patch = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[a.clone(), b.clone(), c.clone(), d.clone()],
        )
        .await
        .expect("patch snapshot");
    let names = fixture.tree_names(&patch.git_tree_oid);
    assert!(names.contains(&"src/a.rs".to_owned()));
    assert!(names.contains(&"src/b.rs".to_owned()));
    assert!(names.contains(&"src/d.rs".to_owned()));
    assert!(
        !names.contains(&"src/c.rs".to_owned()),
        "deleted path must be staged out: {names:?}"
    );
    assert_eq!(fixture.tree_file(&patch.git_tree_oid, "src/a.rs"), "a1\n");
    assert_eq!(fixture.tree_file(&patch.git_tree_oid, "src/b.rs"), "b0\n");
    assert_eq!(fixture.tree_file(&patch.git_tree_oid, "src/d.rs"), "d0\n");

    fixture
        .manager
        .restore(patch.id)
        .await
        .expect("restore patch");
    assert_eq!(fixture.read("src/a.rs"), "a1\n");
    assert_eq!(fixture.read("src/b.rs"), "b0\n");
    assert_eq!(fixture.read("src/d.rs"), "d0\n");
    assert!(!fixture.exists("src/c.rs"));

    fixture
        .manager
        .restore(seed.id)
        .await
        .expect("restore seed");
    assert_eq!(fixture.read("src/a.rs"), "a0\n");
    assert_eq!(fixture.read("src/c.rs"), "c0\n");
    assert_eq!(
        fixture.read("src/d.rs"),
        "d0\n",
        "d is outside the seed snapshot scope and must be left alone"
    );
}

#[tokio::test]
async fn incremental_snapshot_avoids_rescanning_the_workspace() {
    // A scheduler preemption during one Git child process can exceed the
    // cost of seeding all 1,000 tiny, identical files. Compare the same
    // strict direction over three independent cold/warm pairs. Verify each
    // pair separately, including changes outside the snapshot scope, so
    // even a single accidental full restage fails deterministically.
    let (mut cold, mut warm) = (Duration::ZERO, Duration::ZERO);
    for _ in 0..3 {
        let (seed, incremental) = measure_incremental_snapshot().await;
        cold += seed;
        warm += incremental;
    }
    assert!(
        warm < cold,
        "incremental snapshots ({warm:?}) should be cheaper than seeding ({cold:?})"
    );
}

async fn measure_incremental_snapshot() -> (Duration, Duration) {
    let fixture = fixture().await;
    let mut target: Option<PathBuf> = None;
    for dir in 0..20 {
        for file in 0..50 {
            let path = fixture.write(&format!("src/dir_{dir:02}/file_{file:02}.rs"), "x\n");
            if target.is_none() {
                target = Some(path);
            }
        }
    }
    let target = target.expect("a seeded file");

    let started = Instant::now();
    let seed = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&target),
        )
        .await
        .expect("seed snapshot");
    let cold = started.elapsed();

    fixture.write("src/dir_00/file_00.rs", "y\n");
    fixture.write("src/dir_19/file_49.rs", "unrelated working edit\n");
    fixture.write("src/untracked.rs", "must stay out\n");
    let started = Instant::now();
    let incremental = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&target),
        )
        .await
        .expect("incremental snapshot");
    let warm = started.elapsed();

    let names = fixture.tree_names(&incremental.git_tree_oid);
    assert_eq!(
        names.len(),
        1000,
        "all seeded files stay in the incremental tree"
    );
    assert_eq!(
        fixture.tree_file(&incremental.git_tree_oid, "src/dir_00/file_00.rs"),
        "y\n"
    );
    assert_ne!(seed.git_tree_oid, incremental.git_tree_oid);
    assert_eq!(
        fixture.tree_file(&seed.git_tree_oid, "src/dir_00/file_00.rs"),
        "x\n"
    );
    assert_eq!(
        fixture.tree_file(&incremental.git_tree_oid, "src/dir_19/file_49.rs"),
        "x\n"
    );
    assert!(!names.iter().any(|name| name == "src/untracked.rs"));
    assert_eq!(
        fixture.read("src/dir_19/file_49.rs"),
        "unrelated working edit\n"
    );
    (cold, warm)
}

#[tokio::test]
async fn incremental_deletions_treat_every_git_pathspec_as_a_literal_file() {
    let fixture = fixture().await;
    let names = [
        "src/[ab].txt",
        "src/東京 🦀.txt",
        "--all",
        #[cfg(unix)]
        ":!name",
        #[cfg(unix)]
        ":(invalid)name",
        #[cfg(unix)]
        "file\nwith\tspaces*?",
    ];
    let paths: Vec<_> = names
        .iter()
        .map(|name| fixture.write(name, "seed"))
        .collect();
    fixture.write("src/a.txt", "unrelated");
    fixture.write("name", "keep");
    let seed = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &paths)
        .await
        .unwrap();
    for path in &paths {
        std::fs::remove_file(path).unwrap();
    }
    fixture.write("src/a.txt", "newer");
    let mut deleted = paths.clone();
    deleted.push(PathBuf::from("name"));
    let delta = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &deleted)
        .await
        .unwrap();
    assert_eq!(
        fixture.raw_names(&delta.git_tree_oid),
        ["name", "src/a.txt"]
    );
    assert_eq!(
        fixture.tree_file(&delta.git_tree_oid, "src/a.txt"),
        "unrelated"
    );
    fixture.manager.restore(seed.id).await.unwrap();
    for name in names {
        assert_eq!(fixture.read(name), "seed");
    }
    fixture.manager.restore(delta.id).await.unwrap();
    assert!(paths.iter().all(|path| !path.exists()));
    assert_eq!(fixture.read("src/a.txt"), "newer");
    assert!(!fixture.workspace.join(".git").exists());
}

#[tokio::test]
async fn large_incremental_path_lists_preserve_order_scope_and_the_seeded_index() {
    let fixture = fixture().await;
    let names: Vec<_> = (0..260)
        .map(|n| format!("batch/{n:03} [abc] {}.txt", "x".repeat(126)))
        .collect();
    assert!(names.iter().map(String::len).sum::<usize>() > 32_767);
    for name in &names {
        fixture.write(name, "before");
    }
    fixture.write("keep.txt", "unchanged");
    fixture.write(".gitignore", "ignored.tmp\n");
    fixture.write("ignored.tmp", "secret");
    fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[])
        .await
        .unwrap();
    fixture.write("keep.txt", "do not stage");
    let mut paths = Vec::new();
    let mut expected = Vec::new();
    for (n, name) in names.iter().enumerate().rev() {
        let path = fixture.workspace.join(name);
        if n % 2 == 0 {
            std::fs::remove_file(&path).unwrap();
        } else {
            fixture.write(name, "after");
        }
        paths.extend([
            PathBuf::from(name),
            path,
            PathBuf::from(format!("./{name}")),
        ]);
        let absent = format!("missing/{name}");
        paths.push(PathBuf::from(&absent));
        expected.extend([name.clone(), absent]);
    }
    let changed = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &paths)
        .await
        .unwrap();
    assert_eq!(changed.files, expected);
    let stored = fixture.raw_names(&changed.git_tree_oid);
    assert_eq!(stored.len(), names.len() / 2 + 2);
    for (n, name) in names.iter().enumerate() {
        assert_eq!(stored.contains(name), n % 2 == 1, "{name}");
    }
    assert_eq!(
        fixture.tree_file(&changed.git_tree_oid, &names[259]),
        "after"
    );
    assert_eq!(fixture.tree_file(&changed.git_tree_oid, &names[1]), "after");
    assert_eq!(
        fixture.tree_file(&changed.git_tree_oid, "keep.txt"),
        "unchanged"
    );
    assert!(!stored.contains(&"ignored.tmp".to_owned()));
    assert!(!fixture.workspace.join(".git").exists());
}

#[tokio::test]
async fn snapshot_rejects_embedded_nul_before_any_path_list_is_staged() {
    let fixture = fixture().await;
    let target = fixture.write("tracked", "before");
    let seed = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&target),
        )
        .await
        .unwrap();
    fixture.write("tracked", "after");
    let err = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[target, PathBuf::from("missing\0tracked")],
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        SnapshotError::Other(_) | SnapshotError::Io(_)
    ));
    assert_eq!(
        fixture.manager.latest(fixture.session_id).await.unwrap(),
        Some(seed)
    );
    assert_eq!(fixture.read("tracked"), "after");
}

#[cfg(unix)]
#[tokio::test]
async fn lossy_names_and_metadata_errors_cannot_turn_into_a_different_snapshot_target() {
    use std::os::unix::ffi::OsStringExt;
    let fixture = fixture().await;
    fixture.write("real/name", "untouched");
    fixture.write("invalid�name", "untouched");
    fixture.write("file", "not a directory");
    let seed = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[])
        .await
        .unwrap();
    let invalid = PathBuf::from(std::ffi::OsString::from_vec(b"invalid\xffname".to_vec()));
    fixture.write(r"real\name", "distinct");
    // APFS rejects ill-formed UTF-8 at creation. A caller can still
    // request a snapshot of this path before attempting to create it.
    #[cfg(not(target_os = "macos"))]
    std::fs::write(fixture.workspace.join(&invalid), "distinct").unwrap();
    for path in [PathBuf::from(r"real\name"), invalid] {
        let err = fixture
            .manager
            .snapshot(fixture.session_id, Uuid::new_v4(), &[path])
            .await
            .unwrap_err();
        assert!(matches!(err, SnapshotError::Other(_)));
    }
    let err = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[PathBuf::from("file/child")],
        )
        .await
        .unwrap_err();
    assert!(matches!(err, SnapshotError::Io(_)), "{err:?}");
    assert_eq!(
        fixture.manager.latest(fixture.session_id).await.unwrap(),
        Some(seed)
    );
    assert_eq!(fixture.read("real/name"), "untouched");
    assert_eq!(fixture.read("invalid�name"), "untouched");
}

#[cfg(windows)]
#[tokio::test]
async fn native_windows_separators_share_a_single_normalized_incremental_entry() {
    let fixture = fixture().await;
    let path = fixture.write("src/[test] 東京.txt", "before");
    let seed = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&path),
        )
        .await
        .unwrap();
    std::fs::remove_file(&path).unwrap();
    let delta = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[
                PathBuf::from(r"src\[test] 東京.txt"),
                PathBuf::from("src/[test] 東京.txt"),
                path.clone(),
            ],
        )
        .await
        .unwrap();
    assert_eq!(delta.files, ["src/[test] 東京.txt"]);
    assert!(fixture.raw_names(&delta.git_tree_oid).is_empty());
    fixture.manager.restore(seed.id).await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "before");
    fixture.manager.restore(delta.id).await.unwrap();
    assert!(!path.exists());
}

fn emulate_older_record(fixture: &Fixture, id: Uuid, names: &[&str]) {
    let db = rusqlite::Connection::open(fixture.manager.db_path()).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE snapshots SET files_json=?1 WHERE id=?2",
            rusqlite::params![serde_json::to_string(names).unwrap(), id.to_string()],
        )
        .unwrap(),
        1
    );
}

#[tokio::test]
async fn older_records_validate_all_destinations_before_removing_an_existing_file() {
    let fixture = fixture().await;
    let saved = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[PathBuf::from("future")],
        )
        .await
        .unwrap();
    fixture.write("future", "keep");
    emulate_older_record(&fixture, saved.id, &["future", ".git/HEAD"]);
    let err = fixture.manager.restore(saved.id).await.unwrap_err();
    assert!(matches!(err, SnapshotError::Other(_)));
    assert_eq!(fixture.read("future"), "keep");
    assert!(!fixture.workspace.join(".git").exists());
}

#[tokio::test]
async fn unicode_spelling_matches_the_hidden_tree_for_live_deleted_and_legacy_names() {
    let fixture = fixture().await;
    let nfd = "cafe\u{301}.txt";
    let nfc = "café.txt";
    let original = fixture.write(nfd, "old");
    let composed = fixture.workspace.join(nfc);
    let paths = [original.clone(), composed.clone()];
    if !composed.exists() {
        // On byte-preserving filesystems these are independent files.
        fixture.write(nfc, "other");
        let captured = fixture
            .manager
            .snapshot(fixture.session_id, Uuid::new_v4(), &paths)
            .await;
        #[cfg(target_os = "macos")]
        if let Err(error) = &captured {
            // The volume holding the hidden index may compose names that
            // the workspace treats as distinct. A collision must fail closed.
            assert!(error.to_string().contains("ambiguous Unicode spelling"));
            assert!(fixture
                .manager
                .latest(fixture.session_id)
                .await
                .unwrap()
                .is_none());
            return;
        }
        let saved = captured.unwrap();
        assert_eq!(saved.files, [nfd, nfc]);
        fixture.write(nfd, "changed");
        fixture.write(nfc, "different");
        fixture.manager.restore(saved.id).await.unwrap();
        assert_eq!(fixture.read(nfd), "old");
        assert_eq!(fixture.read(nfc), "other");
        return;
    }

    let seed = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &paths)
        .await
        .unwrap();
    assert_eq!(seed.files, fixture.raw_names(&seed.git_tree_oid));
    assert_eq!(seed.files, [nfc]);
    fixture.write(nfc, "edited");
    let updated = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&original),
        )
        .await
        .unwrap();
    assert_eq!(updated.files, [nfc]);
    std::fs::remove_file(&original).unwrap();
    let deleted = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&original),
        )
        .await
        .unwrap();
    assert_eq!(deleted.files, [nfc]);
    assert!(fixture.raw_names(&deleted.git_tree_oid).is_empty());
    fixture.manager.restore(updated.id).await.unwrap();
    assert_eq!(fixture.read(nfd), "edited");
    emulate_older_record(&fixture, seed.id, &[nfd]);
    fixture.manager.restore(seed.id).await.unwrap();
    assert_eq!(fixture.read(nfc), "old");
    fixture.manager.restore(deleted.id).await.unwrap();
    assert!(!original.exists() && !composed.exists());
    let future = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &paths)
        .await
        .unwrap();
    assert_eq!(future.files, [nfc]);
    fixture.write(nfd, "created");
    fixture.manager.restore(future.id).await.unwrap();
    assert!(!original.exists());
}

#[tokio::test]
async fn mixed_ignored_incremental_add_preserves_prior_index_and_snapshot() {
    let fixture = fixture().await;
    let target = fixture.write("tracked", "old");
    fixture.write(".gitignore", "ignored.tmp\n");
    let ignored = fixture.write("ignored.tmp", "private");
    let seed = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[])
        .await
        .unwrap();
    fixture.write("tracked", "changed");
    let err = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[target, ignored])
        .await
        .unwrap_err();
    assert!(matches!(err, SnapshotError::Git(_)), "{err:?}");
    assert_eq!(
        fixture
            .manager
            .latest(fixture.session_id)
            .await
            .unwrap()
            .as_ref(),
        Some(&seed)
    );
    let next = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[PathBuf::from("future")],
        )
        .await
        .unwrap();
    assert_eq!(next.git_tree_oid, seed.git_tree_oid);
    assert_eq!(fixture.tree_file(&next.git_tree_oid, "tracked"), "old");
    assert_eq!(fixture.read("tracked"), "changed");
    assert_eq!(fixture.read("ignored.tmp"), "private");
    assert!(!fixture.workspace.join(".git").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn older_lossy_record_cannot_delete_unrelated_slash_path() {
    let fixture = fixture().await;
    fixture.write(r"real\name", "literal");
    let saved = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[PathBuf::from("future")],
        )
        .await
        .unwrap();
    assert!(fixture
        .raw_names(&saved.git_tree_oid)
        .contains(&r"real\name".to_owned()));
    emulate_older_record(&fixture, saved.id, &["future", "real/name"]);
    fixture.write("future", "keep");
    fixture.write("real/name", "unrelated");
    let err = fixture.manager.restore(saved.id).await.unwrap_err();
    assert!(
        err.to_string().contains("ambiguous legacy snapshot path"),
        "{err:?}"
    );
    assert_eq!(fixture.read("future"), "keep");
    assert_eq!(fixture.read("real/name"), "unrelated");
    assert_eq!(fixture.read(r"real\name"), "literal");
}

#[tokio::test]
async fn case_aliases_round_trip_without_merging_distinct_files() {
    let fixture = fixture().await;
    let name = "Src/[Readme].txt";
    let alias = "sRC/[README].TXT";
    let file = fixture.write(name, "before");
    let second = fixture.workspace.join(alias);
    let same = second.exists();
    if !same {
        fixture.write(alias, "independent");
    }
    let paths = [second.clone(), file.clone(), PathBuf::from(name)];
    let seed = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &paths)
        .await
        .unwrap();
    if same {
        assert_eq!(seed.files, [name]);
    } else {
        assert_eq!(seed.files, [alias, name]);
    }
    fixture.write(alias, "edited");
    let warm = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&second),
        )
        .await
        .unwrap();
    let selected = if same { name } else { alias };
    assert_eq!(warm.files, [selected]);
    assert_eq!(fixture.tree_file(&warm.git_tree_oid, selected), "edited");
    fixture.write(alias, "other");
    fixture.manager.restore(seed.id).await.unwrap();
    assert_eq!(fixture.read(name), "before");
    assert_eq!(
        fixture.read(alias),
        if same { "before" } else { "independent" }
    );
    fixture.manager.restore(warm.id).await.unwrap();
    assert_eq!(fixture.read(alias), "edited");
    assert_eq!(fixture.read(name), if same { "edited" } else { "before" });

    emulate_older_record(&fixture, seed.id, &[alias]);
    fixture.manager.restore(seed.id).await.unwrap();
    assert_eq!(fixture.read(name), "before");
    assert_eq!(
        fixture.read(alias),
        if same { "before" } else { "independent" }
    );
    assert!(!fixture.workspace.join(".git").exists());
}

#[tokio::test]
async fn case_only_rename_and_untracked_spelling_capture_current_bytes() {
    let fixture = fixture().await;
    let old = fixture.write("Readme", "old");
    let new = fixture.workspace.join("README");
    let same = new.exists();
    fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[])
        .await
        .unwrap();
    let target = if same { "Readme" } else { "README" };
    std::fs::rename(&old, &new).unwrap();
    fixture.write("README", "new");
    let extra = fixture.write("Notes", "notes");
    let second = if same { PathBuf::from("NOTES") } else { extra };
    let warm = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[new.clone(), second])
        .await
        .unwrap();
    assert_eq!(warm.files, [target, "Notes"]);
    assert_eq!(fixture.tree_file(&warm.git_tree_oid, target), "new");
    assert_eq!(fixture.tree_file(&warm.git_tree_oid, "Notes"), "notes");
    std::fs::remove_file(&new).unwrap();
    fixture.manager.restore(warm.id).await.unwrap();
    assert_eq!(fixture.read("README"), "new");
}

#[tokio::test]
async fn missing_case_variant_never_deletes_an_unrelated_file() {
    let fixture = fixture().await;
    let exact = fixture.write("Readme", "saved");
    let alias = fixture.workspace.join("README");
    let same = alias.exists();
    let seed = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&exact),
        )
        .await
        .unwrap();
    if same {
        std::fs::remove_file(&exact).unwrap();
        let err = fixture
            .manager
            .snapshot(
                fixture.session_id,
                Uuid::new_v4(),
                std::slice::from_ref(&alias),
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("ambiguous snapshot case"),
            "{err:?}"
        );
        fixture.write("future", "keep");
        emulate_older_record(&fixture, seed.id, &["future", "README"]);
        let err = fixture.manager.restore(seed.id).await.unwrap_err();
        assert!(
            err.to_string().contains("ambiguous snapshot case"),
            "{err:?}"
        );
        assert_eq!(fixture.read("future"), "keep");
        assert!(!exact.exists());
    } else {
        let future = fixture
            .manager
            .snapshot(
                fixture.session_id,
                Uuid::new_v4(),
                std::slice::from_ref(&alias),
            )
            .await
            .unwrap();
        assert_eq!(future.files, ["README"]);
        fixture.write("README", "new");
        fixture.manager.restore(future.id).await.unwrap();
        assert!(!alias.exists());
        assert_eq!(fixture.read("Readme"), "saved");
    }
}

#[tokio::test]
async fn differently_cased_git_metadata_is_never_a_snapshot_target() {
    let fixture = fixture().await;
    let seed = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[])
        .await
        .unwrap();
    fixture.write(".git/HEAD", "unchanged");
    fixture.write("future", "keep");
    let err = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[PathBuf::from(".GiT/HEAD")],
        )
        .await
        .unwrap_err();
    assert!(matches!(err, SnapshotError::Other(_)), "{err:?}");
    emulate_older_record(&fixture, seed.id, &["future", ".GiT/HEAD"]);
    assert!(matches!(
        fixture.manager.restore(seed.id).await,
        Err(SnapshotError::Other(_))
    ));
    assert_eq!(fixture.read(".git/HEAD"), "unchanged");
    assert_eq!(fixture.read("future"), "keep");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn legacy_case_spelling_also_resolves_decomposed_unicode() {
    let fixture = fixture().await;
    let original = fixture.write("Café.txt", "saved");
    let alias = fixture.workspace.join("CAFÉ.txt");
    let seed = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[original])
        .await
        .unwrap();
    let same = alias.exists();
    emulate_older_record(&fixture, seed.id, &["CAFE\u{301}.txt"]);
    fixture.write("CAFÉ.txt", "edited");
    fixture.manager.restore(seed.id).await.unwrap();
    assert_eq!(fixture.read("Café.txt"), "saved");
    assert_eq!(alias.exists(), same);
}

#[cfg(unix)]
#[tokio::test]
async fn legacy_case_link_never_proves_a_filesystem_alias() {
    let fixture = fixture().await;
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("outside");
    std::fs::write(&target, "untouched").unwrap();
    let link = fixture.workspace.join("Ref");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let alias = fixture.workspace.join("REF");
    let same = alias.exists();
    let saved = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&link),
        )
        .await
        .unwrap();
    emulate_older_record(&fixture, saved.id, &["future", "REF"]);
    fixture.write("future", "keep");
    let result = fixture.manager.restore(saved.id).await;
    if same {
        assert!(matches!(result, Err(SnapshotError::Other(_))), "{result:?}");
        assert_eq!(fixture.read("future"), "keep");
        let captured = fixture
            .manager
            .snapshot(fixture.session_id, Uuid::new_v4(), &[alias])
            .await;
        assert!(
            matches!(captured, Err(SnapshotError::Other(_))),
            "{captured:?}"
        );
    } else {
        result.unwrap();
        assert!(!fixture.exists("future"));
    }
    assert!(link.is_symlink());
    assert_eq!(std::fs::read_to_string(target).unwrap(), "untouched");
}

#[tokio::test]
async fn conflicting_stored_case_aliases_never_overwrite_each_other() {
    let fixture = fixture().await;
    fixture.write("Readme", "one");
    fixture.write("other", "two");
    let same = fixture.exists("README");
    let saved = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[])
        .await
        .unwrap();
    // Build a tree with two distinct names and blobs, as if captured on
    // a byte-sensitive volume, entirely in this temporary hidden index.
    let blob = fixture.git(&["rev-parse", ":other"]);
    fixture.git(&[
        "-c",
        "core.ignorecase=false",
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{},README", blob.trim()),
    ]);
    let tree = fixture.git(&["write-tree"]);
    let db = rusqlite::Connection::open(fixture.manager.db_path()).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE snapshots SET git_tree_oid=?1 WHERE id=?2",
            rusqlite::params![tree.trim(), saved.id.to_string()]
        )
        .unwrap(),
        1
    );
    emulate_older_record(&fixture, saved.id, &["future", "Readme", "README"]);
    fixture.write("Readme", "unchanged");
    fixture.write("future", "keep");
    let result = fixture.manager.restore(saved.id).await;
    if same {
        assert!(matches!(result, Err(SnapshotError::Other(_))), "{result:?}");
        assert_eq!(fixture.read("Readme"), "unchanged");
        assert_eq!(fixture.read("future"), "keep");
    } else {
        result.unwrap();
        assert_eq!(fixture.read("Readme"), "one");
        assert_eq!(fixture.read("README"), "two");
        assert!(!fixture.exists("future"));
    }
}

#[tokio::test]
async fn unicode_case_only_rename_uses_the_index_spelling() {
    let fixture = fixture().await;
    let original = fixture.write("École.txt", "old");
    let alias = fixture.workspace.join("école.txt");
    let same = alias.exists();
    fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[])
        .await
        .unwrap();
    std::fs::rename(&original, &alias).unwrap();
    fixture.write("école.txt", "edited");
    let saved = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&alias),
        )
        .await
        .unwrap();
    let stored = if same { "École.txt" } else { "école.txt" };
    assert_eq!(saved.files, [stored]);
    assert_eq!(fixture.tree_file(&saved.git_tree_oid, stored), "edited");
    fixture.write("école.txt", "other");
    fixture.manager.restore(saved.id).await.unwrap();
    assert_eq!(fixture.read("école.txt"), "edited");
}

#[tokio::test]
async fn missing_parent_does_not_stage_deletions_of_its_indexed_children() {
    let fixture = fixture().await;
    fixture.write("folder/child", "keep");
    let seed = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[])
        .await
        .unwrap();
    std::fs::remove_file(fixture.workspace.join("folder/child")).unwrap();
    std::fs::remove_dir(fixture.workspace.join("folder")).unwrap();
    let delta = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[PathBuf::from("folder")],
        )
        .await
        .unwrap();
    assert_eq!(delta.files, ["folder"]);
    assert_eq!(delta.git_tree_oid, seed.git_tree_oid);
    assert_eq!(
        fixture.tree_file(&delta.git_tree_oid, "folder/child"),
        "keep"
    );
}

#[tokio::test]
async fn blocked_deletion_skips_only_missing_targets_and_restores_a_sibling() {
    let fixture = fixture().await;
    let sibling = fixture.write("tracked", "before");
    let snapshot = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[
                sibling,
                fixture.workspace.join("folder/item"),
                fixture.workspace.join("folder/deeper/nested"),
            ],
        )
        .await
        .unwrap();
    fixture.write("tracked", "changed");
    let blocker = fixture.write("folder", "independent");
    fixture.manager.restore(snapshot.id).await.unwrap();
    assert_eq!(fixture.read("tracked"), "before");
    assert_eq!(fixture.read("folder"), "independent");
    assert!(std::fs::symlink_metadata(blocker).unwrap().is_file());
}

#[tokio::test]
async fn blocked_deletion_never_suppresses_required_writes() {
    let fixture = fixture().await;
    let sibling = fixture.write("tracked", "before");
    let needed = fixture.write("folder/deeper/nested", "must restore");
    let snapshot = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[sibling, needed.clone()],
        )
        .await
        .unwrap();
    fixture.write("tracked", "changed");
    std::fs::remove_file(needed).unwrap();
    std::fs::remove_dir(fixture.workspace.join("folder/deeper")).unwrap();
    std::fs::remove_dir(fixture.workspace.join("folder")).unwrap();
    fixture.write("folder", "independent");
    assert!(fixture.manager.restore(snapshot.id).await.is_err());
    assert_eq!(fixture.read("tracked"), "changed");
    assert_eq!(fixture.read("folder"), "independent");
}

#[cfg(unix)]
#[tokio::test]
async fn blocked_deletion_rejects_a_link_to_a_regular_file_or_its_parent() {
    use std::os::unix::fs::symlink;
    let fixture = fixture().await;
    let sibling = fixture.write("tracked", "before");
    let snapshot = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[sibling, fixture.workspace.join("x/deeper/nested")],
        )
        .await
        .unwrap();
    fixture.write("tracked", "after");
    let slot = fixture.workspace.join("x");
    let plain = fixture.write("plain", "independent");
    symlink(&plain, &slot).unwrap();
    assert!(fixture.manager.restore(snapshot.id).await.is_err());
    assert_eq!(fixture.read("tracked"), "after");
    assert_eq!(std::fs::read_link(&slot).unwrap(), plain);
    std::fs::remove_file(&slot).unwrap();
    let target = fixture.workspace.join("inner");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("deeper"), "blocker").unwrap();
    symlink(&target, &slot).unwrap();
    assert!(fixture.manager.restore(snapshot.id).await.is_err());
    assert_eq!(fixture.read("tracked"), "after");
    assert_eq!(fixture.read("plain"), "independent");
    assert_eq!(std::fs::read_link(&slot).unwrap(), target);
}

#[tokio::test]
async fn initial_ignored_file_never_becomes_a_deletion_record() {
    for ephemeral in [false, true] {
        let fixture = fixture().await;
        fixture.write(".gitignore", "*.local\n");
        let private = fixture.write("existing.local", "keep me");
        let editable = fixture.write("selected", "original");
        let paths = [editable.clone(), private];
        let capture = if ephemeral {
            fixture
                .manager
                .snapshot_ephemeral(fixture.session_id, Uuid::new_v4(), &paths)
                .await
        } else {
            fixture
                .manager
                .snapshot(fixture.session_id, Uuid::new_v4(), &paths)
                .await
        };
        assert!(matches!(capture, Err(SnapshotError::Git(_))), "{capture:?}");
        assert!(fixture
            .manager
            .latest(fixture.session_id)
            .await
            .unwrap()
            .is_none());
        assert!(!fixture.git(&["ls-files"]).contains("existing.local"));
        assert_eq!(fixture.read("existing.local"), "keep me");
        // A genuinely absent file is still a valid undo target.
        let next = fixture
            .manager
            .snapshot(
                fixture.session_id,
                Uuid::new_v4(),
                &[editable, PathBuf::from("new.txt")],
            )
            .await
            .unwrap();
        fixture.write("selected", "modified");
        fixture.write("new.txt", "fresh");
        fixture.manager.restore(next.id).await.unwrap();
        assert_eq!(fixture.read("selected"), "original");
        assert_eq!(fixture.read("existing.local"), "keep me");
        assert!(!fixture.workspace.join("new.txt").exists());
    }
}

fn make_nested_checkout(fixture: &Fixture) {
    let dir = fixture.workspace.join("nested");
    std::fs::create_dir(&dir).unwrap();
    let hooks = fixture._root.path().join("empty");
    std::fs::create_dir(&hooks).unwrap();
    for args in [
        &["init", "--quiet"][..],
        &[
            "commit",
            "--quiet",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "local fixture",
        ],
    ] {
        let result = Command::new("git")
            .current_dir(&dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                fixture._root.path().join("no-user-config"),
            )
            .env("GIT_TEMPLATE_DIR", &hooks)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    }
}

#[tokio::test]
async fn initial_and_incremental_captures_refuse_files_hidden_by_a_gitlink() {
    let fixture = fixture().await;
    make_nested_checkout(&fixture);
    let nested = fixture.write("nested/dirty", "local changes");
    assert!(fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&nested)
        )
        .await
        .is_err());
    assert!(fixture
        .manager
        .latest(fixture.session_id)
        .await
        .unwrap()
        .is_none());
    let plain = fixture.write("plain", "ordinary");
    let first = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&plain),
        )
        .await
        .unwrap();
    let dirty_again = fixture.write("nested/dirty", "new changes");
    let second = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[])
        .await
        .unwrap();
    assert_eq!(first.git_tree_oid, second.git_tree_oid);
    assert!(!fixture
        .tree_names(&first.git_tree_oid)
        .iter()
        .any(|name| name.starts_with("nested/")));
    assert!(fixture
        .manager
        .snapshot_ephemeral(fixture.session_id, Uuid::new_v4(), &[dirty_again])
        .await
        .is_err());
    assert!(fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[PathBuf::from("nested/future")]
        )
        .await
        .is_err());
    assert_eq!(fixture.read("nested/dirty"), "new changes");
    assert!(fixture
        .manager
        .latest(fixture.session_id)
        .await
        .unwrap()
        .is_some_and(|saved| saved == first || saved == second));
    assert!(!fixture.workspace.join(".git").exists());
}

#[tokio::test]
async fn legacy_gitlink_child_cannot_delete_a_file_even_after_the_checkout_is_replaced() {
    let fixture = fixture().await;
    make_nested_checkout(&fixture);
    let saved = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[])
        .await
        .unwrap();
    assert!(fixture
        .git(&["ls-tree", "-r", &saved.git_tree_oid])
        .contains("160000 commit"));
    std::fs::rename(
        fixture.workspace.join("nested"),
        fixture._root.path().join("previous"),
    )
    .unwrap();
    fixture.write("nested/dirty", "unrelated contents");
    fixture.write("future", "must survive");
    emulate_older_record(&fixture, saved.id, &["future", "nested/dirty"]);
    assert!(fixture.manager.restore(saved.id).await.is_err());
    assert_eq!(fixture.read("future"), "must survive");
    assert_eq!(fixture.read("nested/dirty"), "unrelated contents");
}

#[tokio::test]
async fn ignored_files_survive_legacy_undo_even_when_the_ignore_rule_was_removed() {
    for old in [true, false] {
        let fixture = fixture().await;
        let keep = fixture.write("ordinary", "before");
        fixture.write(".gitignore", "*.other\n");
        let path = "src/sub/local.tmp";
        if old {
            fixture.write("src/.gitignore", "sub/*.tmp\n");
            fixture.write(path, "original private work");
        }
        let mut record = fixture
            .manager
            .snapshot(fixture.session_id, Uuid::new_v4(), &[keep])
            .await
            .unwrap();
        if old {
            std::fs::remove_file(fixture.workspace.join("src/.gitignore")).unwrap();
        } else {
            fixture.write("src/.gitignore", "sub/*.tmp\n");
        }
        fixture.write(path, "current private work");
        fixture.write("ordinary", "after");
        let affected = ["ordinary", path];
        emulate_older_record(&fixture, record.id, &affected);
        record.files = affected.into_iter().map(str::to_owned).collect();
        for attempt in [
            fixture.manager.restore(record.id).await,
            fixture.manager.restore_record(&record).await,
        ] {
            assert!(
                matches!(attempt,Err(SnapshotError::Other(ref msg)) if msg.contains("ignored")),
                "{attempt:?}"
            );
            assert_eq!(fixture.read(path), "current private work");
            assert_eq!(fixture.read("ordinary"), "after");
        }
    }
}

#[tokio::test]
async fn ignore_rules_allow_negations_and_unusual_new_names_in_one_undo() {
    let fixture = fixture().await;
    fixture.write(".gitignore", "*.tmp\n");
    fixture.write("src/.gitignore", "!keep.tmp\n");
    fixture.write("src/untouched.tmp", "excluded");
    let names = &[
        PathBuf::from("src/keep.tmp"),
        PathBuf::from("src/[abc] two"),
        PathBuf::from("日本語"),
        #[cfg(unix)]
        PathBuf::from(":leading\nnewline"),
    ];
    let record = fixture
        .manager
        .snapshot_ephemeral(fixture.session_id, Uuid::new_v4(), names)
        .await
        .unwrap();
    for name in names {
        fixture.write(name.to_str().unwrap(), "new");
    }
    fixture.manager.restore(record.id).await.unwrap();
    for name in names {
        assert!(!fixture.workspace.join(name).exists(), "{name:?}");
    }
    assert_eq!(fixture.read("src/untouched.tmp"), "excluded");
}

#[tokio::test]
async fn ignored_nonexistent_names_do_not_block_unrelated_restoration() {
    let fixture = fixture().await;
    let before = fixture.write("present", "before");
    let record = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[before, PathBuf::from("new/ignored")],
        )
        .await
        .unwrap();
    fixture.write(".gitignore", "new/\n");
    fixture.write("present", "after");
    fixture.manager.restore(record.id).await.unwrap();
    assert_eq!(fixture.read("present"), "before");
    assert!(!fixture.workspace.join("new").exists());
}
