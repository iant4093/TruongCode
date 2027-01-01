//! Integration tests for `GitSnapshotManager` (T1.C2, Part B).
//!
//! Uses real `git` invocations against plain, non-Git `tempfile::TempDir`
//! workspaces with an injected state root and SQLite database path — never the
//! ambient `$HOME` or the repository's own `.git`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use tempfile::TempDir;
use uuid::Uuid;

use opencode_core::snapshot::{SnapshotError, SnapshotManager};
use opencode_storage::snapshots::{workspace_hash, GitSnapshotManager};

struct Fixture {
    root: TempDir,
    workspace: PathBuf,
    state_root: PathBuf,
    db_path: PathBuf,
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
                "snapshot test",
                workspace.to_string_lossy(),
                "build",
                "test-model",
                1_i64,
                1_i64,
            ],
        )
        .expect("insert session row");
}

fn insert_raw_row(
    db_path: &Path,
    id: Uuid,
    session_id: Uuid,
    git_tree_oid: &str,
    files_json: &str,
    created_at: i64,
) {
    let connection = rusqlite::Connection::open(db_path).expect("open database");
    connection
        .execute(
            "INSERT INTO snapshots \
             (id, session_id, message_id, git_tree_oid, files_json, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                id.to_string(),
                session_id.to_string(),
                Uuid::new_v4().to_string(),
                git_tree_oid,
                files_json,
                created_at,
            ],
        )
        .expect("insert snapshot row");
}

/// Deterministic recursive snapshot of a directory tree: relative path -> bytes.
fn dir_snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, directory: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = std::fs::read_dir(directory)
            .expect("read directory")
            .map(|entry| entry.expect("directory entry"))
            .collect();
        entries.sort_by_key(|entry| entry.path());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .expect("path under root")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((relative, std::fs::read(&path).expect("read file")));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

/// Create a workspace + injected state root + fresh database, and assert the
/// manager migrates a brand-new database on its first call.
async fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("temp dir");
    let workspace = root.path().join("workspace");
    let state_root = root.path().join("state");
    let db_path = root.path().join("data").join("opencode.db");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let session_id = Uuid::new_v4();
    let manager = GitSnapshotManager::new(workspace.clone(), state_root.clone(), db_path.clone())
        .expect("construct manager");
    assert!(!db_path.exists(), "database must start absent");
    assert_eq!(
        manager
            .latest(session_id)
            .await
            .expect("fresh database query"),
        None,
        "fresh database should be migrated and contain no snapshots"
    );
    assert!(db_path.is_file(), "first call must create the database");
    insert_session_row(&db_path, session_id, &workspace);
    Fixture {
        root,
        workspace,
        state_root,
        db_path,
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
}

#[tokio::test]
async fn snapshot_modify_restore_round_trip_in_plain_non_git_workspace() {
    let fixture = fixture().await;
    let main = fixture.write("src/main.rs", "fn main() { println!(\"original\"); }\n");
    fixture.write("notes.txt", "keep me\n");
    let created = fixture.workspace.join("src").join("created.rs");
    let root_created = fixture.workspace.join("new_root.txt");
    assert!(!fixture.workspace.join(".git").exists());

    let record = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[main.clone(), created.clone(), root_created.clone()],
        )
        .await
        .expect("snapshot");
    assert_eq!(
        record.files,
        vec![
            "src/main.rs".to_owned(),
            "src/created.rs".to_owned(),
            "new_root.txt".to_owned(),
        ]
    );
    assert_eq!(record.session_id, fixture.session_id);
    assert!(!record.git_tree_oid.is_empty());
    assert!(
        record.git_tree_oid.chars().all(|c| c.is_ascii_hexdigit()),
        "tree id should be a hex object id, got {}",
        record.git_tree_oid
    );
    assert!(record.created_at > 0);
    assert!(
        !fixture.workspace.join(".git").exists(),
        "snapshot must not create a workspace .git"
    );

    // Mutate a snapshot-scoped file, create the new files recorded as touched,
    // and edit an unrelated file that is not part of the snapshot scope.
    fixture.write("src/main.rs", "fn main() { println!(\"changed\"); }\n");
    fixture.write("src/created.rs", "fn created() {}\n");
    fixture.write("new_root.txt", "brand new\n");
    fixture.write("notes.txt", "edited after snapshot\n");

    fixture.manager.restore(record.id).await.expect("restore");
    assert_eq!(
        fixture.read("src/main.rs"),
        "fn main() { println!(\"original\"); }\n",
        "file bytes must be restored from the tree"
    );
    assert!(
        !fixture.exists("src/created.rs"),
        "new file absent from the captured tree must be removed"
    );
    assert!(
        !fixture.exists("new_root.txt"),
        "new root file absent from the captured tree must be removed"
    );
    assert_eq!(
        fixture.read("notes.txt"),
        "edited after snapshot\n",
        "files outside the snapshot scope must be left alone"
    );
    assert!(!fixture.workspace.join(".git").exists());

    // Restore is idempotent.
    fixture
        .manager
        .restore(record.id)
        .await
        .expect("second restore");
    assert_eq!(
        fixture.read("src/main.rs"),
        "fn main() { println!(\"original\"); }\n"
    );
    assert!(!fixture.exists("src/created.rs"));
    assert!(!fixture.exists("new_root.txt"));
    assert_eq!(fixture.read("notes.txt"), "edited after snapshot\n");
}

