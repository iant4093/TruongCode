//! Regression tests for path-scoped incremental snapshot staging (T4.6).
//!
//! The first snapshot of a workspace still seeds the hidden repository's index
//! with every non-ignored file. Later snapshots must only restage the paths
//! passed to `snapshot` (plus tracked paths that disappeared) while keeping the
//! full-tree capture and the existing restore semantics intact.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use opencode_core::snapshot::SnapshotManager;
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

    // Path-scoped staging must not re-scan the 1,000-file workspace: the old
    // full `git add -A` took roughly as long as the initial seed. Timing
    // assertions are noisy on shared CI machines, so only assert the robust
    // direction (a single-file incremental snapshot is cheaper than seeding
    // 1,000 files); the probe under `perf/` measures the real ratio.
    assert!(
        warm < cold,
        "incremental snapshot ({warm:?}) should be cheaper than the initial seed ({cold:?})"
    );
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
    let _ = seed;
}