#[tokio::test]
async fn hidden_git_dir_lives_under_state_root_and_leaves_existing_git_untouched() {
    let fixture = fixture().await;

    // An existing user repository in the workspace: every byte must survive.
    let user_git = fixture.workspace.join(".git");
    std::fs::create_dir_all(&user_git).expect("create workspace .git");
    std::fs::write(user_git.join("HEAD"), "ref: refs/heads/user-branch\n").expect("write HEAD");
    std::fs::write(user_git.join("sentinel.txt"), "do not touch\n").expect("write sentinel");
    let before = dir_snapshot(&user_git);

    fixture.write("tracked.txt", "content\n");
    // Paths inside Git metadata are rejected before anything is captured.
    let error = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[user_git.join("HEAD")])
        .await
        .expect_err("paths inside .git must be rejected");
    assert!(matches!(error, SnapshotError::Other(_)), "{error:?}");
    assert_eq!(dir_snapshot(&user_git), before);

    let tracked = fixture.workspace.join("tracked.txt");
    let record = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[tracked])
        .await
        .expect("snapshot");

    fixture.write("tracked.txt", "changed\n");
    fixture.manager.restore(record.id).await.expect("restore");
    assert_eq!(fixture.read("tracked.txt"), "content\n");

    assert_eq!(
        dir_snapshot(&user_git),
        before,
        "the workspace's own .git must not be created, modified or read into the snapshot"
    );

    let canonical_workspace =
        std::fs::canonicalize(&fixture.workspace).expect("canonical workspace");
    let expected_hash = workspace_hash(&canonical_workspace);
    let manual_hash = blake3::hash(opencode_core::normalize_path(&canonical_workspace).as_bytes())
        .to_hex()
        .to_string();
    assert_eq!(expected_hash, manual_hash);
    assert_eq!(expected_hash.len(), 64);

    let expected_git_dir = fixture
        .state_root
        .join("opencode-rs")
        .join("snapshots")
        .join(&expected_hash);
    assert_eq!(
        fixture.manager.git_dir(),
        expected_git_dir.as_path(),
        "hidden git dir must live under the injected state root, keyed by workspace hash"
    );
    assert!(
        expected_git_dir.join("HEAD").is_file(),
        "hidden bare repository must be initialized"
    );
    assert!(
        !fixture.workspace.join("opencode-rs").exists(),
        "nothing should be created inside the workspace"
    );

    // The captured tree must not contain the user's `.git` contents.
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(&expected_git_dir)
        .args(["ls-tree", "-r", "--name-only"])
        .arg(&record.git_tree_oid)
        .output()
        .expect("run git ls-tree");
    assert!(output.status.success(), "ls-tree should succeed");
    let names = String::from_utf8_lossy(&output.stdout);
    assert!(
        names.lines().any(|line| line == "tracked.txt"),
        "snapshot tree should contain tracked.txt: {names}"
    );
    assert!(
        !names.lines().any(|line| line.starts_with(".git/")),
        "snapshot tree must not capture the workspace .git: {names}"
    );
}

#[tokio::test]
async fn independent_snapshots_restore_across_unlike_git_object_formats() {
    for (project, store, width) in [("sha256", "sha1", 40), ("sha1", "sha256", 64)] {
        let fixture = fixture().await;
        let hidden = fixture.manager.git_dir();
        std::fs::create_dir_all(hidden).unwrap();
        let empty = fixture.root.path().join("empty-config");
        std::fs::write(&empty, "").unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let mut command = Command::new("git");
            for (key, _) in std::env::vars_os() {
                if key
                    .to_string_lossy()
                    .to_ascii_uppercase()
                    .starts_with("GIT_")
                {
                    command.env_remove(key);
                }
            }
            let out = command
                .current_dir(dir)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", &empty)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?} {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(
            &fixture.workspace,
            &[
                "init",
                "--quiet",
                "--template=",
                &format!("--object-format={project}"),
            ],
        );
        git(
            hidden,
            &[
                "init",
                "--bare",
                "--quiet",
                "--template=",
                &format!("--object-format={store}"),
            ],
        );
        let tracked = fixture.write("entry.txt", "staged\n");
        git(&fixture.workspace, &["add", "--", "entry.txt"]);
        let metadata = fixture.workspace.join(".git");
        let before = dir_snapshot(&metadata);
        let mut records = Vec::new();
        for text in ["original unstaged\n", "subsequent edit\n"] {
            fixture.write("entry.txt", text);
            let record = fixture
                .manager
                .snapshot(
                    fixture.session_id,
                    Uuid::new_v4(),
                    std::slice::from_ref(&tracked),
                )
                .await
                .unwrap();
            assert_eq!(record.git_tree_oid.len(), width);
            records.push((record.id, text));
        }
        fixture.write("entry.txt", "after snapshots\n");
        for (id, text) in records {
            fixture.manager.restore(id).await.unwrap();
            assert_eq!(fixture.read("entry.txt"), text);
            assert_eq!(dir_snapshot(&metadata), before);
        }
        assert!(!hidden.join("objects/info/alternates").exists());
    }
}

#[tokio::test]
async fn multi_file_snapshot_persists_row_and_latest_orders_by_created_at_then_rowid() {
    let fixture = fixture().await;
    fixture.write("a.txt", "a0\n");
    fixture.write("b/b.txt", "b0\n");
    fixture.write("c.txt", "c0\n");
    let message_id = Uuid::new_v4();
    let absolute_a = fixture.workspace.join("a.txt");
    // Mix absolute, relative and non-normalized relative paths plus a duplicate.
    let paths = vec![
        absolute_a.clone(),
        PathBuf::from("b/b.txt"),
        PathBuf::from("./c.txt"),
        absolute_a,
    ];
    let record = fixture
        .manager
        .snapshot(fixture.session_id, message_id, &paths)
        .await
        .expect("snapshot");
    assert_eq!(
        record.files,
        vec!["a.txt".to_owned(), "b/b.txt".to_owned(), "c.txt".to_owned()],
        "files must be normalized workspace-relative strings"
    );
    assert_eq!(record.message_id, message_id);

    // Row persisted with the tree OID, normalized files, and matching metadata.
    let connection = rusqlite::Connection::open(&fixture.db_path).expect("open database");
    let (id, session_id, stored_message_id, tree_oid, files_json, created_at): (
        String,
        String,
        String,
        String,
        String,
        i64,
    ) = connection
        .query_row(
            "SELECT id, session_id, message_id, git_tree_oid, files_json, created_at \
             FROM snapshots WHERE id = ?1",
            [record.id.to_string()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .expect("select persisted snapshot row");
    assert_eq!(id, record.id.to_string());
    assert_eq!(session_id, fixture.session_id.to_string());
    assert_eq!(stored_message_id, message_id.to_string());
    assert_eq!(tree_oid, record.git_tree_oid);
    let files: Vec<String> = serde_json::from_str(&files_json).expect("decode files_json");
    assert_eq!(files, record.files);
    assert_eq!(created_at, record.created_at);

    // latest: None for an unknown session, newest row for this session.
    assert_eq!(
        fixture
            .manager
            .latest(Uuid::new_v4())
            .await
            .expect("latest unknown session"),
        None
    );
    assert_eq!(
        fixture
            .manager
            .latest(fixture.session_id)
            .await
            .expect("latest"),
        Some(record.clone())
    );

    // A later snapshot for the same session is returned as latest.
    fixture.write("a.txt", "a1\n");
    let newer = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[fixture.workspace.join("a.txt")],
        )
        .await
        .expect("second snapshot");
    assert_ne!(newer.id, record.id);
    assert!(!newer.git_tree_oid.is_empty());
    assert_eq!(
        fixture
            .manager
            .latest(fixture.session_id)
            .await
            .expect("latest"),
        Some(newer)
    );

    // Controlled timestamps: newest created_at wins; ties break by rowid DESC
    // regardless of insertion order of the older timestamp.
    let controlled_session = Uuid::new_v4();
    insert_session_row(&fixture.db_path, controlled_session, &fixture.workspace);
    insert_raw_row(
        &fixture.db_path,
        Uuid::new_v4(),
        controlled_session,
        "tree-old",
        "[]",
        100,
    );
    insert_raw_row(
        &fixture.db_path,
        Uuid::new_v4(),
        controlled_session,
        "tree-tie-first",
        "[]",
        300,
    );
    let tie_winner = Uuid::new_v4();
    insert_raw_row(
        &fixture.db_path,
        tie_winner,
        controlled_session,
        "tree-tie-second",
        "[]",
        300,
    );
    insert_raw_row(
        &fixture.db_path,
        Uuid::new_v4(),
        controlled_session,
        "tree-middle",
        "[]",
        200,
    );
    let latest = fixture
        .manager
        .latest(controlled_session)
        .await
        .expect("latest controlled")
        .expect("controlled row");
    assert_eq!(latest.id, tie_winner);
    assert_eq!(latest.git_tree_oid, "tree-tie-second");
    assert_eq!(latest.created_at, 300);
}

#[tokio::test]
async fn multi_step_undo_restores_older_and_newer_snapshots() {
    let fixture = fixture().await;
    fixture.write("file.txt", "v0\n");
    let file = fixture.workspace.join("file.txt");
    let old = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&file),
        )
        .await
        .expect("snapshot v0");

    fixture.write("file.txt", "v1\n");
    let new = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&file),
        )
        .await
        .expect("snapshot v1");

    fixture.write("file.txt", "v2\n");
    std::fs::remove_file(&file).expect("delete file before restoring");
    fixture
        .manager
        .restore(old.id)
        .await
        .expect("restore older");
    assert_eq!(fixture.read("file.txt"), "v0\n");
    fixture
        .manager
        .restore(new.id)
        .await
        .expect("restore newer");
    assert_eq!(fixture.read("file.txt"), "v1\n");
    fixture
        .manager
        .restore(old.id)
        .await
        .expect("restore older again");
    assert_eq!(fixture.read("file.txt"), "v0\n");
    // `latest` still reports the newest snapshot even after restoring old state.
    assert_eq!(
        fixture
            .manager
            .latest(fixture.session_id)
            .await
            .expect("latest"),
        Some(new.clone())
    );
    fixture
        .manager
        .restore(new.id)
        .await
        .expect("restore newer again");
    assert_eq!(fixture.read("file.txt"), "v1\n");
}

#[tokio::test]
async fn errors_are_typed_for_bad_paths_missing_rows_fk_and_git_failures() {
    let fixture = fixture().await;
    let root_path = fixture.root.path().to_path_buf();

    // A path outside the workspace is rejected with a typed error.
    std::fs::write(root_path.join("outside.txt"), "outside\n").expect("write outside file");
    let inside = fixture.write("inside.txt", "inside\n");
    let error = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[inside.clone(), root_path.join("outside.txt")],
        )
        .await
        .expect_err("path outside workspace must be rejected");
    assert!(
        matches!(error, SnapshotError::Other(_)),
        "expected typed Other error, got {error:?}"
    );
    assert!(
        error.to_string().contains("outside the workspace"),
        "{error}"
    );

    // Relative traversal out of the workspace is rejected too.
    let error = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[PathBuf::from("../outside.txt")],
        )
        .await
        .expect_err("relative traversal must be rejected");
    assert!(matches!(error, SnapshotError::Other(_)), "{error:?}");

    // Restoring an unknown snapshot id is NotFound.
    let missing_id = Uuid::new_v4();
    let error = fixture
        .manager
        .restore(missing_id)
        .await
        .expect_err("missing snapshot id");
    assert_eq!(error, SnapshotError::NotFound(missing_id));

    // Snapshotting with an unknown session violates the FK and is Storage.
    let error = fixture
        .manager
        .snapshot(
            Uuid::new_v4(),
            Uuid::new_v4(),
            &[PathBuf::from("inside.txt")],
        )
        .await
        .expect_err("unknown session must violate snapshots.session_id FK");
    assert!(
        matches!(error, SnapshotError::Storage(_)),
        "expected typed Storage error, got {error:?}"
    );

    // A real snapshot row whose tree object is missing yields a typed Git error.
    let good = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&inside),
        )
        .await
        .expect("good snapshot");
    let bad_tree_id = Uuid::new_v4();
    insert_raw_row(
        &fixture.db_path,
        bad_tree_id,
        fixture.session_id,
        "0000000000000000000000000000000000000000",
        "[]",
        1,
    );
    let error = fixture
        .manager
        .restore(bad_tree_id)
        .await
        .expect_err("missing tree object must fail");
    assert!(
        matches!(error, SnapshotError::Git(_)),
        "expected typed Git error, got {error:?}"
    );

    // A tampered row whose stored files escape the workspace is rejected before
    // any filesystem write outside the workspace.
    let escape_sentinel = root_path.join("escape.txt");
    std::fs::write(&escape_sentinel, "sentinel\n").expect("write escape sentinel");
    let traversal_id = Uuid::new_v4();
    insert_raw_row(
        &fixture.db_path,
        traversal_id,
        fixture.session_id,
        &good.git_tree_oid,
        "[\"../escape.txt\"]",
        1,
    );
    let error = fixture
        .manager
        .restore(traversal_id)
        .await
        .expect_err("stored path traversal must be rejected");
    assert!(
        matches!(error, SnapshotError::Other(_)),
        "expected typed Other error, got {error:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&escape_sentinel).expect("read sentinel"),
        "sentinel\n",
        "outside file must be untouched"
    );

    // Directories cannot be restored as bytes and are rejected as touched paths.
    fixture.write("nested/file.txt", "nested\n");
    let error = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[fixture.workspace.join("nested")],
        )
        .await
        .expect_err("directory path must be rejected");
    assert!(
        matches!(error, SnapshotError::Other(_)),
        "expected typed Other error, got {error:?}"
    );

    // A tampered row that targets the workspace's `.git` is rejected as well.
    let git_metadata_id = Uuid::new_v4();
    insert_raw_row(
        &fixture.db_path,
        git_metadata_id,
        fixture.session_id,
        &good.git_tree_oid,
        "[\".git/HEAD\"]",
        1,
    );
    let error = fixture
        .manager
        .restore(git_metadata_id)
        .await
        .expect_err("stored .git path must be rejected");
    assert!(
        matches!(error, SnapshotError::Other(_)),
        "expected typed Other error, got {error:?}"
    );
    assert!(
        !fixture.workspace.join(".git").exists(),
        "rejected restore must not create workspace .git"
    );

    // Construction fails with a typed error when the workspace does not exist.
    let error = GitSnapshotManager::new(
        root_path.join("missing-workspace"),
        fixture.state_root.clone(),
        fixture.db_path.clone(),
    )
    .expect_err("missing workspace root must be rejected");
    assert!(matches!(error, SnapshotError::Io(_)), "{error:?}");
}

#[tokio::test]
async fn concurrent_snapshots_are_serialized_and_all_persisted() {
    let fixture = fixture().await;
    fixture.write("shared.txt", "initial\n");
    let manager = Arc::new(fixture.manager.clone());
    let paths = vec![fixture.workspace.join("shared.txt")];

    let mut handles = Vec::new();
    for _ in 0..4 {
        let manager = Arc::clone(&manager);
        let session = fixture.session_id;
        let paths = paths.clone();
        handles.push(tokio::spawn(async move {
            manager.snapshot(session, Uuid::new_v4(), &paths).await
        }));
    }
    // A concurrent `latest` read must not corrupt or deadlock with snapshots.
    let _during = manager
        .latest(fixture.session_id)
        .await
        .expect("latest during snapshots");

    let mut ids = Vec::new();
    for handle in handles {
        let record = handle
            .await
            .expect("join snapshot task")
            .expect("concurrent snapshot succeeds");
        assert_eq!(record.files, vec!["shared.txt".to_owned()]);
        assert!(!record.git_tree_oid.is_empty());
        ids.push(record.id);
    }
    ids.sort();
    ids.dedup();
    assert_eq!(
        ids.len(),
        4,
        "each concurrent snapshot gets a distinct row id"
    );

    let connection = rusqlite::Connection::open(&fixture.db_path).expect("open database");
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM snapshots WHERE session_id = ?1",
            [fixture.session_id.to_string()],
            |row| row.get(0),
        )
        .expect("count snapshot rows");
    assert_eq!(count, 4);
    let latest = manager
        .latest(fixture.session_id)
        .await
        .expect("latest after snapshots")
        .expect("a snapshot row");
    assert!(ids.contains(&latest.id));
}

#[test]
fn workspace_hash_is_deterministic_and_hex_encoded() {
    let first = workspace_hash(Path::new("/tmp/workspace-one"));
    let second = workspace_hash(Path::new("/tmp/workspace-one"));
    let other = workspace_hash(Path::new("/tmp/workspace-two"));
    assert_eq!(first, second);
    assert_ne!(first, other);
    assert_eq!(first.len(), 64);
    assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
}

#[cfg(unix)]
#[tokio::test]
async fn restore_never_writes_through_a_workspace_symlink_to_outside() {
    let fixture = fixture().await;
    let outside = tempfile::tempdir().expect("outside tempdir");
    let outside_file = outside.path().join("outside.txt");
    std::fs::write(&outside_file, "outside-original\n").expect("write outside file");
    let link = fixture.workspace.join("link.txt");
    std::os::unix::fs::symlink(&outside_file, &link).expect("create escaping symlink");

    // Snapshot the symlink path (git records the symlink target string as a blob).
    let record = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&link),
        )
        .await
        .expect("snapshot symlink path");
    assert_eq!(record.files, vec!["link.txt".to_owned()]);

    // Simulate the old tool bug: the real outside target was modified.
    std::fs::write(&outside_file, "outside-edited\n").expect("modify outside target");

    fixture.manager.restore(record.id).await.expect("restore");

    assert_eq!(
        std::fs::read_to_string(&outside_file).expect("read outside file"),
        "outside-edited\n",
        "restore must never write through the workspace symlink to the outside target"
    );
    let metadata = std::fs::symlink_metadata(&link).expect("link metadata");
    assert!(
        !metadata.file_type().is_symlink(),
        "the symlink must be unlinked and replaced by a regular workspace file"
    );
    assert_eq!(
        std::fs::read_to_string(&link).expect("read restored path"),
        outside_file.to_string_lossy().into_owned(),
        "the recorded blob (the link target string) becomes a regular file inside the workspace"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn restore_refuses_a_symlinked_parent_that_escapes_the_workspace() {
    let fixture = fixture().await;
    let outside = tempfile::tempdir().expect("outside tempdir");
    std::fs::create_dir_all(outside.path().join("newdir")).expect("outside newdir");
    let outside_file = outside.path().join("escape.txt");
    std::fs::write(&outside_file, "outside-sentinel\n").expect("write outside sentinel");
    std::os::unix::fs::symlink(outside.path(), fixture.workspace.join("dirlink"))
        .expect("create escaping directory symlink");

    // A good snapshot tree so the crafted rows below have a valid git tree oid.
    let inside = fixture.write("inside.txt", "inside\n");
    let good = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&inside),
        )
        .await
        .expect("good snapshot");

    // Recorded path absent from the tree: old code would `remove_file` through
    // the symlinked parent and delete the outside file.
    let delete_id = Uuid::new_v4();
    insert_raw_row(
        &fixture.db_path,
        delete_id,
        fixture.session_id,
        &good.git_tree_oid,
        "[\"dirlink/escape.txt\"]",
        1,
    );
    let error = fixture
        .manager
        .restore(delete_id)
        .await
        .expect_err("restore through escaping parent must be rejected");
    assert!(
        matches!(error, SnapshotError::Other(_)),
        "expected typed Other error, got {error:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&outside_file).expect("read outside sentinel"),
        "outside-sentinel\n",
        "outside file must not be deleted through the symlinked parent"
    );

    // A missing child directory under the escaping parent must not be created
    // outside the workspace by `create_dir_all`.
    let create_id = Uuid::new_v4();
    insert_raw_row(
        &fixture.db_path,
        create_id,
        fixture.session_id,
        &good.git_tree_oid,
        "[\"dirlink/brand-new/deep/file.txt\"]",
        1,
    );
    let error = fixture
        .manager
        .restore(create_id)
        .await
        .expect_err("restore must reject creating directories through escaping parent");
    assert!(
        matches!(error, SnapshotError::Other(_)),
        "expected typed Other error, got {error:?}"
    );
    assert!(
        !outside.path().join("brand-new").exists(),
        "no directory may be created outside the workspace"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn restore_preserves_existing_file_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = fixture().await;
    let script = fixture.write("run.sh", "#!/bin/sh\necho one\n");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o640))
        .expect("set original mode");
    let record = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&script),
        )
        .await
        .expect("snapshot");
    fixture.write("run.sh", "#!/bin/sh\necho two\n");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).expect("change mode");

    fixture.manager.restore(record.id).await.expect("restore");
    assert_eq!(fixture.read("run.sh"), "#!/bin/sh\necho one\n");
    let mode = std::fs::metadata(&script)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        mode, 0o644,
        "restore replaces the file in place and keeps its current permissions (no mode regression)"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn restore_deleted_script_recovers_owner_execute_without_publishing_private_data() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = fixture().await;
    let script = fixture.write("run.sh", "#!/bin/sh\necho safe\n");
    let config = fixture.write("settings", "private");
    let current = fixture.write("current.sh", "keep explicit permission");
    let mode = |n| std::fs::Permissions::from_mode(n);
    std::fs::set_permissions(&script, mode(0o755)).unwrap();
    std::fs::set_permissions(&config, mode(0o600)).unwrap();
    std::fs::set_permissions(&current, mode(0o755)).unwrap();
    let paths = [script.clone(), config.clone(), current.clone()];
    let saved = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &paths)
        .await
        .unwrap();
    std::fs::remove_file(&script).unwrap();
    std::fs::remove_file(&config).unwrap();
    std::fs::set_permissions(&current, mode(0o4640)).unwrap();
    fixture.manager.restore(saved.id).await.unwrap();
    assert_eq!(fixture.read("run.sh"), "#!/bin/sh\necho safe\n");
    assert_eq!(fixture.read("settings"), "private");
    for (path, want) in [(script, 0o700), (config, 0o600), (current, 0o640)] {
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
            want,
            "{path:?}"
        );
    }
}

#[tokio::test]
async fn undo_stages_every_blob_before_removing_or_overwriting_a_live_file() {
    let fixture = fixture().await;
    let first = fixture.write("first", "before first");
    let created = fixture.workspace.join("created");
    let last = fixture.write("last", "missing object");
    let record = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[first, created, last])
        .await
        .unwrap();
    fixture.write("first", "manual change");
    fixture.write("created", "new file");
    fixture.write("last", "last change");
    let before = dir_snapshot(&fixture.workspace);
    // Delete just the final loose test blob in this fixture's hidden store.
    // Its tree and the earlier objects stay readable.
    let git = fixture.manager.git_dir();
    let reply = Command::new("git")
        .arg("--git-dir")
        .arg(git)
        .args([
            "rev-parse",
            "--verify",
            &format!("{}:last", record.git_tree_oid),
        ])
        .output()
        .unwrap();
    assert!(reply.status.success(), "{reply:?}");
    let oid = std::str::from_utf8(&reply.stdout).unwrap().trim();
    assert!(matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit()));
    let object = git.join("objects").join(&oid[..2]).join(&oid[2..]);
    // Git marks loose objects read-only on Windows. Moving one away
    // simulates loss without changing permissions or relying on unlink.
    std::fs::rename(&object, fixture.root.path().join("unavailable-object")).unwrap();
    let failed = fixture.manager.restore(record.id).await.unwrap_err();
    assert!(matches!(failed, SnapshotError::Git(_)), "{failed}");
    assert_eq!(dir_snapshot(&fixture.workspace), before);
    assert_eq!(
        fixture
            .manager
            .latest(fixture.session_id)
            .await
            .unwrap()
            .unwrap()
            .id,
        record.id
    );
    assert!(std::fs::read_dir(&fixture.workspace)
        .unwrap()
        .all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".truongcode-rewind-")));
}

#[tokio::test]
async fn undo_keeps_earlier_paths_intact_when_the_final_leaf_is_now_a_directory() {
    let fixture = fixture().await;
    let created = fixture.workspace.join("created.txt");
    let nested = fixture.write("sub/file.txt", "original");
    let last = fixture.write("last", "last");
    let record = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            &[created, nested.clone(), last.clone()],
        )
        .await
        .unwrap();
    fixture.write("created.txt", "created");
    std::fs::remove_file(&nested).unwrap();
    std::fs::remove_dir(nested.parent().unwrap()).unwrap();
    std::fs::remove_file(&last).unwrap();
    fixture.write("last/keep", "current folder");
    let before = dir_snapshot(&fixture.workspace);
    assert!(fixture.manager.restore(record.id).await.is_err());
    assert_eq!(dir_snapshot(&fixture.workspace), before);
    assert!(!fixture.workspace.join("sub").exists());
}

#[tokio::test]
async fn ordinary_undo_rejects_a_different_directory_at_the_same_workspace_name() {
    let fixture = fixture().await;
    let file = fixture.write("notes", "first");
    let record = fixture
        .manager
        .snapshot(fixture.session_id, Uuid::new_v4(), &[file])
        .await
        .unwrap();
    fixture.write("notes", "edited");
    let previous = fixture.root.path().join("previous");
    std::fs::rename(&fixture.workspace, &previous).unwrap();
    fixture.write("notes", "different project");
    assert!(fixture.manager.restore(record.id).await.is_err());
    assert_eq!(fixture.read("notes"), "different project");
    assert_eq!(std::fs::read(previous.join("notes")).unwrap(), b"edited");
}

#[tokio::test]
async fn undo_replaces_a_hard_link_and_leaves_the_other_name_unchanged() {
    let fixture = fixture().await;
    let file = fixture.write("file", "original");
    let record = fixture
        .manager
        .snapshot(
            fixture.session_id,
            Uuid::new_v4(),
            std::slice::from_ref(&file),
        )
        .await
        .unwrap();
    let outside = fixture.root.path().join("outside");
    std::fs::write(&outside, "kept").unwrap();
    std::fs::remove_file(&file).unwrap();
    std::fs::hard_link(&outside, &file).unwrap();
    fixture.manager.restore(record.id).await.unwrap();
    assert_eq!(fixture.read("file"), "original");
    assert_eq!(std::fs::read(outside).unwrap(), b"kept");
}

#[tokio::test]
async fn snapshot_manager_never_recreates_a_moved_history_or_adopts_another_native_file() {
    let profile = fixture().await;
    let saved = profile.db_path.with_extension("first");
    std::fs::rename(&profile.db_path, &saved).unwrap();
    assert!(matches!(
        profile.manager.latest(profile.session_id).await,
        Err(SnapshotError::Storage(_))
    ));
    assert!(!profile.db_path.exists());
    let other =
        opencode_storage::repository::SqliteRepository::open_history(&profile.db_path).unwrap();
    drop(other);
    let before = std::fs::read(&profile.db_path).unwrap();
    assert!(matches!(
        profile.manager.latest(profile.session_id).await,
        Err(SnapshotError::Storage(_))
    ));
    assert_eq!(std::fs::read(&profile.db_path).unwrap(), before);
    std::fs::remove_file(&profile.db_path).unwrap();
    std::fs::rename(saved, &profile.db_path).unwrap();
    assert!(profile
        .manager
        .latest(profile.session_id)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn snapshot_first_open_refuses_foreign_history_and_detached_sidecars_without_migrating() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    let path = root.path().join("foreign.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE unrelated(data TEXT); INSERT INTO unrelated VALUES ('keep');")
        .unwrap();
    drop(db);
    let prior = std::fs::read(&path).unwrap();
    let manager =
        GitSnapshotManager::new(workspace.clone(), root.path().join("state"), path.clone())
            .unwrap();
    let id = Uuid::new_v4();
    let error = manager.latest(id).await.unwrap_err();
    assert!(matches!(error, SnapshotError::Storage(_)));
    assert!(!error.to_string().contains("foreign.db"));
    assert_eq!(std::fs::read(&path).unwrap(), prior);
    assert!(!root.path().join("foreign.db-wal").exists());
    for suffix in ["wal", "shm", "journal"] {
        let main = root.path().join("missing.db");
        let side = root.path().join(format!("missing.db-{suffix}"));
        std::fs::write(&side, b"untouched").unwrap();
        let fresh =
            GitSnapshotManager::new(workspace.clone(), root.path().join("state"), main.clone())
                .unwrap();
        assert!(fresh.latest(id).await.is_err());
        assert!(!main.exists());
        assert_eq!(std::fs::read(&side).unwrap(), b"untouched");
        std::fs::remove_file(side).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn snapshot_writes_refuse_a_linked_database_or_companion_on_a_live_manager() {
    let profile = fixture().await;
    let original = profile.db_path.with_extension("original");
    let id = profile.session_id;
    let target = profile.write("sample.txt", "original contents");
    std::fs::rename(&profile.db_path, &original).unwrap();
    std::os::unix::fs::symlink(&original, &profile.db_path).unwrap();
    let capture = || {
        profile
            .manager
            .snapshot(id, Uuid::new_v4(), std::slice::from_ref(&target))
    };
    assert!(matches!(capture().await, Err(SnapshotError::Storage(_))));
    std::fs::remove_file(&profile.db_path).unwrap();
    std::fs::rename(&original, &profile.db_path).unwrap();
    for suffix in ["wal", "shm", "journal"] {
        let other = profile.root.path().join(format!("other-{suffix}"));
        let linked = profile
            .db_path
            .with_file_name(format!("opencode.db-{suffix}"));
        std::fs::write(&other, b"unchanged").unwrap();
        std::os::unix::fs::symlink(&other, &linked).unwrap();
        assert!(matches!(capture().await, Err(SnapshotError::Storage(_))));
        assert_eq!(std::fs::read(&other).unwrap(), b"unchanged");
        std::fs::remove_file(linked).unwrap();
    }
    assert_eq!(profile.manager.latest(id).await.unwrap(), None);
    let recorded = capture().await.unwrap();
    assert_eq!(
        profile.manager.latest(id).await.unwrap().unwrap().id,
        recorded.id
    );
}
