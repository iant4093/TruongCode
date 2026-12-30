//! Session maintenance against isolated temporary stores. Only the follow-up
//! run after preallocation sends a request, to a local cassette server.

mod support;

use std::process::{Command, Output};

use opencode_core::{normalize_path, now_millis, Message, MessagePart, Role};
use opencode_integrations::config::ConfigPaths;
use opencode_storage::repository::{NewSession, SqliteRepository};
use opencode_tui::runtime::{canonicalize_workspace, database_path};
use serde_json::{json, Value};
use tempfile::TempDir;
use uuid::Uuid;

struct Lab {
    root: TempDir,
    paths: ConfigPaths,
}

impl Lab {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let workspace = root.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        let paths = ConfigPaths::from_roots(
            root.path().join("cfg"),
            root.path().join("data"),
            canonicalize_workspace(&workspace).unwrap(),
        );
        // Maintenance must work even when the project's configuration is broken.
        std::fs::write(&paths.project_config, "malformed [").unwrap();
        Self { root, paths }
    }

    fn command(&self, args: &[&str]) -> Command {
        let root = self.root.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_opencode-rs"));
        command
            .args(args)
            .current_dir(&self.paths.workspace_root)
            .env("XDG_CONFIG_HOME", root.join("cfg"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("APPDATA", root.join("cfg"))
            .env("LOCALAPPDATA", root.join("data"));
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn offline(&self, args: &[&str]) -> Output {
        self.command(args)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .env_remove("OPENCODE_RS_MODELS")
            .output()
            .unwrap()
    }

    fn delete(&self, id: Uuid) -> Output {
        self.run(&["session", "delete", &id.to_string(), "--yes", "--json"])
    }
}

fn seed(repo: &SqliteRepository, workspace: &str, parent: Option<Uuid>) -> Uuid {
    let mut session = NewSession::new(workspace, "test").with_title("private title");
    if let Some(id) = parent {
        session = session.with_parent_id(id);
    }
    let id = repo.create_session(&session).unwrap().id;
    repo.append_message(&Message::new(
        id,
        Role::User,
        vec![MessagePart::text("private prompt")],
        now_millis(),
    ))
    .unwrap();
    repo.set_session_agent(id, Some("reviewer")).unwrap();
    id
}

#[test]
fn alias_rows_fail_listing_privately_and_cannot_archive_another_workspaces_chat() {
    for foreign in [false, true] {
        let lab = Lab::new();
        let path = database_path(&lab.paths);
        let repo = SqliteRepository::open(&path).unwrap();
        let workspace = normalize_path(&lab.paths.workspace_root);
        let primary = seed(&repo, &workspace, None);
        let key = primary.to_string();
        let alias = primary.simple().to_string();
        drop(repo);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "INSERT INTO sessions SELECT ?1,NULL,'PRIVATE_ALIAS_TITLE',?2,mode,model_id,created_at,updated_at
             FROM sessions WHERE id=?3",
            [alias.as_str(), if foreign { "/elsewhere" } else { &workspace }, &key],
        ).unwrap();
        if foreign {
            db.execute("INSERT INTO session_archives VALUES (?1,1)", [&alias])
                .unwrap();
        }
        drop(db);
        let before = std::fs::read(&path).unwrap();
        let rejects = |args: &[&str]| {
            let result = lab.offline(args);
            assert_eq!(result.status.code(), Some(1), "{args:?}");
            assert!(result.stdout.is_empty(), "{args:?}");
            assert_eq!(String::from_utf8(result.stderr).unwrap().trim(),
                "error: Could not list saved conversations. Check local session history and try again.", "{args:?}");
        };
        rejects(&["sessions", "--ids"]);
        rejects(&["sessions", "--json"]);
        rejects(&[
            "session",
            "list",
            "--format",
            "opencode",
            "--project",
            "all",
        ]);
        rejects(&[
            "sessions",
            "--search",
            "title",
            "--since",
            "2020-01-01",
            "--json",
        ]);
        for args in [
            &["session", "list", "--ids", "-n", "1"][..],
            &["session", "list", "--search", "title", "--ids"],
            &[
                "session",
                "list",
                "--search",
                "title",
                "--ids",
                "--since",
                "2020-01-01",
            ],
        ] {
            if foreign {
                let result = lab.offline(args);
                assert!(result.status.success(), "{args:?}");
                assert_eq!(
                    String::from_utf8(result.stdout).unwrap().trim(),
                    key,
                    "{args:?}"
                );
            } else {
                rejects(args);
            }
        }
        let hash = opencode_storage::snapshots::workspace_hash(&lab.paths.workspace_root);
        let scoped = [
            "session",
            "list",
            "--format",
            "opencode",
            "--project",
            &hash,
        ];
        if foreign {
            let result = lab.offline(&scoped);
            assert!(result.status.success());
            let summary: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
            assert_eq!(summary.len(), 1);
            assert_eq!(summary[0]["id"], key);
            assert_eq!(summary[0]["projectId"], hash);
            let result = lab.offline(&["session", "list", "--archived", "--ids"]);
            assert!(result.status.success());
            assert!(result.stdout.is_empty());
        } else {
            rejects(&scoped);
            rejects(&["session", "list", "--format", "opencode"]);
            rejects(&["session", "list", "--json"]);
        }
        // Typed UUID arguments may use alternative spellings. Only the
        // canonical stored row can supply that explicitly requested chat.
        for spelled in [key.to_ascii_uppercase(), alias] {
            let result = lab.offline(&["session", "export", &spelled]);
            assert!(result.status.success());
            let export: Value = serde_json::from_slice(&result.stdout).unwrap();
            assert_eq!(export["session"]["id"], key);
            assert_eq!(export["session"]["title"], "private title");
            assert!(!export.to_string().contains("PRIVATE_ALIAS_TITLE"));
        }
        assert!(std::fs::read(&path).unwrap() == before);
        assert!(!lab.root.path().join("state").exists());
    }
}

fn lineage_pair(lab: &Lab) -> (Uuid, Uuid) {
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let source = repo
        .create_session(&NewSession::new(
            normalize_path(&lab.paths.workspace_root),
            "private model",
        ))
        .unwrap();
    repo.append_message(&Message::text(source.id, Role::User, "private body", 1))
        .unwrap();
    let parent = repo.get_session(source.id).unwrap().unwrap();
    let copy = repo
        .fork_session_copy(&parent, "private title", None, false)
        .unwrap();
    (parent.id, copy.session.id)
}

#[test]
fn lineage_keeps_empty_and_healthy_profiles_quiet_unless_logging_is_explicit() {
    let lab = Lab::new();
    let state = lab.root.path().join("state");
    let missing = Uuid::new_v4().to_string();
    for flags in [&[][..], &["--json"]] {
        let result = lab.offline(&[&["session", "lineage", &missing][..], flags].concat());
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8_lossy(&result.stderr).contains("Choose a top-level session"));
    }
    let invalid = lab.offline(&["session", "lineage", "bad-id"]);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid value"));
    assert!(!state.exists() && !lab.paths.data_dir.exists());

    let (parent, copy) = lineage_pair(&lab);
    let path = database_path(&lab.paths);
    let before = std::fs::read(&path).unwrap();
    for (id, related) in [(parent, copy), (copy, parent)] {
        let id = id.to_string();
        for args in [
            &["session", "lineage", &id][..],
            &["session", "lineage", &id, "--json"],
        ] {
            let result = lab.offline(args);
            assert!(result.status.success() && result.stderr.is_empty());
            let text = String::from_utf8(result.stdout).unwrap();
            assert!(text.contains(&id) && text.contains(&related.to_string()));
            assert!(!text.contains("private"));
        }
    }
    assert!(!state.exists());
    let result = lab.offline(&[
        "--log-level",
        "debug",
        "session",
        "lineage",
        &copy.to_string(),
        "--json",
    ]);
    assert!(result.status.success() && result.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap()["origin"]["session_id"],
        json!(parent)
    );
    let log = std::fs::read_to_string(state.join("opencode-rs/debug.log")).unwrap();
    assert!(log.contains("Local CLI diagnostics enabled") && !log.contains("private body"));
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
fn damaged_lineage_keeps_fork_keys_and_message_ids_out_of_both_views() {
    for (field, inspect_parent) in [
        ("session_id", true),
        ("source_session_id", false),
        ("message_id", true),
        ("message_id", false),
    ] {
        let lab = Lab::new();
        let (parent, copy) = lineage_pair(&lab);
        let path = database_path(&lab.paths);
        let sql = rusqlite::Connection::open(&path).unwrap();
        // Keep the join and foreign keys intact so decoding sees the damaged key.
        if field != "message_id" {
            sql.execute(
                "INSERT INTO sessions(id,workspace_path,model_id,created_at,updated_at)
                 SELECT 'PRIVATE_LINK_SYNTHETIC',workspace_path,model_id,created_at,updated_at
                 FROM sessions WHERE id=?1",
                [copy.to_string()],
            )
            .unwrap();
        }
        assert_eq!(
            sql.execute(
                &format!("UPDATE session_fork_origins SET {field}='PRIVATE_LINK_SYNTHETIC'"),
                [],
            )
            .unwrap(),
            1
        );
        drop(sql);
        let before = std::fs::read(&path).unwrap();
        let id = if inspect_parent { parent } else { copy }.to_string();
        for args in [
            &["session", "lineage", &id][..],
            &["session", "lineage", &id, "--json"],
        ] {
            let result = lab.offline(args);
            assert_eq!(result.status.code(), Some(1));
            assert!(result.stdout.is_empty());
            assert_eq!(
                String::from_utf8(result.stderr).unwrap().trim(),
                "error: Cannot open local session history. Check the database and its SQLite files."
            );
        }
        assert!(!lab.root.path().join("state").exists());
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
}

#[test]
fn malformed_history_never_leaks_rows_or_partial_results_from_session_lists() {
    for hidden in ["off-page", "archived", "child"] {
        let lab = Lab::new();
        let path = database_path(&lab.paths);
        let repo = SqliteRepository::open(&path).unwrap();
        let workspace = normalize_path(&lab.paths.workspace_root);
        let parent = (hidden == "child").then(|| seed(&repo, &workspace, None));
        let damaged = seed(&repo, &workspace, parent);
        if hidden == "archived" {
            repo.set_session_archived(damaged, true).unwrap();
        }
        let healthy = seed(&repo, &workspace, None);
        drop(repo);
        let db = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(
            db.execute(
                "UPDATE sessions SET mode='PRIVATE_MODE_SYNTHETIC', updated_at=1 WHERE id=?1",
                [damaged.to_string()],
            )
            .unwrap(),
            1
        );
        drop(db);

        for args in [
            &["session", "list", "-n", "1"][..],
            &["session", "list", "--ids", "-n", "1"],
            &["session", "list", "--json"],
            &["session", "list", "--format", "opencode"],
            &["session", "list", "--search", "title", "--ids"],
            &[
                "sessions",
                "--search",
                "title",
                "--json",
                "--since",
                "2020-01-01",
            ],
            &["sessions", "--ids"],
            &["sessions", "--json"],
        ] {
            let result = lab.offline(args);
            assert_eq!(result.status.code(), Some(1), "{hidden} {args:?}");
            assert!(result.stdout.is_empty(), "{hidden} {args:?}");
            assert_eq!(
                String::from_utf8(result.stderr).unwrap().trim(),
                "error: Could not list saved conversations. Check local session history and try again.",
                "{hidden} {args:?}"
            );
        }
        let bad = lab.offline(&["sessions", "--sort", "relevance"]);
        assert!(String::from_utf8_lossy(&bad.stderr).contains("--sort relevance requires --search"));
        assert!(!lab.root.path().join("state").exists());
        let db = rusqlite::Connection::open(&path).unwrap();
        let mode = |id: Uuid| {
            db.query_row(
                "SELECT mode FROM sessions WHERE id=?1",
                [id.to_string()],
                |row| row.get::<_, String>(0),
            )
            .unwrap()
        };
        assert_eq!(mode(damaged), "PRIVATE_MODE_SYNTHETIC");
        assert_eq!(mode(healthy), "build");
    }
}

#[test]
fn file_exports_accept_only_new_private_files_and_leave_profiles_untouched() {
    use std::fs;

    let lab = Lab::new();
    let db = database_path(&lab.paths);
    let repo = SqliteRepository::open(&db).unwrap();
    let id = seed(&repo, &normalize_path(&lab.paths.workspace_root), None).to_string();
    drop(repo);
    let state = lab.root.path().join("state/opencode-rs");
    fs::create_dir_all(&state).unwrap();
    fs::create_dir_all(&lab.paths.global_config_dir).unwrap();
    let keep = lab.paths.workspace_root.join("PRIVATE_EXISTING");
    fs::write(&keep, b"private contents").unwrap();
    let alias = keep.with_file_name("PRIVATE_ALIAS");
    fs::hard_link(&keep, &alias).unwrap();
    let original = fs::read(&db).unwrap();
    for path in [
        db.clone(),
        db.with_file_name("opencode.db-wal"),
        db.with_file_name("opencode.db-shm"),
        db.with_file_name("opencode.db-journal"),
        lab.paths.auth_file.clone(),
        lab.paths.global_config.clone(),
        state.join("debug.log"),
        keep.clone(),
        alias,
    ] {
        let before = fs::read(&path).ok();
        for flags in [&[][..], &["--sanitize"], &["--include-recordings"]] {
            let args = [
                &["export", &id, "-o", path.to_str().unwrap(), "--json"][..],
                flags,
            ]
            .concat();
            let result = lab.offline(&args);
            assert_eq!(result.status.code(), Some(1), "{args:?}");
            assert!(result.stdout.is_empty());
            let message = String::from_utf8(result.stderr).unwrap();
            assert!(!message.contains("PRIVATE_") && !message.contains("private "));
            assert!(!message.contains(&*lab.root.path().to_string_lossy()));
            assert!(!message.contains("no recordings"), "{message}");
            assert_eq!(fs::read(&path).ok(), before);
        }
    }
    assert_eq!(fs::read(&db).unwrap(), original);
    assert_eq!(fs::read(&keep).unwrap(), b"private contents");
    let recording = state.join("PRIVATE_FILE.json");
    let result = lab.offline(&[
        "session",
        "export",
        &id,
        "--include-recordings",
        "-o",
        recording.to_str().unwrap(),
    ]);
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stdout.is_empty() && !recording.exists());
    assert!(String::from_utf8(result.stderr)
        .unwrap()
        .contains("outside the app"));

    for (name, flags) in [
        ("no_extension", &[][..]),
        ("example.notes", &["--sanitize"][..]),
    ] {
        let args = [&["session", "export", &id][..], flags].concat();
        let expected = lab.offline(&args);
        assert!(expected.status.success());
        let result = lab.offline(&[&args[..], &["-o", name, "--json"]].concat());
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
        let output = lab.paths.workspace_root.join(name);
        assert_eq!(fs::read(&output).unwrap(), expected.stdout);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(output).unwrap().permissions().mode() & 0o077,
                0
            );
        }
    }
    assert_eq!(fs::read_dir(state).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn file_export_never_follows_or_replaces_links_even_when_the_target_is_absent() {
    use std::{fs, os::unix::fs::symlink};
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    seed(&repo, &normalize_path(&lab.paths.workspace_root), None);
    let folder = lab.root.path().join("outside");
    fs::create_dir(&folder).unwrap();
    let existing = folder.join("keep");
    fs::write(&existing, "preserved").unwrap();
    let project = &lab.paths.workspace_root;
    symlink(&folder, project.join("alias")).unwrap();
    symlink(&existing, project.join("valid")).unwrap();
    symlink(folder.join("missing"), project.join("dangling")).unwrap();
    for name in ["alias/new", "alias/keep", "valid", "dangling"] {
        let result = lab.offline(&["session", "export", "-o", name]);
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert!(!String::from_utf8(result.stderr)
            .unwrap()
            .contains("private"));
    }
    for name in ["alias", "valid", "dangling"] {
        assert!(project.join(name).is_symlink());
    }
    assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
    assert_eq!(fs::read(existing).unwrap(), b"preserved");
}

#[test]
fn implicit_export_selects_the_latest_active_primary_in_this_workspace() {
    let lab = Lab::new();
    let path = database_path(&lab.paths);
    assert_eq!(lab.run(&["export"]).status.code(), Some(1));
    assert!(!path.exists());
    let repo = SqliteRepository::open(path).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let previous = seed(&repo, &key, None);
    let primary = seed(&repo, &key, None);
    repo.append_message(&Message::text(
        primary,
        Role::Assistant,
        "reply",
        now_millis(),
    ))
    .unwrap();
    let worker = seed(&repo, &key, Some(primary));
    let archived = seed(&repo, &key, None);
    repo.set_session_archived(archived, true).unwrap();
    let foreign = seed(&repo, "other-project", None);

    let latest = lab.run(&["session", "list", "-n", "1", "--json"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&latest.stdout).unwrap()[0]["id"],
        json!(primary)
    );
    let explicit = lab.run(&["export", &primary.to_string()]);
    assert!(explicit.status.success());
    for command in [&["export"][..], &["session", "export"]] {
        let result = lab.run(command);
        assert!(result.status.success() && result.stderr.is_empty());
        assert_eq!(result.stdout, explicit.stdout);
        let summary = lab.run(&[command, &["--sanitize"]].concat());
        assert_eq!(
            serde_json::from_slice::<Value>(&summary.stdout).unwrap()["message_count"],
            2
        );
    }
    repo.set_session_archived(primary, true).unwrap();
    assert_eq!(
        lab.run(&["export"]).stdout,
        lab.run(&["export", &previous.to_string()]).stdout
    );
    repo.set_session_archived(previous, true).unwrap();
    let missing = lab.run(&["session", "export", "-o", "ignored.json"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    assert!(!lab.paths.workspace_root.join("ignored.json").exists());
    for id in [worker, archived, foreign] {
        let selected = lab.run(&["session", "export", "--session", &id.to_string()]);
        assert_eq!(
            serde_json::from_slice::<Value>(&selected.stdout).unwrap()["session"]["id"],
            json!(id)
        );
    }
}

#[test]
fn archive_and_unarchive_are_workspace_scoped_and_preserve_default_inventory() {
    let lab = Lab::new();
    let missing = Uuid::new_v4().to_string();
    let absent = lab.run(&["session", "archive", &missing, "--json"]);
    assert_eq!(absent.status.code(), Some(1));
    assert!(!database_path(&lab.paths).exists());
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let id = seed(&repo, &key, None);
    let child = seed(&repo, &key, Some(id));
    let foreign = seed(&repo, "another-project", None);
    let before = lab.run(&["sessions", "--json"]);
    assert!(before.status.success());
    let messages = repo.load_messages(id).unwrap();
    for operation in ["archive", "unarchive"] {
        for other in [child.to_string(), foreign.to_string(), missing.clone()] {
            let result = lab.run(&["session", operation, &other, "--json"]);
            assert_eq!(result.status.code(), Some(1));
            assert!(result.stdout.is_empty());
            let error = String::from_utf8(result.stderr).unwrap();
            assert!(error.contains("top-level session"));
            assert!(!error.contains("private") && !error.contains("another-project"));
        }
    }
    assert!(repo.session_archives().unwrap().is_empty());
    for (operation, archived) in [("archive", true), ("archive", true), ("unarchive", false)] {
        let result = lab.run(&["session", operation, &id.to_string(), "--json"]);
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&result.stdout).unwrap(),
            json!({"session_id": id, "archived": archived})
        );
        assert_eq!(repo.session_archives().unwrap(), [(id, archived)].into());
        assert_eq!(lab.run(&["sessions", "--json"]).stdout, before.stdout);
        assert_eq!(repo.load_messages(id).unwrap(), messages);
        assert_eq!(
            repo.get_session_agent(id).unwrap().as_deref(),
            Some("reviewer")
        );
    }
    let empty = lab.run(&["sessions", "--archived"]);
    assert!(empty.status.success());
    assert!(String::from_utf8_lossy(&empty.stdout).contains("No archived sessions"));
}

#[test]
fn archived_inventory_and_search_filter_before_limits_and_ranking() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let archived = seed(&repo, &key, None);
    let active = seed(&repo, &key, None);
    let foreign = seed(&repo, "another-project", None);
    repo.update_session_title(active, "prompt prompt").unwrap();
    repo.update_session_title(foreign, "prompt prompt prompt")
        .unwrap();
    repo.set_session_archived(foreign, true).unwrap();
    repo.set_session_archived(active, false).unwrap();
    let result = lab.run(&["session", "archive", &archived.to_string()]);
    assert!(result.status.success());
    assert!(String::from_utf8_lossy(&result.stdout).contains("Archived local session"));
    for args in [
        vec!["sessions", "--archived", "--limit", "1", "--json"],
        vec![
            "session",
            "list",
            "--archived",
            "--search",
            "prompt",
            "--limit",
            "1",
            "--json",
        ],
    ] {
        let result = lab.run(&args);
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
        let rows = serde_json::from_slice::<Vec<Value>>(&result.stdout).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], json!(archived));
        assert!(rows[0].get("archived").is_none());
    }
    let none = lab.run(&["sessions", "--archived", "--limit", "0", "--json"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&none.stdout).unwrap(),
        json!([])
    );
}

#[test]
fn delete_removes_only_the_confirmed_local_conversation() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let top = seed(&repo, &key, None);
    let child = seed(&repo, &key, Some(top));
    let nested = seed(&repo, &key, Some(child));
    let other = seed(&repo, &key, None);
    let foreign = seed(&repo, "other-project", None);
    let result = lab.delete(top);
    assert!(result.status.success(), "{result:?}");
    assert!(result.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        json!({"deleted": true, "session_id": top, "deleted_sessions": 3})
    );
    for id in [top, child, nested] {
        assert!(repo.get_session(id).unwrap().is_none());
        assert!(repo.load_messages(id).unwrap().is_empty());
        assert!(repo.get_session_agent(id).unwrap().is_none());
    }
    for id in [other, foreign] {
        assert!(repo.get_session(id).unwrap().is_some());
        assert_eq!(repo.load_messages(id).unwrap().len(), 1);
        assert!(repo.get_session_agent(id).unwrap().is_some());
    }
    assert_eq!(lab.delete(top).status.code(), Some(1));
    assert_eq!(
        std::fs::read_to_string(&lab.paths.project_config).unwrap(),
        "malformed ["
    );
    assert_eq!(
        std::fs::read_dir(&lab.paths.workspace_root)
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn delete_rejects_children_foreign_or_missing_sessions_and_mixed_subtrees() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let top = seed(&repo, &key, None);
    let child = seed(&repo, &key, Some(top));
    let mixed = seed(&repo, &key, None);
    let middle = seed(&repo, &key, Some(mixed));
    seed(&repo, "other-project", Some(middle));
    let foreign = seed(&repo, "other-project", None);
    let before = repo.list_sessions().unwrap();
    for id in [child, mixed, foreign, Uuid::new_v4()] {
        let result = lab.delete(id);
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains("top-level session"));
        assert!(!error.contains("private") && !error.contains("other-project"));
    }
    assert_eq!(repo.list_sessions().unwrap(), before);
    for session in before {
        assert_eq!(repo.load_messages(session.id).unwrap().len(), 1);
    }
}

#[test]
fn delete_requires_an_existing_database_valid_uuid_and_explicit_confirmation() {
    let lab = Lab::new();
    assert_eq!(lab.delete(Uuid::new_v4()).status.code(), Some(1));
    assert!(!database_path(&lab.paths).exists());
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let id = seed(&repo, &normalize_path(&lab.paths.workspace_root), None);
    let no_confirmation = lab.run(&["session", "delete", &id.to_string(), "--json"]);
    assert_eq!(no_confirmation.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&no_confirmation.stderr).contains("--yes"));
    let malformed = lab.run(&["session", "delete", "bogus", "--yes"]);
    assert_eq!(malformed.status.code(), Some(2));
    assert!(repo.get_session(id).unwrap().is_some());
    let confirmed = lab.run(&["session", "delete", &id.to_string(), "--yes"]);
    assert!(confirmed.status.success());
    assert_eq!(
        confirmed.stdout,
        format!("Deleted local session {id}.\n").as_bytes()
    );
    assert!(repo.get_session(id).unwrap().is_none());
}

#[test]
fn full_ids_are_available_in_session_tables_and_search_without_changing_json() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let id = seed(&repo, &key, None).to_string();
    for args in [
        vec!["sessions"],
        vec!["session", "list", "--search", "prompt"],
    ] {
        let full = lab.run(&[args.as_slice(), &["--full"]].concat());
        assert!(full.status.success());
        assert!(String::from_utf8_lossy(&full.stdout).contains(&id));
        let short = lab.run(&args);
        assert!(short.status.success());
        assert!(!String::from_utf8_lossy(&short.stdout).contains(&id));
        let json = lab.run(&[args.as_slice(), &["--json"]].concat());
        let both = lab.run(&[args.as_slice(), &["--json", "--full"]].concat());
        assert!(json.status.success() && both.status.success());
        assert_eq!(json.stdout, both.stdout);
    }
}

#[test]
fn search_offsets_reach_older_chats_after_workspace_archive_worker_and_date_filters() {
    use std::cmp::Reverse;

    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let make = |workspace: &str, parent: Option<Uuid>, text: &str, time| {
        let mut new = NewSession::new(workspace, "test").with_title(text);
        new.parent_id = parent;
        let id = repo.create_session(&new).unwrap().id;
        repo.append_message(&Message::text(id, Role::User, text, time))
            .unwrap();
        id
    };
    for i in 0..502 {
        make(&key, None, &format!("common-{i:04}"), 86_400_000);
    }
    // The search tie breaker is UUID order, independent of SQLite row order.
    let mut ordered = repo.list_sessions_for_workspace(&key, None).unwrap();
    ordered.sort_by_key(|row| (Reverse(row.updated_at), Reverse(row.created_at), row.id));
    let oldest = &ordered[501];
    let needle = &oldest.title;
    let archived = make(&key, None, needle, 86_400_000);
    repo.set_session_archived(archived, true).unwrap();
    make(&key, Some(oldest.id), needle, 86_400_000);
    make("private-elsewhere", None, needle, 86_400_000);
    make(&key, None, needle, 172_800_000);
    let search = |query: &str, flags: &[&str]| {
        lab.run(
            &[
                &[
                    "session",
                    "list",
                    "--until",
                    "1970-01-02",
                    "--search",
                    query,
                ][..],
                flags,
            ]
            .concat(),
        )
    };
    let first = search(needle, &["--json", "-n", "1"]);
    assert!(first.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&first.stdout).unwrap(),
        json!([])
    );
    let hint = String::from_utf8(first.stderr).unwrap();
    assert!(
        hint.contains("500 of the active chats in this workspace")
            && hint.contains("--search-offset 500")
    );
    assert!(!hint.contains(needle) && !hint.contains("private") && !hint.contains(&key));
    let human = search(needle, &[]);
    assert_eq!(human.stdout, b"No matches in this search batch.\n");
    assert_eq!(human.stderr, hint.as_bytes());
    let next = search(needle, &["--format", "json", "--search-offset", "500"]);
    assert!(next.status.success() && next.stderr.is_empty());
    let rows: Vec<Value> = serde_json::from_slice(&next.stdout).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!(oldest.id));
    assert_eq!(rows[0]["title_matches"], 0);
    assert_eq!(rows[0]["message_matches"], 1);

    for sort in ["relevance", "updated"] {
        let output = search("common", &["--json", "--sort", sort, "--limit", "1"]);
        let rows: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], json!(ordered[0].id));
        assert!(String::from_utf8_lossy(&output.stderr).contains("--search-offset 500"));
        let next = search(
            "common",
            &["--json", "--sort", sort, "--search-offset", "500"],
        );
        let rows: Vec<Value> = serde_json::from_slice(&next.stdout).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], json!(ordered[500].id));
        assert_eq!(rows[1]["id"], json!(oldest.id));
    }

    // Walk every page of both batches without letting the archive, child,
    // out-of-range or foreign rows shift either kind of offset.
    let mut seen = Vec::new();
    for (batch, count) in [(0, 500), (500, 2)] {
        let limit = if batch == 0 { 100 } else { 1 };
        for start in (0..count).step_by(limit) {
            let result = search(
                "common",
                &[
                    "--json",
                    "--search-offset",
                    &batch.to_string(),
                    "--match-offset",
                    &start.to_string(),
                    "-n",
                    &limit.to_string(),
                ],
            );
            assert!(result.status.success());
            let page: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
            assert_eq!(page.len(), limit);
            seen.extend(page.into_iter().map(|row| row["id"].clone()));
            let hint = String::from_utf8(result.stderr).unwrap();
            assert_eq!(
                hint.contains(&format!(
                    "--search-offset {batch} --match-offset {}",
                    start + limit
                )),
                start + limit < count
            );
            assert_eq!(hint.contains("For older chats"), batch == 0);
            if batch == 0 && start > 0 {
                assert!(hint.contains("--search-offset 500 and omit --match-offset"));
            }
            if seen.len() == ordered.len() {
                assert!(hint.is_empty());
            }
        }
    }
    assert_eq!(
        seen,
        ordered.iter().map(|row| json!(row.id)).collect::<Vec<_>>()
    );

    let global = lab.run(&[
        "sessions",
        "--search",
        "common",
        "--search-offset",
        "2",
        "--json",
    ]);
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&global.stdout)
            .unwrap()
            .len(),
        50
    );
    let hint = String::from_utf8(global.stderr).unwrap();
    assert!(hint.contains("across projects") && hint.contains("--search-offset 502"));
    let end = search(needle, &["--archived", "--search-offset", "1", "--json"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&end.stdout).unwrap(),
        json!([])
    );
    assert!(String::from_utf8_lossy(&end.stderr).contains("No more archived chats"));
    let past = search(
        needle,
        &["--search-offset", &usize::MAX.to_string(), "--json"],
    );
    assert!(past.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&past.stdout).unwrap(),
        json!([])
    );
    assert!(String::from_utf8_lossy(&past.stderr).contains("smaller --search-offset"));
}

#[test]
fn match_offsets_follow_relevance_before_limit_even_in_the_final_batch() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let mut ordered = Vec::new();
    for rank in 0..107 {
        let row = repo
            .create_session(&NewSession::new(&key, "test").with_title(if rank == 0 {
                "private private private"
            } else {
                "private"
            }))
            .unwrap();
        ordered.push(row);
    }
    // One high score precedes all lower scores, which retain the normal
    // updated/created/UUID tie order even across a page boundary.
    ordered[1..].sort_by_key(|row| {
        (
            std::cmp::Reverse(row.updated_at),
            std::cmp::Reverse(row.created_at),
            row.id,
        )
    });
    let search =
        |flags: &[&str]| lab.run(&[&["sessions", "--search", "private"][..], flags].concat());
    let page = |offset: usize, limit: &str, count: usize| {
        let output = search(&[
            "--json",
            "--match-offset",
            &offset.to_string(),
            "--limit",
            limit,
        ]);
        assert!(output.status.success());
        let rows: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(rows.len(), count);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row["id"], json!(ordered[offset + i].id));
        }
        let hints = String::from_utf8(output.stderr).unwrap();
        assert!(
            !hints.contains("private") && !hints.contains(&key) && !hints.contains("older chats")
        );
        if count == 0 {
            assert!(hints.contains("smaller --match-offset") && !hints.contains("--search-offset"));
        } else if offset + count == ordered.len() {
            assert!(hints.is_empty());
        } else {
            assert!(hints.contains(&format!(
                "--search-offset 0 --match-offset {}",
                offset + count
            )));
        }
        output.stdout
    };
    page(0, "1000", 100);
    page(100, "1000", 7);
    assert_eq!(page(26, "13", 13), page(26, "13", 13));
    page(70, "0", 1);
    page(107, "7", 0);
    page(usize::MAX, "1", 0);
    let human = search(&["--match-offset", "107"]);
    assert_eq!(human.stdout, b"No more matches at this --match-offset.\n");
    let none = search(&["--match-offset", "107", "--since", "2999-01-01", "--json"]);
    assert!(none.status.success() && none.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&none.stdout).unwrap(),
        json!([])
    );
}

#[test]
fn transcript_budget_resumes_at_the_partial_chat_without_ranking_it_twice() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    // Either chat fits by itself. Only the second chat's first match
    // fits in the byte allowance remaining after the first chat.
    for _ in 0..2 {
        let new = NewSession::new(&key, "test").with_title("private subject");
        let row = repo.create_session(&new).unwrap();
        let mut parts = vec![MessagePart::text("private needle")];
        parts.extend(vec![MessagePart::text("x".repeat(16_000)); 280]);
        parts.push(MessagePart::text("private needle tail"));
        repo.append_message(&Message::new(row.id, Role::User, parts, 100))
            .unwrap();
    }
    let ordered = || {
        let mut rows = repo.list_sessions_for_workspace(&key, None).unwrap();
        rows.sort_by_key(|row| {
            (
                std::cmp::Reverse(row.updated_at),
                std::cmp::Reverse(row.created_at),
                row.id,
            )
        });
        [rows[0].id, rows[1].id]
    };
    let search = |query: &str, offset: &str, flags: &[&str]| {
        let output = lab.run(
            &[
                &[
                    "session",
                    "list",
                    "--search",
                    query,
                    "--search-offset",
                    offset,
                ][..],
                flags,
            ]
            .concat(),
        );
        assert!(output.status.success());
        let hint = String::from_utf8(output.stderr).unwrap();
        if offset == "0" {
            assert!(hint.contains("Searched 1 of") && hint.contains("--search-offset 1."));
            assert!(hint.contains("Showing 1 of 1") && !hint.contains("--match-offset"));
            assert!(!hint.contains("private") && !hint.contains(query) && !hint.contains(&key));
            assert!(!hint.contains("last chat may be incomplete"));
        } else {
            assert!(hint.is_empty());
        }
        output.stdout
    };
    for (offset, id) in ["0", "1"].into_iter().zip(ordered()) {
        let page = search("needle", offset, &["--json", "--limit", "1"]);
        let rows: Vec<Value> = serde_json::from_slice(&page).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], json!(id));
        assert_eq!(rows[0]["message_matches"], 2);
    }
    for id in ordered() {
        repo.set_session_archived(id, true).unwrap();
    }
    for (offset, id) in ["0", "1"].into_iter().zip(ordered()) {
        let ids = search(
            "tail",
            offset,
            &["--ids", "--archived", "--until", "1970-01-02"],
        );
        assert_eq!(ids, format!("{id}\n").as_bytes());
    }
}

#[test]
fn search_offsets_resume_after_the_actual_transcript_budget() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let older = seed(&repo, &key, None);
    let large = repo.create_session(&NewSession::new(&key, "test")).unwrap();
    // Fill the 8 MB projection allowance within a single chat.
    let mut parts = vec![MessagePart::text("x".repeat(16_000)); 500];
    parts.push(MessagePart::text("private prompt"));
    repo.append_message(&Message::new(large.id, Role::User, parts, 100))
        .unwrap();
    repo.update_session_title(large.id, "large").unwrap();
    let args = ["session", "list", "--search", "prompt", "--json"];
    let first = lab.run(&args);
    assert!(first.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&first.stdout).unwrap(),
        json!([])
    );
    let hint = String::from_utf8(first.stderr).unwrap();
    assert!(hint.contains("last chat may be incomplete") && hint.contains("--search-offset 1."));
    assert!(!hint.contains("private") && !hint.contains("prompt"));
    assert!(!hint.contains("--match-offset"));
    let stale = lab.run(&[args.as_slice(), &["--match-offset", "5"]].concat());
    assert!(stale.status.success());
    let adjusted = String::from_utf8(stale.stderr).unwrap();
    assert!(
        adjusted.contains("--search-offset 1 and omit --match-offset")
            && !adjusted.contains("smaller")
    );
    let second = lab.run(&[args.as_slice(), &["--search-offset", "1"]].concat());
    assert!(second.status.success() && second.stderr.is_empty());
    let rows: Vec<Value> = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!(older));
}

#[test]
fn search_offsets_are_documented_and_require_a_query_with_both_aliases() {
    let lab = Lab::new();
    for command in [&["sessions"][..], &["session", "list"]] {
        let help = lab.run(&[command, &["--help"]].concat());
        let text = String::from_utf8(help.stdout).unwrap();
        assert!(text.contains("--search-offset") && text.contains("up to 500"));
        assert!(!text.contains("plain list: all by default"));
        assert!(text.contains("--match-offset") && text.contains("ranked matches"));
        for invalid in [
            &["--search-offset", "1"][..],
            &["--search", "abc", "--search-offset", "-1"],
            &["--match-offset", "0"],
            &["--search", "abc", "--match-offset", "-1"],
            &[
                "--search",
                "abc",
                "--match-offset",
                "0",
                "--match-offset",
                "1",
            ],
            &["--search", "abc", "--match-offset", "18446744073709551616"],
        ] {
            let output = lab.run(&[command, invalid].concat());
            assert_eq!(output.status.code(), Some(2));
            assert!(output.stdout.is_empty());
        }
    }
    assert!(!database_path(&lab.paths).exists());
}

#[test]
fn session_list_retains_sessions_search_and_limit_behavior() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    seed(&repo, &key, None);
    seed(&repo, &key, None);
    for args in [
        &["--json", "--limit", "1"],
        &["--json", "--search", "prompt"],
    ] {
        let old = lab.run(&[&["sessions"][..], args].concat());
        let new = lab.run(&[&["session", "list"][..], args].concat());
        assert!(old.status.success() && new.status.success());
        assert_eq!(old.stdout, new.stdout);
    }
}

#[test]
fn opencode_list_is_empty_without_history_and_rejects_search_before_writes() {
    let lab = Lab::new();
    let command = ["session", "list", "--format", "opencode"];
    let empty = lab.offline(&command);
    assert!(
        empty.status.success() && empty.stderr.is_empty(),
        "{empty:?}"
    );
    assert_eq!(empty.stdout, b"[]\n");
    for extra in [
        &["--search", "private query"][..],
        &[
            "--search",
            "private query",
            "--match-offset",
            "1",
            "--log-level",
            "debug",
        ],
    ] {
        let output = lab.offline(&[&command[..], extra].concat());
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let detail = String::from_utf8(output.stderr).unwrap();
        assert!(detail.contains("--format opencode") && detail.contains("--search"));
        assert!(detail.contains("--format json") && !detail.contains("private query"));
    }
    let conflict = lab.offline(&[&command[..], &["--json"]].concat());
    assert_eq!(conflict.status.code(), Some(2));
    assert!(conflict.stdout.is_empty());
    for name in ["cfg", "state", "data"] {
        assert!(!lab.root.path().join(name).exists(), "{name}");
    }
}

#[test]
fn opencode_list_preserves_local_ids_times_and_only_available_summary_fields() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let unnamed = repo.create_session(&NewSession::new(&key, "test")).unwrap();
    let id = seed(&repo, &key, None);
    let title = "Tabs\tand\nnewlines 漢字";
    let recent = repo.update_session_title(id, title).unwrap();
    assert!(recent.updated_at > unnamed.updated_at && recent.updated_at > recent.created_at);
    seed(&repo, &key, Some(id));
    let archived = seed(&repo, &key, None);
    repo.set_session_archived(archived, true).unwrap();
    let archived = repo.get_session(archived).unwrap().unwrap();
    seed(&repo, "private-elsewhere", None);
    let list = |extra: &[&str]| {
        let output =
            lab.offline(&[&["session", "list", "--format", "opencode"][..], extra].concat());
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        assert!(output.stdout.ends_with(b"\n") && !output.stdout.contains(&b'\t'));
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let first = json!({
        "id": id, "title": title, "updated": recent.updated_at,
        "created": recent.created_at, "directory": key,
    });
    let second = json!({
        "id": unnamed.id, "updated": unnamed.updated_at,
        "created": unnamed.created_at, "directory": key,
    });
    assert_eq!(list(&[]), json!([first, second]));
    assert_eq!(list(&["-n", "1"]), json!([first]));
    assert_eq!(list(&["--limit", "0"]), json!([]));
    assert_eq!(list(&["--since", "2999-01-01"]), json!([]));
    assert_eq!(
        list(&["--archived", "--max-count", "1"]),
        json!([{
            "id": archived.id, "title": archived.title, "updated": archived.updated_at,
            "created": archived.created_at, "directory": key,
        }])
    );

    // Existing native summaries and search hits keep their original fields.
    for extra in [&[][..], &["--search", "prompt"]] {
        let native = lab.offline(&[&["session", "list", "--json"][..], extra].concat());
        let formatted =
            lab.offline(&[&["session", "list", "--format", "json"][..], extra].concat());
        assert!(native.status.success() && formatted.status.success());
        assert_eq!(formatted.stdout, native.stdout);
        let rows: Vec<Value> = serde_json::from_slice(&formatted.stdout).unwrap();
        assert_eq!(rows[0]["id"], json!(id));
        assert_eq!(rows[0]["workspace_path"], key);
        assert_eq!(rows[0]["created_at"], recent.created_at);
        assert_eq!(rows[0].get("snippets").is_some(), !extra.is_empty());
    }
}

#[test]
fn opencode_list_defaults_to_newest_hundred_and_accepts_a_closed_pipe() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    for _ in 0..101 {
        repo.create_session(&NewSession::new(&key, "test")).unwrap();
    }
    let command = ["session", "list", "--format=opencode"];
    let output = lab.offline(&command);
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    assert!(output.stdout.starts_with(b"[\n  {\n    \"id\": "));
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rows.len(), 100);
    let expected = repo.list_sessions_for_workspace(&key, None).unwrap();
    assert_eq!(expected.len(), 101);
    for (actual, session) in rows.iter().zip(expected) {
        assert_eq!(actual["id"], json!(session.id));
    }
    let (read, write) = std::io::pipe().unwrap();
    drop(read);
    let closed = lab.command(&command).stdout(write).output().unwrap();
    assert!(
        closed.status.success() && closed.stderr.is_empty(),
        "{closed:?}"
    );
    assert!(!lab.root.path().join("state").exists());
}

#[test]
fn redirected_session_table_labels_empty_titles_and_keeps_each_chat_on_one_line() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let mut rows = Vec::new();
    for (title, shown) in [
        ("", "(untitled)"),
        (" \t ", "(untitled)"),
        ("first\tsecond\nlast", "first second last"),
    ] {
        let chat = repo
            .create_session(&NewSession::new(&key, "test").with_title(title))
            .unwrap();
        rows.push((chat.id.to_string(), shown));
    }
    seed(&repo, "other-workspace", None);
    let output = lab.run(&["session", "list"]);
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains(['\t', '\r', '\x1b']) && !text.contains("private title"));
    let mut lines = text.lines();
    assert!(lines.next().unwrap().starts_with("ID "));
    let data: Vec<_> = lines.collect();
    assert_eq!(data.len(), rows.len(), "{text}");
    for (id, title) in rows {
        assert!(
            data.iter()
                .any(|line| line.starts_with(&id[..8]) && line.ends_with(title)),
            "{text}"
        );
    }
}

#[test]
fn session_list_filters_before_count_and_keeps_global_inventory_separate() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let older = seed(&repo, &key, None);
    let latest = seed(&repo, &key, None);
    // Give the two matching sessions distinct activity times, even when
    // both inserts land in one millisecond. Equal timestamps deliberately
    // use UUID order in ranked search and insertion order in the inventory.
    let touched = repo.update_session_title(latest, "recent title").unwrap();
    assert!(touched.updated_at > repo.get_session(older).unwrap().unwrap().updated_at);
    seed(&repo, &key, Some(latest));
    let archived = seed(&repo, &key, None);
    repo.set_session_archived(archived, true).unwrap();
    seed(&repo, "another-workspace", None);
    for extra in [
        vec!["-n", "1"],
        vec!["--max-count", "1", "--search", "prompt"],
    ] {
        let mut args = vec!["session", "list", "--format", "json"];
        args.extend(extra);
        let output = lab.run(&args);
        assert!(output.status.success(), "{output:?}");
        let rows: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], json!(latest));
    }
    let active: Vec<Value> =
        serde_json::from_slice(&lab.run(&["session", "list", "--json"]).stdout).unwrap();
    assert_eq!(active.len(), 2);
    assert_eq!(active[1]["id"], json!(older));
    let all: Vec<Value> = serde_json::from_slice(&lab.run(&["sessions", "--json"]).stdout).unwrap();
    assert_eq!(all.len(), 5);
    for args in [
        vec!["-n", "0"],
        vec!["-n", "1", "--limit", "2"],
        vec![
            "--search",
            "test",
            "--match-offset",
            "1",
            "-n",
            "1",
            "--limit",
            "2",
        ],
        vec![
            "--search",
            "test",
            "--match-offset",
            "1",
            "--json",
            "--format",
            "table",
        ],
        vec!["--json", "--format", "table"],
    ] {
        assert_eq!(
            lab.run(&[&["session", "list"][..], &args].concat())
                .status
                .code(),
            Some(2)
        );
    }
}

#[test]
fn imports_reject_linked_inputs_before_creating_a_chat() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let root = &lab.paths.workspace_root;
    let src = root.join("original.json");
    std::fs::write(
        &src,
        r#"{"info":{"id":"ses_1"},"messages":[{"id":"msg_u","type":"user","text":"private"}]}"#,
    )
    .unwrap();
    let copy = root.join("link.json");
    std::fs::hard_link(&src, &copy).unwrap();
    let check = || {
        let result = lab.run(&["import", "link.json", "--from-opencode", "--include-media"]);
        assert_eq!(result.status.code(), Some(1));
        assert!(!String::from_utf8_lossy(&result.stderr).contains("private"));
        assert!(!database_path(&lab.paths).exists());
    };
    check();
    #[cfg(unix)]
    {
        std::fs::remove_file(&copy).unwrap();
        std::os::unix::fs::symlink(&src, &copy).unwrap();
        check();
    }
}

#[test]
fn opencode_import_media_is_explicit_validated_before_storage_and_never_printed() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let input = lab.paths.workspace_root.join("input.json");
    let db = database_path(&lab.paths);
    let mut payload = json!({
        "info":{"id":"ses_source","title":"Migration"},
        "messages":[
            {"type":"user","id":"msg_1","text":"Visible"},
            {"type":"user","id":"msg_2","text":"","files":[
                {"mime":"application/pdf","data":"private-invalid","name":"path/report.pdf","source":{"type":"inline"}},
                {"mime":"image/png","data":"iVBORw0KGgo=","source":{"type":"inline"}}
            ]}
        ]
    });
    std::fs::write(&input, payload.to_string()).unwrap();
    let run = |prefix: &[&str]| {
        lab.run(
            &[
                prefix,
                &["input.json", "--from-opencode", "--include-media", "--json"],
            ]
            .concat(),
        )
    };
    for prefix in [&["import"][..], &["session", "import"]] {
        let missing = lab.run(&[prefix, &["input.json", "--include-media"]].concat());
        assert_eq!(missing.status.code(), Some(2));
        let bad = run(prefix);
        assert_eq!(bad.status.code(), Some(1));
        assert!(bad.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&bad.stderr).contains("private-invalid"));
        assert!(!db.exists());
    }
    payload["messages"][1]["files"][0]["data"] = json!("JVBERi0xLjcK");
    std::fs::write(&input, payload.to_string()).unwrap();
    let saved = run(&["session", "import"]);
    assert!(saved.status.success(), "{saved:?}");
    let summary: Value = serde_json::from_slice(&saved.stdout).unwrap();
    assert_eq!(summary["source"], "opencode_media");
    assert_eq!(summary["parts"], 3);
    assert!(!summary.to_string().contains("JVBER"));
    let repo = SqliteRepository::open(&db).unwrap();
    let sessions = repo.list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    let messages = repo.load_messages(sessions[0].id).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].parts, vec![MessagePart::text("Visible")]);
    assert_eq!(
        messages[1].parts,
        vec![
            MessagePart::Document {
                media_type: "application/pdf".into(),
                data: "JVBERi0xLjcK".into(),
                name: Some("report.pdf".into())
            },
            MessagePart::Image {
                media_type: "image/png".into(),
                data: "iVBORw0KGgo=".into(),
                name: None
            },
        ]
    );
}

#[test]
fn opencode_import_moves_only_visible_text_into_explicit_directory() {
    let lab = Lab::new();
    let target = lab.root.path().join("destination project");
    std::fs::create_dir_all(&target).unwrap();
    let src = lab.paths.workspace_root.join("export.json");
    let payload = json!({
        "info":{"id":"ses_source","title":" One\n Chat ","location":{"directory":"/elsewhere"},"permissions":[{"action":"edit","effect":"allow"}]},
        "messages":[
            {"id":"msg_a","type":"user","text":"Question","skills":[{"text":"private"}],"files":[{"url":"file:///untrusted"}],"time":{"created":100}},
            {"id":"msg_b","type":"shell","output":"private"},
            {"id":"msg_c","type":"system","text":"private"},
            {"id":"msg_d","type":"assistant","content":[
                {"type":"reasoning","text":"private"},
                {"type":"tool","name":"bash","input":"private"},
                {"type":"text","text":"Answer","native":{"details":"private"}}
            ],"time":{"created":200}}
        ]
    });
    std::fs::write(&src, payload.to_string()).unwrap();
    let target_path = target.to_str().unwrap();
    let args = [
        "session",
        "import",
        "export.json",
        "--directory",
        target_path,
        "--from-opencode",
        "--json",
    ];
    let result = lab.run(&args);
    assert!(result.status.success(), "{result:?}");
    let summary: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(summary["source"], "opencode_text");
    assert_eq!(
        summary["workspace_path"],
        normalize_path(&canonicalize_workspace(&target).unwrap())
    );
    assert_eq!(summary["messages"], 2);
    assert_eq!(summary["title"], "One Chat");
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let rows = repo.list_sessions().unwrap();
    assert_eq!(rows.len(), 1);
    let messages = repo.load_messages(rows[0].id).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].created_at, 100);
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(messages[0].parts, vec![MessagePart::text("Question")]);
    assert_eq!(messages[1].created_at, 200);
    assert_eq!(messages[1].role, Role::Assistant);
    assert_eq!(messages[1].parts, vec![MessagePart::text("Answer")]);
    assert!(repo.get_session_agent(rows[0].id).unwrap().is_none());
    std::fs::write(
        &src,
        r#"{"info":{"id":"ses_bad"},"messages":[{"type":"system","text":"private"}]}"#,
    )
    .unwrap();
    let bad = lab.run(&args);
    assert_eq!(bad.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&bad.stderr).contains("private"));
    assert_eq!(repo.list_sessions().unwrap().len(), 1);
}

#[test]
fn nested_session_export_help_distinguishes_interactive_and_detached_selection() {
    let lab = Lab::new();
    let help = lab.offline(&["session", "export", "--help"]);
    assert!(help.status.success() && help.stderr.is_empty());
    let text = String::from_utf8(help.stdout).unwrap();
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for phrase in ["stdin and stderr", "latest active chat", "--json", "--pick"] {
        assert!(normalized.contains(phrase), "{normalized}");
    }
    assert!(!lab.paths.data_dir.exists());
    assert!(!lab.root.path().join("state").exists());
}

#[test]
fn export_picker_requires_a_terminal_and_rejects_explicit_ids_without_creating_state() {
    let lab = Lab::new();
    let db = database_path(&lab.paths);
    let id = Uuid::new_v4().to_string();
    for prefix in [&["export"][..], &["session", "export"]] {
        let run = |suffix: &[&str]| lab.run(&[prefix, suffix].concat());
        let help = run(&["--help"]);
        assert!(help.status.success());
        assert!(String::from_utf8(help.stdout).unwrap().contains("--pick"));
        for conflict in [
            &["--pick", &id][..],
            &["--pick", "--session", &id],
            &["-s", &id, "--pick"],
        ] {
            let rejected = run(conflict);
            assert_eq!(rejected.status.code(), Some(2));
            assert!(rejected.stdout.is_empty());
        }
        let piped = run(&["--pick", "-o", "export.json", "--json", "--sanitize"]);
        assert_eq!(piped.status.code(), Some(1));
        assert!(piped.stdout.is_empty());
        assert!(String::from_utf8(piped.stderr)
            .unwrap()
            .contains("interactive stdin and stderr"));
        assert!(!lab.paths.workspace_root.join("export.json").exists());
        assert!(!db.exists());
    }
    let repo = SqliteRepository::open(&db).unwrap();
    let id = seed(&repo, &normalize_path(&lab.paths.workspace_root), None);
    for prefix in [&["export"][..], &["session", "export"]] {
        let rejected = lab.run(&[prefix, &["--pick"]].concat());
        assert!(!rejected.status.success() && rejected.stdout.is_empty());
        assert!(!String::from_utf8(rejected.stderr)
            .unwrap()
            .contains("private"));
        let explicit = lab.run(&[prefix, &["--session", &id.to_string()]].concat());
        let latest = lab.run(prefix);
        assert!(explicit.status.success() && latest.status.success());
        assert_eq!(explicit.stdout, latest.stdout);
        assert!(explicit.stderr.is_empty() && latest.stderr.is_empty());
        assert!(String::from_utf8(latest.stdout)
            .unwrap()
            .contains("private prompt"));
    }
}

#[test]
fn session_pager_never_intercepts_redirected_results() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    seed(&repo, &normalize_path(&lab.paths.workspace_root), None);
    drop(repo);
    for command in [&["sessions"][..], &["session", "list"]] {
        for options in [&[][..], &["--full"], &["--search", "prompt"], &["--json"]] {
            let args = [command, options].concat();
            let result = lab.run(&args);
            let plain = lab.run(&[&args[..], &["--no-pager"]].concat());
            assert!(result.status.success() && plain.status.success());
            assert!(!result.stdout.is_empty() && !result.stdout.contains(&0x1b));
            assert_eq!(result.stdout, plain.stdout);
            assert_eq!(result.stderr, plain.stderr);
        }
    }
}

fn new_id(result: Output, json: bool) -> Uuid {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stderr.is_empty());
    let text = String::from_utf8(result.stdout).unwrap();
    let id: Uuid = if json {
        let value = serde_json::from_str::<Value>(&text).unwrap();
        let id = Uuid::parse_str(value["session_id"].as_str().unwrap()).unwrap();
        assert_eq!(value, json!({"session_id":id}));
        id
    } else {
        let id = Uuid::parse_str(text.trim_end()).unwrap();
        assert_eq!(text, format!("{id}\n"));
        id
    };
    assert_eq!(id.get_version_num(), 4);
    id
}

fn refuse_session_creation(lab: &Lab) {
    for args in [
        &["session", "new", "--title", "private title"][..],
        &["session", "create", "--json"],
    ] {
        let output = lab.offline(args);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty());
        let text = String::from_utf8(output.stderr).unwrap();
        assert!(text.contains("Cannot open local session history"), "{text}");
        assert!(!text.contains("private") && !text.contains(&*lab.root.path().to_string_lossy()));
        assert!(!lab.root.path().join("state").exists());
    }
}

#[test]
fn session_new_preserves_unrelated_linked_malformed_and_detached_history() {
    for kind in ["foreign", "linked", "damaged", "-wal", "-shm", "-journal"] {
        let lab = Lab::new();
        std::fs::write(
            &lab.paths.project_config,
            "default_model = \"claude-sonnet-5-5\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
        let path = database_path(&lab.paths);
        let file = match kind {
            "foreign" => {
                rusqlite::Connection::open(&path).unwrap().execute_batch(
                    "CREATE TABLE private_data(content TEXT); INSERT INTO private_data VALUES ('private text');"
                ).unwrap();
                path
            }
            "linked" => {
                let original = lab.root.path().join("private.db");
                SqliteRepository::open(&original).unwrap();
                std::fs::hard_link(&original, &path).unwrap();
                path
            }
            _ => {
                let file = if kind == "damaged" {
                    path
                } else {
                    path.with_file_name(format!("opencode.db{kind}"))
                };
                std::fs::write(&file, b"private data").unwrap();
                file
            }
        };
        let before = std::fs::read(&file).unwrap();
        refuse_session_creation(&lab);
        assert_eq!(std::fs::read(&file).unwrap(), before, "{kind}");
        assert_eq!(std::fs::read_dir(&lab.paths.data_dir).unwrap().count(), 1);
    }
}

#[cfg(unix)]
#[test]
fn session_new_rejects_a_redirected_profile_even_when_the_database_is_absent() {
    let lab = Lab::new();
    std::fs::write(
        &lab.paths.project_config,
        "default_model = \"claude-sonnet-5-5\"\n",
    )
    .unwrap();
    let destination = lab.root.path().join("private directory");
    std::fs::create_dir(&destination).unwrap();
    std::fs::create_dir_all(lab.paths.data_dir.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&destination, &lab.paths.data_dir).unwrap();
    refuse_session_creation(&lab);
    assert_eq!(std::fs::read_dir(&destination).unwrap().count(), 0);
}

#[test]
fn session_new_recognizes_the_original_native_schema_without_runtime_tables() {
    let lab = Lab::new();
    std::fs::write(&lab.paths.project_config, "").unwrap();
    std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
    let db = database_path(&lab.paths);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(opencode_storage::migrations::MIGRATION_001_INIT.sql)
        .unwrap();
    let id = new_id(
        lab.offline(&["session", "create", "-m", "gpt-6.2-sol#high"]),
        false,
    );
    let repo = SqliteRepository::open_existing(&db).unwrap().unwrap();
    let row = repo.get_session(id).unwrap().unwrap();
    assert_eq!(row.model_id, "gpt-6.2-sol");
    assert_eq!(
        repo.session_effort(&row, "build", &row.model_id).unwrap(),
        Some(Some(opencode_core::provider::ReasoningEffort::High))
    );
}

#[test]
fn session_new_sees_live_wal_and_keeps_the_existing_chat() {
    let lab = Lab::new();
    std::fs::write(
        &lab.paths.project_config,
        "default_model = \"claude-sonnet-5-5\"\n",
    )
    .unwrap();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let original = seed(&repo, &normalize_path(&lab.paths.workspace_root), None);
    let before = repo.get_session(original).unwrap().unwrap();
    assert!(
        std::fs::metadata(lab.paths.data_dir.join("opencode.db-wal"))
            .unwrap()
            .len()
            > 32
    );
    let created = new_id(lab.offline(&["session", "new", "--json"]), true);
    assert_ne!(created, original);
    assert_eq!(repo.get_session(original).unwrap(), Some(before));
    assert_eq!(
        repo.get_session(created).unwrap().unwrap().title,
        "New session"
    );
    assert_eq!(repo.list_sessions().unwrap().len(), 2);
    assert!(!lab.root.path().join("state").exists());
}

#[test]
fn session_new_reserves_names_without_contacting_a_provider_or_reusing_a_chat() {
    let lab = allocation_fixture("guide");
    std::fs::write(
        lab.paths.global_agents_dir.join("guide.md"),
        "---\nmode: primary\nmodel: gpt-6.2-sol\n---\nGUIDE\n",
    )
    .unwrap();
    let path = database_path(&lab.paths);
    let bad = lab.offline(&["session", "new", "--name", "not-a-name"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty() && !path.exists());
    let invalid = lab.offline(&["session", "new", "--name", "ses_build", "-m", "bad_model"]);
    assert_eq!(invalid.status.code(), Some(1));
    assert!(invalid.stdout.is_empty() && !path.exists());
    let key = normalize_path(&lab.paths.workspace_root);
    let id = new_id(
        lab.offline(&[
            "session",
            "new",
            "--name",
            "ses_build",
            "--title",
            "PRIVATE_WORK",
            "-m",
            "openai/gpt-6.2-sol#high",
            "--json",
        ]),
        true,
    );
    let db = SqliteRepository::open(&path).unwrap();
    let name = "ses_build".parse().unwrap();
    let saved = db.named_session(&name, &key).unwrap().unwrap();
    assert_eq!(saved.id, id);
    assert_eq!(saved.title, "PRIVATE_WORK");
    assert_eq!(saved.model_id, "gpt-6.2-sol");
    assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("guide"));
    assert_eq!(
        db.session_effort(&saved, "guide", &saved.model_id).unwrap(),
        Some(Some(opencode_core::provider::ReasoningEffort::High))
    );
    assert!(db.load_messages(id).unwrap().is_empty());
    let foreign = lab.root.path().join("other");
    std::fs::create_dir(&foreign).unwrap();
    for cwd in [&lab.paths.workspace_root, &foreign] {
        let duplicate = lab
            .command(&[
                "session",
                "create",
                "--name",
                "ses_build",
                "--agent",
                "build",
                "--model",
                "gpt-6.2-sol",
                "--title",
                "REPLACEMENT",
            ])
            .current_dir(cwd)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .env_remove("OPENCODE_RS_MODELS")
            .output()
            .unwrap();
        assert_eq!(duplicate.status.code(), Some(1));
        assert!(duplicate.stdout.is_empty());
        let error = String::from_utf8(duplicate.stderr).unwrap();
        assert!(error.contains("name is unavailable"), "{error}");
        for private in [
            "PRIVATE_WORK",
            "REPLACEMENT",
            "ses_build",
            &id.to_string(),
            &key,
        ] {
            assert!(!error.contains(private), "{error}");
        }
        assert_eq!(db.list_sessions().unwrap(), std::slice::from_ref(&saved));
    }
    let second = new_id(
        lab.offline(&["session", "create", "--name=ses_Build", "--agent", "build"]),
        false,
    );
    assert_ne!(id, second);
    let row = db
        .named_session(&"ses_Build".parse().unwrap(), &key)
        .unwrap()
        .unwrap();
    assert_eq!(row.id, second);
    assert_eq!(
        db.session_effort(&row, "build", &row.model_id).unwrap(),
        None
    );
    assert!(!lab.paths.auth_file.exists());
}

#[test]
fn failed_session_variant_rolls_back_name_and_primary_before_a_clean_retry() {
    let lab = allocation_fixture("guide");
    std::fs::write(
        lab.paths.global_agents_dir.join("guide.md"),
        "---\nmode: primary\nmodel: gpt-6.2-sol\n---\nGUIDE\n",
    )
    .unwrap();
    let path = database_path(&lab.paths);
    let db = SqliteRepository::open(&path).unwrap();
    let local = rusqlite::Connection::open(&path).unwrap();
    local.execute_batch("CREATE TRIGGER fail_primary BEFORE INSERT ON session_agents BEGIN SELECT RAISE(ABORT,'PRIVATE_RECORD'); END;").unwrap();
    let args = [
        "session",
        "new",
        "--name",
        "ses_variant",
        "--model",
        "openai/gpt-6.2-sol#default",
    ];
    let failed = lab.offline(&args);
    assert_eq!(failed.status.code(), Some(1));
    assert!(failed.stdout.is_empty());
    let error = String::from_utf8(failed.stderr).unwrap();
    assert!(
        error.contains("Cannot save the new chat") && !error.contains("PRIVATE_RECORD"),
        "{error}"
    );
    assert!(db.list_sessions().unwrap().is_empty());
    let name = "ses_variant".parse().unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    assert!(db.named_session(&name, &key).unwrap().is_none());
    local.execute_batch("DROP TRIGGER fail_primary").unwrap();
    let id = new_id(lab.offline(&args), false);
    let session = db.named_session(&name, &key).unwrap().unwrap();
    assert_eq!(session.id, id);
    assert_eq!(
        db.session_effort(&session, "guide", &session.model_id)
            .unwrap(),
        Some(None)
    );
}

#[test]
fn session_new_creates_only_fresh_visible_primary_ids_and_survives_empty_chat_cleanup() {
    use opencode_core::AgentMode;
    let lab = Lab::new();
    std::fs::write(
        &lab.paths.project_config,
        "default_model = \"claude-sonnet-5-5\"\n[agents.plan]\nmodel = \"gpt-6.2-sol\"\n",
    )
    .unwrap();
    let path = database_path(&lab.paths);
    let key = normalize_path(&lab.paths.workspace_root);
    assert!(!path.exists());
    let id = new_id(lab.offline(&["session", "new"]), false);
    let repo = SqliteRepository::open(&path).unwrap();
    let row = repo.get_session(id).unwrap().unwrap();
    assert_eq!(row.workspace_path, key);
    assert_eq!(row.title, "New session");
    assert_eq!(row.model_id, "claude-sonnet-5-5");
    assert_eq!(row.mode, AgentMode::Build);
    assert!(row.parent_id.is_none());
    assert!(repo.load_messages(id).unwrap().is_empty());
    assert!(repo.get_session_agent(id).unwrap().is_none());
    assert_eq!(
        repo.session_effort(&row, "build", &row.model_id).unwrap(),
        None
    );
    assert!(repo
        .workspace_empty_session_candidates(&key)
        .unwrap()
        .is_empty());
    assert!(!repo
        .prune_workspace_empty_session(&key, id, &row.title)
        .unwrap());
    assert!(repo.get_session(id).unwrap().is_some());
    assert!(lab.delete(id).status.success());
    assert!(repo.get_session(id).unwrap().is_none());

    let again = new_id(
        lab.offline(&[
            "session",
            "create",
            "--mode",
            "plan",
            "--title",
            "  private follow-up   ",
            "--json",
        ]),
        true,
    );
    assert_ne!(id, again);
    let row = repo.get_session(again).unwrap().unwrap();
    assert_eq!(row.title, "private follow-up");
    assert_eq!(row.mode, AgentMode::Plan);
    assert_eq!(row.model_id, "gpt-6.2-sol");
    assert_eq!(repo.list_sessions().unwrap(), [row]);
    let listing = lab.offline(&["session", "list", "--json"]);
    let rows: Value = serde_json::from_slice(&listing.stdout).unwrap();
    assert_eq!(rows[0]["id"], again.to_string());
    assert!(repo.session_archives().unwrap().is_empty());
    assert!(!lab.paths.auth_file.exists());
}

#[test]
fn session_new_prefers_only_the_builtin_plan_and_explicit_selections_still_win() {
    use opencode_core::AgentMode::{Build, Plan};
    let lab = allocation_fixture("plan");
    std::fs::write(
        lab.paths.global_agents_dir.join("plan.md"),
        "---\nmode: primary\n---\nGLOBAL_PLAN",
    )
    .unwrap();
    let definitions = opencode_integrations::config::load_custom_agents(&lab.paths).unwrap();
    assert!(!definitions.agents["plan"].can_be_default_primary());
    std::fs::create_dir_all(&lab.paths.project_agents_dir).unwrap();
    std::fs::write(
        lab.paths.project_agents_dir.join("plan.md"),
        "---\nmode: primary\nmodel: claude-sonnet-5-5\n---\nPROJECT_PLAN",
    )
    .unwrap();
    for (flags, mode, model, agent) in [
        (&[][..], Plan, "gpt-6.2-sol", None),
        (&["--mode", "build"], Build, "claude-sonnet-5-5", None),
        (&["--agent", "build"], Build, "claude-sonnet-5-5", None),
        (
            &["--agent", "plan"],
            Plan,
            "claude-sonnet-5-5",
            Some("plan"),
        ),
    ] {
        let id = new_id(
            lab.offline(&[&["session", "new"][..], flags].concat()),
            false,
        );
        let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
        let row = db.get_session(id).unwrap().unwrap();
        assert_eq!((row.mode, row.model_id.as_str()), (mode, model));
        assert_eq!(db.get_session_agent(id).unwrap().as_deref(), agent);
    }
    assert!(!lab.paths.auth_file.exists());
}

fn allocation_fixture(default: &str) -> Lab {
    let lab = Lab::new();
    std::fs::create_dir_all(&lab.paths.global_agents_dir).unwrap();
    std::fs::write(
        &lab.paths.global_config,
        format!("default_agent = '{default}'\n"),
    )
    .unwrap();
    std::fs::write(
        &lab.paths.project_config,
        "default_model = 'claude-sonnet-5-5'\n[agents.plan]\nmodel = 'gpt-6.2-sol'\n",
    )
    .unwrap();
    lab
}

#[test]
fn session_new_rejects_automatic_elevation_and_project_shadows_but_keeps_explicit_agents() {
    let lab = allocation_fixture("guide");
    let global = lab.paths.global_agents_dir.join("guide.md");
    std::fs::create_dir_all(&lab.paths.project_agents_dir).unwrap();
    for policy in ["allow", "ask", "deny"] {
        let definition = format!(
            "---\nmode: primary\nmodel: gpt-6.2-sol\npermission:\n  edit: {policy}\n---\nGLOBAL\n"
        );
        std::fs::write(&global, definition).unwrap();
        if policy == "deny" {
            std::fs::write(
                lab.paths.project_agents_dir.join("guide.md"),
                "---\nmode: primary\nmodel: gpt-6.2-sol\n---\nPROJECT\n",
            )
            .unwrap();
        }
        let implicit = new_id(lab.offline(&["session", "new", "--json"]), true);
        let explicit = new_id(lab.offline(&["session", "new", "--agent", "guide"]), false);
        let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
        let row = db.get_session(implicit).unwrap().unwrap();
        assert_eq!(row.mode, opencode_core::AgentMode::Build);
        assert_eq!(row.model_id, "claude-sonnet-5-5");
        assert_eq!(db.get_session_agent(implicit).unwrap(), None);
        assert_eq!(
            db.get_session_agent(explicit).unwrap().as_deref(),
            Some("guide")
        );
        assert_eq!(
            db.get_session(explicit).unwrap().unwrap().model_id,
            "gpt-6.2-sol"
        );
    }
}

#[test]
fn session_new_checks_implicit_labels_and_literal_models_before_history() {
    const SECRET: &str = "synthetic-private-key-2549";
    for (name, model, message) in [
        (SECRET, "gpt-6.2-sol", "Cannot verify the default agent"),
        ("writer", SECRET, "Cannot verify the default agent"),
        (
            "writer",
            "openai/gpt-6.2-sol",
            "Choose a unique, available model",
        ),
    ] {
        let lab = allocation_fixture(name);
        std::fs::write(
            lab.paths.global_agents_dir.join(format!("{name}.md")),
            format!("---\nmode: primary\nmodel: {model}\n---\nPRIVATE_BODY\n"),
        )
        .unwrap();
        let failed = lab
            .command(&["session", "new", "--json"])
            .env("EXTRA_API_KEY", SECRET)
            .env_remove("OPENCODE_RS_MODELS")
            .output()
            .unwrap();
        assert_eq!(failed.status.code(), Some(1));
        assert!(failed.stdout.is_empty());
        let diagnostic = String::from_utf8(failed.stderr).unwrap();
        assert!(diagnostic.contains(message), "{diagnostic}");
        assert!(!diagnostic.contains(SECRET) && !diagnostic.contains("PRIVATE_BODY"));
        assert!(!database_path(&lab.paths).exists() && !lab.paths.auth_file.exists());
        assert!(!lab.root.path().join("state/opencode-rs").exists());
        let id = new_id(lab.offline(&["session", "new", "--mode", "build"]), false);
        let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
        assert_eq!(db.get_session_agent(id).unwrap(), None);
    }
    let lab = allocation_fixture("author");
    std::fs::write(
        lab.paths.global_agents_dir.join("author.md"),
        "---\nmode: primary\n---\nAuthor prompt",
    )
    .unwrap();
    std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
    std::fs::write(&lab.paths.auth_file, "unrelated [").unwrap();
    let out = lab.offline(&["session", "new"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8(out.stderr)
        .unwrap()
        .contains("Cannot verify the default agent"));
    assert!(!database_path(&lab.paths).exists());
    assert_eq!(
        std::fs::read_to_string(&lab.paths.auth_file).unwrap(),
        "unrelated ["
    );
}

#[test]
fn session_new_rejected_default_primary_write_leaves_no_partial_chat_or_private_error() {
    let lab = allocation_fixture("guide");
    std::fs::write(
        lab.paths.global_agents_dir.join("guide.md"),
        "---\nmode: primary\nmodel: gpt-6.2-sol\n---\nGUIDE\n",
    )
    .unwrap();
    let db_path = database_path(&lab.paths);
    let mismatch = lab.offline(&["session", "new", "--model", "claude-sonnet-5-5"]);
    assert_eq!(mismatch.status.code(), Some(1));
    assert!(mismatch.stdout.is_empty() && !db_path.exists());
    assert!(String::from_utf8(mismatch.stderr)
        .unwrap()
        .contains("specifies its own model"));
    let old = new_id(lab.offline(&["session", "new", "--agent", "build"]), false);
    let db = SqliteRepository::open(&db_path).unwrap();
    let before = db.list_sessions().unwrap();
    rusqlite::Connection::open(&db_path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_selection BEFORE INSERT ON session_agents
        BEGIN SELECT RAISE(ABORT, 'PRIVATE_TRIGGER'); END;",
        )
        .unwrap();
    for flags in [&[][..], &["--model", "openai/gpt-6.2-sol#high"]] {
        let out = lab.offline(
            &[
                &["session", "new", "--title", "PRIVATE_TITLE", "--json"][..],
                flags,
            ]
            .concat(),
        );
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(error.contains("Cannot save the new chat") && !error.contains("PRIVATE"));
        assert_eq!(db.list_sessions().unwrap(), before);
        assert!(db.get_session_agent(old).unwrap().is_none());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_new_saves_the_trusted_default_then_run_session_preserves_it_after_a_change() {
    let lab = allocation_fixture("guide");
    let guide = "---\nmode: primary\nmodel: reviewer\ntools: read\npermission:\n  edit: deny\n---\nGUIDE_BODY\n";
    std::fs::write(lab.paths.global_agents_dir.join("guide.md"), guide).unwrap();
    let server = support::MockCassetteServer::start(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/cassettes/anthropic/text_stream.jsonl"),
    )
    .await;
    let catalog = lab.root.path().join("models.toml");
    let models = format!(
        "[[providers]]\nid='anthropic'\nkind='anthropic'\nbase_url='{}'\n\
         api_key_env='OFFLINE_TEST_API_KEY'\n[[models]]\nid='reviewer'\n\
         provider='anthropic'\ncontext_window=200000\nmax_output=4096\n",
        server.base_url(),
    );
    std::fs::write(&catalog, models).unwrap();
    let result = lab
        .command(&["session", "new", "--title", "Reserved", "--json"])
        .env("OPENCODE_RS_MODELS", &catalog)
        .env_remove("OFFLINE_TEST_API_KEY")
        .output()
        .unwrap();
    let id = new_id(result, true);
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let allocated = db.get_session(id).unwrap().unwrap();
    assert_eq!(allocated.title, "Reserved");
    assert_eq!(allocated.model_id, "reviewer");
    assert!(db.load_messages(id).unwrap().is_empty());
    assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("guide"));
    assert_eq!(server.request_count(), 0);
    assert!(!lab.paths.auth_file.exists());
    std::fs::write(&lab.paths.global_config, "default_agent = 'plan'\n").unwrap();
    let out = lab
        .command(&["run", "--session", &id.to_string(), "look", "--json"])
        .env("OPENCODE_RS_MODELS", &catalog)
        .env("OFFLINE_TEST_API_KEY", "local-script-key")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(server.request_count(), 1);
    assert_eq!(server.remaining_turns(), 0);
    let requests = server.recorded_requests();
    assert_eq!(requests[0].method, "POST");
    assert!(requests[0].path.ends_with("/messages"));
    assert_eq!(requests[0].header("x-api-key"), Some("local-script-key"));
    let body = requests[0].json();
    assert_eq!(body["model"], "reviewer");
    assert!(body["system"].to_string().contains("GUIDE_BODY"));
    assert_eq!(db.list_sessions().unwrap().len(), 1);
    assert_eq!(
        db.get_session(id).unwrap().unwrap().mode,
        opencode_core::AgentMode::Build
    );
    assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("guide"));
    server.shutdown().await;
}

#[test]
fn session_new_saves_custom_model_and_explicit_effort_without_auth_or_turn_startup() {
    use opencode_core::ReasoningEffort;
    let lab = Lab::new();
    std::fs::write(
        &lab.paths.project_config,
        "default_model = \"claude-sonnet-5-5\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(&lab.paths.project_agents_dir).unwrap();
    std::fs::write(
        lab.paths.project_agents_dir.join("writer.md"),
        "---\nmode: primary\nmodel: gpt-6.2-sol\n---\nprivate author instructions",
    )
    .unwrap();
    std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
    std::fs::write(&lab.paths.auth_file, "invalid [private credentials").unwrap();
    let configured = new_id(
        lab.offline(&["session", "new", "--agent", "writer", "--json"]),
        true,
    );
    let selected = new_id(
        lab.offline(&[
            "session",
            "new",
            "-m",
            "openai/gpt-6.2-sol#high",
            "--agent",
            "writer",
            "--json",
        ]),
        true,
    );
    let cleared = new_id(
        lab.offline(&[
            "session",
            "new",
            "--model",
            "gpt-6.2-sol#default",
            "--agent",
            "build",
        ]),
        false,
    );
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    for (id, agent, effort) in [
        (configured, Some("writer"), None),
        (selected, Some("writer"), Some(Some(ReasoningEffort::High))),
        (cleared, None, Some(None)),
    ] {
        let row = repo.get_session(id).unwrap().unwrap();
        assert_eq!(row.model_id, "gpt-6.2-sol");
        assert_eq!(repo.get_session_agent(id).unwrap().as_deref(), agent);
        assert_eq!(
            repo.session_effort(&row, agent.unwrap_or("build"), "gpt-6.2-sol")
                .unwrap(),
            effort
        );
        assert!(repo.load_messages(id).unwrap().is_empty());
    }
    assert_eq!(
        std::fs::read_to_string(&lab.paths.auth_file).unwrap(),
        "invalid [private credentials"
    );
    assert!(!lab.root.path().join("state/opencode-rs/snapshots").exists());
}

#[test]
fn session_new_rejects_unusable_or_ambiguous_selections_before_creating_a_database() {
    let lab = Lab::new();
    let path = database_path(&lab.paths);
    let reject = |options: &[&str]| {
        let args = [&["session", "new", "--json"][..], options].concat();
        let out = lab.offline(&args);
        assert!(!out.status.success(), "{args:?}");
        assert!(out.stdout.is_empty());
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(!text.contains("private-detail"), "{text}");
        assert!(!path.exists(), "{args:?}");
        text.into_owned()
    };
    reject(&[]); // broken project configuration
    std::fs::write(&lab.paths.project_config, "").unwrap();
    assert!(reject(&[]).contains("--model"));
    std::fs::write(
        &lab.paths.project_config,
        "default_model = \"gpt-6.2-sol\"\nreasoning_effort = \"high\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(&lab.paths.project_agents_dir).unwrap();
    for (name, fields) in [
        ("child", "mode: subagent"),
        ("stale", "mode: primary\nmodel: private-detail"),
        ("fixed", "mode: primary\nmodel: claude-sonnet-5-5"),
    ] {
        std::fs::write(
            lab.paths.project_agents_dir.join(format!("{name}.md")),
            format!("---\n{fields}\n---\nprivate-detail"),
        )
        .unwrap();
    }
    let id = Uuid::new_v4().to_string();
    assert!(reject(&["--title", "  UnTITLed  "]).contains("cleanup"));
    assert!(reject(&["--title", "\u{feff} Untitled \u{3000}"]).contains("cleanup"));
    for args in [
        &["--mode", "explore"][..],
        &["--title", "  "],
        &["--title", " \u{feff} \u{3000}"],
        &["--title", "private-detail\nbad"],
        &["--title", &"x".repeat(121)],
        &["--agent", "child"],
        &["--agent", "stale"],
        &["--agent", "private-detail"],
        &["--agent", "fixed", "--model", "gpt-6.2-sol"],
        &["--model", "gpt-6.2-sol#low"],
        &["--model", "gpt-6.2-sol#default"],
        &["--model", "gpt-6.2-sol#persistent"],
        &["--model", "private-detail"],
        &["--session", &id],
        &["--id", &id],
        &[&id],
    ] {
        reject(args);
    }
    let valid = new_id(
        lab.offline(&["session", "new", "--model", "gpt-6.2-sol#high"]),
        false,
    );
    let rows = SqliteRepository::open(path)
        .unwrap()
        .list_sessions()
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, valid);
}

#[test]
fn session_new_reports_failed_id_delivery_without_deleting_an_already_visible_chat() {
    let lab = Lab::new();
    std::fs::write(&lab.paths.project_config, "").unwrap();
    let (read, write) = std::io::pipe().unwrap();
    drop(read);
    let out = lab
        .command(&[
            "session",
            "new",
            "--model",
            "gpt-6.2-sol",
            "--title",
            "private detail",
            "--json",
        ])
        .env_remove("OPENCODE_RS_MODELS")
        .stdout(write)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.contains("saved") && error.contains("session list --full"));
    assert!(!error.contains("private detail"));
    let rows = SqliteRepository::open(database_path(&lab.paths))
        .unwrap()
        .list_sessions()
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "private detail");
}

#[cfg(unix)]
#[test]
fn session_new_never_launches_configured_mcp_or_worktree_commands() {
    let lab = Lab::new();
    std::fs::write(
        &lab.paths.project_config,
        "[worktree]\nstartup = \"echo startup > launched\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(&lab.paths.global_config_dir).unwrap();
    std::fs::write(&lab.paths.global_config,"default_model = \"gpt-6.2-sol\"\n[mcp.servers.test]\ntransport = \"stdio\"\ncommand = \"sh\"\nargs = [\"-c\", \"echo mcp > launched\"]\n").unwrap();
    let _id = new_id(lab.offline(&["session", "new"]), false);
    assert!(!lab.paths.workspace_root.join("launched").exists());
}

#[test]
fn skip_existing_opencode_import_preserves_workspace_scope_and_mixed_media_choices() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let dir = &lab.paths.workspace_root;
    std::fs::create_dir(dir.join("other")).unwrap();
    let input = dir.join("input.json");
    let wav = opencode_core::encode_base64(b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0");
    let mut payload = json!({
        "info":{"id":"ses_example","title":"Check media"},
        "messages":[
            {"type":"user","id":"msg_1","text":"Visible","files":[
                {"mime":"audio/wav","data":wav,"name":"private.wav","source":{"type":"inline"}},
                {"mime":"application/pdf","data":"JVBERi0xLjcK","source":{"type":"inline"}},
                {"mime":"image/png","data":"iVBORw0KGgo=","source":{"type":"inline"}}
            ]},
            {"type":"user","id":"msg_hidden","hidden":true,"text":"PRIVATE_HIDDEN","time":{"created":432}},
            {"type":"assistant","id":"msg_2","content":[{"type":"text","text":"Okay"}],"time":{"created":42}}
        ]
    });
    let save = |value: &Value| std::fs::write(&input, value.to_string()).unwrap();
    save(&payload);
    let run = |options: &[&str]| {
        let result = lab.offline(
            &[
                &[
                    "session",
                    "import",
                    "input.json",
                    "--from-opencode",
                    "--skip-existing",
                    "--json",
                ],
                options,
            ]
            .concat(),
        );
        assert!(result.status.success(), "{result:?}");
        for no in [
            &wav[..],
            "private.wav",
            "PRIVATE_HIDDEN",
            "JVBERi0",
            "iVBORw0",
            "Visible",
        ] {
            assert!(!String::from_utf8_lossy(&result.stdout).contains(no));
            assert!(!String::from_utf8_lossy(&result.stderr).contains(no));
        }
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let first = run(&[]);
    assert_eq!(first["skipped"], false);
    assert_eq!(first["parts"], 2);
    let skipped = json!({"skipped":true});
    payload["info"]["id"] = json!("ses_other");
    payload["messages"][1]["text"] = json!("Different hidden note");
    save(&payload);
    assert_eq!(run(&[]), skipped);
    let media = run(&["--include-media"]);
    assert_eq!(media["skipped"], false);
    assert_eq!(media["parts"], 5);
    assert_ne!(media["session_id"], first["session_id"]);
    assert_eq!(run(&["--include-media"]), skipped);
    let flags = &["--include-media", "--directory", "other"];
    let elsewhere = run(flags);
    assert_eq!(elsewhere["skipped"], false);
    assert_ne!(elsewhere["workspace_path"], first["workspace_path"]);
    assert_eq!(run(flags), skipped);
    payload["messages"][0]["files"][1]["data"] = json!("JVBERi0xLjYK");
    save(&payload);
    assert_eq!(run(&[]), skipped);
    assert_eq!(run(&["--include-media"])["skipped"], false);
    payload["messages"][2]["time"]["created"] = json!(43);
    save(&payload);
    assert_eq!(run(&[])["skipped"], false);
    let help = lab.offline(&["import", "--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("recordings"));
    let fresh = lab.offline(&[
        "import",
        "input.json",
        "--from-opencode",
        "--include-media",
        "--skip-existing",
    ]);
    assert!(fresh.status.success());
    assert!(String::from_utf8_lossy(&fresh.stdout).contains("recordings"));
    assert!(!String::from_utf8_lossy(&fresh.stdout).contains("private.wav"));
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    assert_eq!(repo.list_sessions().unwrap().len(), 6);
}

#[test]
fn absent_history_keeps_both_listing_renderers_and_search_hints_without_files() {
    for prefix in [&["sessions"][..], &["session", "list"]] {
        let lab = Lab::new();
        let run = |suffix: &[&str]| lab.offline(&[prefix, suffix].concat());
        for (options, text) in [
            (&[][..], "No sessions yet."),
            (&["--archived"], "No archived sessions in this workspace."),
            (
                &["--since", "2000-12-31", "--until", "2001-01-01"],
                "No sessions were updated in this date range.",
            ),
            (&["--search", "x"], "Search needs at least 2 characters."),
            (
                &["--search", "old", "--since", "2020-02-29"],
                "No sessions matched",
            ),
            (&["--json"], "[]"),
            (&["--json", "--archived", "--search", "old"], "[]"),
        ] {
            let result = run(options);
            assert!(
                result.status.success() && result.stderr.is_empty(),
                "{result:?}"
            );
            assert!(String::from_utf8(result.stdout).unwrap().starts_with(text));
        }
        let beyond = run(&["--json", "--search", "old", "--search-offset", "1"]);
        assert!(beyond.status.success());
        assert_eq!(beyond.stdout, b"[]\n");
        assert!(String::from_utf8(beyond.stderr)
            .unwrap()
            .contains("--search-offset"));
        for bad in [&["--since", "2023-02-29"][..], &["--sort", "relevance"]] {
            let result = run(bad);
            assert_eq!(result.status.code(), Some(1));
            assert!(result.stdout.is_empty() && !result.stderr.is_empty());
        }
        for name in ["cfg", "state", "data"] {
            assert!(!lab.root.path().join(name).exists(), "{name}");
        }

        let debug = run(&["--log-level", "debug", "--json"]);
        assert!(
            debug.status.success() && debug.stderr.is_empty(),
            "{debug:?}"
        );
        assert_eq!(debug.stdout, b"[]\n");
        assert!(
            std::fs::read_to_string(lab.root.path().join("state/opencode-rs/debug.log"))
                .unwrap()
                .contains("Local CLI diagnostics enabled")
        );
        assert!(!lab.root.path().join("data").exists());
    }
    let lab = Lab::new();
    let alias = lab.offline(&["session", "list", "--format", "json", "--max-count", "1"]);
    assert!(alias.status.success() && alias.stderr.is_empty());
    assert_eq!(alias.stdout, b"[]\n");
    assert!(!lab.root.path().join("state").exists());
    assert!(!lab.root.path().join("data").exists());
}

fn assert_listing_unavailable(lab: &Lab) {
    for command in [
        &["sessions", "--json"][..],
        &["session", "list", "--format", "opencode"],
        &["session", "list", "--search", "old"],
    ] {
        let output = lab.offline(command);
        assert_eq!(output.status.code(), Some(1), "{command:?} {output:?}");
        assert!(output.stdout.is_empty());
        let detail = String::from_utf8(output.stderr).unwrap();
        assert!(detail.contains("local session history"), "{detail}");
        assert!(
            !detail.contains("private") && !detail.contains(&*lab.root.path().to_string_lossy())
        );
        assert!(!lab.root.path().join("state").exists());
    }
}

#[test]
fn absent_history_never_substitutes_for_detached_sidecars_or_damaged_stores() {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let lab = Lab::new();
        let db = database_path(&lab.paths);
        std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
        let bad = lab.paths.data_dir.join(format!("opencode.db{suffix}"));
        std::fs::write(&bad, b"private bytes").unwrap();
        assert_listing_unavailable(&lab);
        assert_eq!(std::fs::read(&bad).unwrap(), b"private bytes");
        assert_eq!(std::fs::read_dir(&lab.paths.data_dir).unwrap().count(), 1);
        if !suffix.is_empty() {
            assert!(!db.exists());
            let source = lab.root.path().join("private.db");
            drop(SqliteRepository::open(&source).unwrap());
            std::fs::copy(&source, &db).unwrap();
            assert_listing_unavailable(&lab);
            assert_eq!(std::fs::read(&source).unwrap(), std::fs::read(&db).unwrap());
            assert_eq!(std::fs::read(&bad).unwrap(), b"private bytes");
            if suffix == "-wal" {
                let unrelated = [b'x'; 128];
                std::fs::write(&bad, unrelated).unwrap();
                assert_listing_unavailable(&lab);
                assert_eq!(std::fs::read(&bad).unwrap(), unrelated);
                assert_eq!(std::fs::read(&source).unwrap(), std::fs::read(&db).unwrap());
            }
        }
    }
    let lab = Lab::new();
    std::fs::write(lab.root.path().join("data"), b"private").unwrap();
    assert_listing_unavailable(&lab);
}

#[cfg(unix)]
#[test]
fn absent_history_rejects_redirected_roots_database_or_companions() {
    use std::os::unix::fs::symlink;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let lab = Lab::new();
        std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
        let source = lab.root.path().join("private.db");
        drop(SqliteRepository::open(&source).unwrap());
        let data = std::fs::read(&source).unwrap();
        let bad = lab.paths.data_dir.join(format!("opencode.db{suffix}"));
        if !suffix.is_empty() {
            drop(SqliteRepository::open(database_path(&lab.paths)).unwrap());
        }
        symlink(&source, &bad).unwrap();
        assert_listing_unavailable(&lab);
        assert_eq!(std::fs::read(&source).unwrap(), data);
        assert!(bad.is_symlink());
    }
    let lab = Lab::new();
    let target = lab.root.path().join("private");
    symlink(&target, lab.root.path().join("data")).unwrap();
    assert_listing_unavailable(&lab);
    assert!(!target.exists());
    std::fs::create_dir(&target).unwrap();
    assert_listing_unavailable(&lab);
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
}

#[test]
fn listing_reads_committed_wal_and_closed_history_without_implicit_logs() {
    let lab = Lab::new();
    let path = database_path(&lab.paths);
    let repo = SqliteRepository::open(&path).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let first = seed(&repo, &key, None);
    let listed = |id: Uuid, length: usize| {
        for command in [
            &["sessions", "--json"][..],
            &[
                "session",
                "list",
                "--search",
                "prompt",
                "--since",
                "1970-01-01",
                "--json",
            ],
        ] {
            let result = lab.offline(command);
            assert!(
                result.status.success() && result.stderr.is_empty(),
                "{result:?}"
            );
            let rows: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
            assert_eq!(rows.len(), length);
            assert!(rows.iter().any(|s| s["id"] == json!(id)));
            assert!(!lab.root.path().join("state").exists());
        }
    };
    listed(first, 1);
    let second = seed(&repo, &key, None);
    assert!(
        lab.paths
            .data_dir
            .join("opencode.db-wal")
            .metadata()
            .unwrap()
            .len()
            > 32
    );
    listed(second, 2);
    drop(repo);
    listed(second, 2);
}

#[test]
fn session_rename_changes_only_title_and_activity_and_returns_a_private_receipt() {
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let workspace = normalize_path(&lab.paths.workspace_root);
    let id = seed(&db, &workspace, None);
    let child = seed(&db, &workspace, Some(id));
    let prior = db.get_session(id).unwrap().unwrap();
    let child_before = db.get_session(child).unwrap();
    let transcript = db.load_messages(id).unwrap();
    let empty = db
        .create_session(&NewSession::new(&workspace, "other"))
        .unwrap();
    let title = format!("🦦  {}", "界".repeat(117));
    let out = lab.offline(&[
        "session",
        "rename",
        &id.to_string(),
        "--title",
        &format!("\u{feff}  {title}　"),
        "--json",
    ]);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({"session_id": id, "renamed":true})
    );
    let changed = db.get_session(id).unwrap().unwrap();
    assert!(changed.updated_at > prior.updated_at);
    assert_eq!(changed.title, title);
    let mut expected = prior;
    expected.title = title;
    expected.updated_at = changed.updated_at;
    assert_eq!(changed, expected);
    assert_eq!(db.load_messages(id).unwrap(), transcript);
    assert_eq!(
        db.get_session_agent(id).unwrap().as_deref(),
        Some("reviewer")
    );
    assert_eq!(db.get_session(child).unwrap(), child_before);
    assert_eq!(db.get_session(empty.id).unwrap(), Some(empty.clone()));
    assert_eq!(db.list_sessions().unwrap().len(), 3);
    let other = lab.offline(&[
        "session",
        "rename",
        &empty.id.to_string(),
        "--title",
        "empty chat private name",
    ]);
    assert!(other.status.success() && other.stderr.is_empty());
    assert_eq!(
        String::from_utf8(other.stdout).unwrap(),
        format!("Renamed local session {}.\n", empty.id)
    );
    assert_eq!(
        db.get_session(empty.id).unwrap().unwrap().title,
        "empty chat private name"
    );
    assert!(db.load_messages(empty.id).unwrap().is_empty());
    assert!(db.session_archives().unwrap().is_empty());
    assert!(!lab.paths.auth_file.exists());
    assert!(!lab.root.path().join("state").exists());
}

#[test]
fn session_rename_requires_an_active_workspace_primary_and_a_safe_different_title() {
    let lab = Lab::new();
    let reject = |id: Uuid, title: &str| {
        let output = lab.offline(&[
            "session",
            "rename",
            &id.to_string(),
            "--title",
            title,
            "--json",
        ]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty());
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(
            !err.contains("private") && !err.contains("reviewer") && !err.contains(&id.to_string())
        );
        assert!(!err.contains(&*lab.root.path().to_string_lossy()));
        assert!(!lab.root.path().join("state").exists());
        err
    };
    let missing = Uuid::new_v4();
    let missing_error = reject(missing, "private new");
    assert!(missing_error.contains("active top-level session"));
    assert!(!lab.root.path().join("data").exists());
    assert_eq!(
        lab.offline(&["session", "rename", &missing.to_string()])
            .status
            .code(),
        Some(2)
    );
    assert!(!lab.root.path().join("data").exists());
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let workspace = normalize_path(&lab.paths.workspace_root);
    let active = seed(&db, &workspace, None);
    let child = seed(&db, &workspace, Some(active));
    let foreign = seed(&db, "private elsewhere", None);
    let archived = seed(&db, &workspace, None);
    db.set_session_archived(archived, true).unwrap();
    let before = db.list_sessions().unwrap();
    for id in [missing, child, foreign, archived] {
        assert_eq!(reject(id, "private new"), missing_error);
        assert_eq!(reject(id, "private title"), missing_error);
    }
    assert!(reject(active, "private title  ").contains("different"));
    for invalid in [
        "  ",
        "\u{feff} Untitled\u{3000}",
        "private\nname",
        "private\r",
        "private\u{2028}line",
        "private\u{2029}line",
        "private\u{1b}[2J",
        &"🦦".repeat(121),
    ] {
        assert!(reject(active, invalid).contains("--title"));
    }
    assert_eq!(db.list_sessions().unwrap(), before);
    assert_eq!(db.session_archives().unwrap().get(&archived), Some(&true));
}

#[test]
fn session_rename_reports_receipt_failure_without_reverting_the_committed_title() {
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let id = seed(&db, &normalize_path(&lab.paths.workspace_root), None);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let result = lab
        .command(&[
            "session",
            "rename",
            &id.to_string(),
            "--title",
            "private change",
            "--json",
            "--log-level",
            "debug",
        ])
        .stdout(writer)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    let err = String::from_utf8(result.stderr).unwrap();
    assert!(err.contains("was renamed") && err.contains("session list --full"));
    assert!(!err.contains("private"));
    assert_eq!(db.get_session(id).unwrap().unwrap().title, "private change");
    let log = std::fs::read_to_string(lab.root.path().join("state/opencode-rs/debug.log")).unwrap();
    assert!(log.contains("Local CLI diagnostics enabled"));
    assert!(!log.contains("private"));
}

#[cfg(unix)]
#[test]
fn session_rename_never_starts_trusted_mcp_or_worktree_commands() {
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let id = seed(&db, &normalize_path(&lab.paths.workspace_root), None);
    std::fs::write(
        &lab.paths.project_config,
        "[worktree]\nstartup = \"echo startup > marker\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(&lab.paths.global_config_dir).unwrap();
    let marker = lab.root.path().join("mcp-started");
    std::fs::write(
        &lab.paths.global_config,
        format!(
            r#"[mcp.servers.fixture]
transport = "stdio"
command = "/bin/sh"
args = ["-c", 'printf started > "$1"', "marker", {}]
"#,
            serde_json::to_string(&marker).unwrap()
        ),
    )
    .unwrap();
    let output = lab.offline(&["session", "rename", &id.to_string(), "--title", "offline"]);
    assert!(output.status.success() && output.stderr.is_empty());
    assert!(!marker.exists());
    assert!(!lab.paths.workspace_root.join("marker").exists());
    assert!(!lab.paths.auth_file.exists());
}

#[test]
fn explicit_session_counts_validate_without_state_and_preserve_redirected_tables() {
    let lab = Lab::new();
    for value in ["0", "-1", "one", "4294967296", ""] {
        for flag in ["-n", "--max-count"] {
            let result = lab.offline(&["session", "list", flag, value]);
            assert_eq!(result.status.code(), Some(2));
            assert!(result.stdout.is_empty() && !result.stderr.is_empty());
        }
    }
    let empty = lab.offline(&["session", "list", "-n", "5"]);
    assert!(empty.status.success() && empty.stderr.is_empty());
    assert!(empty.stdout.starts_with(b"No sessions yet."));
    for name in ["cfg", "state", "data"] {
        assert!(!lab.root.path().join(name).exists());
    }

    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let first = seed(&db, &key, None);
    let last = seed(&db, &key, None);
    db.update_session_title(last, "Latest title").unwrap();
    let args = ["session", "list", "--full"];
    let table = lab.offline(&[&args[..], &["--limit", "1"]].concat());
    assert!(table.status.success() && table.stderr.is_empty());
    let text = std::str::from_utf8(&table.stdout).unwrap();
    assert!(text.contains(&last.to_string()) && text.contains("Latest title"));
    assert!(!text.contains(&first.to_string()));
    for flag in ["-n", "--max-count"] {
        let result = lab.offline(&[&args[..], &[flag, "1"]].concat());
        assert!(result.status.success() && result.stderr.is_empty());
        assert_eq!(result.stdout, table.stdout);
    }
}

#[test]
fn missing_export_ids_and_detached_pickers_never_start_history_or_implicit_logs() {
    let lab = Lab::new();
    let id = Uuid::new_v4().to_string();
    for command in [&["export"][..], &["session", "export"]] {
        for (options, reason) in [
            (&[id.as_str(), "-o", "missing.json"][..], "was not found"),
            (&["--session", &id, "--sanitize"], "was not found"),
            (&[], "no sessions in this workspace"),
            (&["--pick"], "interactive stdin and stderr"),
        ] {
            let result = lab.offline(&[command, options].concat());
            assert_eq!(result.status.code(), Some(1), "{result:?}");
            assert!(result.stdout.is_empty());
            assert!(String::from_utf8_lossy(&result.stderr).contains(reason));
            assert!(!lab.paths.workspace_root.join("missing.json").exists());
            for name in ["cfg", "data", "state"] {
                assert!(!lab.root.path().join(name).exists(), "{name}");
            }
        }
    }
    let result = lab.offline(&["--log-level", "debug", "session", "export", &id]);
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stdout.is_empty());
    assert!(
        std::fs::read_to_string(lab.root.path().join("state/opencode-rs/debug.log"))
            .unwrap()
            .contains("Local CLI diagnostics enabled")
    );
    assert!(!lab.root.path().join("data").exists());
}

fn reject_unsafe_history(lab: &Lab, id: Uuid) {
    let id = id.to_string();
    for args in [
        &["export"][..],
        &["export", "--session", &id, "-o", "never.json"],
        &["session", "export", &id, "--sanitize"],
        &["session", "export"],
        &["session", "archive", &id],
        &["session", "unarchive", &id],
        &["session", "delete", &id, "--yes", "--json"],
    ] {
        let result = lab.offline(args);
        assert_eq!(result.status.code(), Some(1), "{args:?} {result:?}");
        assert!(result.stdout.is_empty());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(!error.is_empty());
        assert!(!error.contains("private") && !error.contains(&*lab.root.path().to_string_lossy()));
        assert!(!lab.paths.workspace_root.join("never.json").exists());
    }
}

#[test]
fn exports_and_session_mutations_never_initialize_unrelated_sqlite_files() {
    let lab = Lab::new();
    std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
    let path = database_path(&lab.paths);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE private_data(value TEXT);
        INSERT INTO private_data VALUES ('private');",
    )
    .unwrap();
    drop(db);
    let bytes = std::fs::read(&path).unwrap();
    reject_unsafe_history(&lab, Uuid::new_v4());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(std::fs::read_dir(&lab.paths.data_dir).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn exports_and_session_mutations_reject_redirected_history_and_keep_the_real_chat() {
    use std::os::unix::fs::symlink;
    for parent in [true, false] {
        let lab = Lab::new();
        let target = lab.root.path().join("private");
        let source = target.join("opencode.db");
        let repo = SqliteRepository::open(&source).unwrap();
        let id = seed(&repo, &normalize_path(&lab.paths.workspace_root), None);
        let before = repo.list_sessions().unwrap();
        drop(repo);
        let path = database_path(&lab.paths);
        if parent {
            std::fs::create_dir_all(lab.paths.data_dir.parent().unwrap()).unwrap();
            symlink(&target, &lab.paths.data_dir).unwrap();
        } else {
            std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
            symlink(&source, path).unwrap();
        }
        let bytes = std::fs::read(&source).unwrap();
        reject_unsafe_history(&lab, id);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        let repo = SqliteRepository::open(&source).unwrap();
        assert_eq!(repo.list_sessions().unwrap(), before);
        assert!(repo.session_archives().unwrap().is_empty());
    }
}

#[test]
fn implicit_exports_read_wal_and_closed_chats_without_migrations_or_logging() {
    let lab = Lab::new();
    let path = database_path(&lab.paths);
    let repo = SqliteRepository::open(&path).unwrap();
    let id = seed(&repo, &normalize_path(&lab.paths.workspace_root), None);
    let export = |args: &[&str]| {
        let result = lab.offline(args);
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
        assert!(!lab.root.path().join("state").exists());
        let value: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(value["session"]["id"], json!(id));
        assert_eq!(value["messages"].as_array().unwrap().len(), 1);
        result.stdout
    };
    let active = export(&["export"]);
    assert_eq!(
        export(&["session", "export", "--session", &id.to_string()]),
        active
    );
    drop(repo);
    // Simulate a native store predating an optional index. A normal
    // read/write open would silently recreate the index.
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP INDEX idx_sessions_primary_updated;")
        .unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    assert_eq!(export(&["session", "export"]), active);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

fn current_opencode_export() -> Value {
    json!({
        "info": {
            "id":"ses_dddddddd0004","title":"Imported","projectID":"proj_other",
            "cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
            "time":{"created":1,"updated":2},"location":{"directory":"/elsewhere"}
        },
        "location":{"directory":"/elsewhere"},"messages":[]
    })
}

#[test]
fn empty_imports_leave_the_cleanup_list_without_renaming_nonempty_chats() {
    let lab = import_profile();
    let path = lab.paths.workspace_root.join("chat.json");
    let key = normalize_path(&lab.paths.workspace_root);
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let draft = repo
        .create_session(&NewSession::new(&key, "test").with_title("Untitled"))
        .unwrap();
    for opencode in [false, true] {
        for empty in [true, false] {
            let mut source = if opencode {
                current_opencode_export()
            } else {
                json!({"session":{}, "messages":[]})
            };
            source[if opencode { "info" } else { "session" }]["title"] = json!(" \tuNtitled\n ");
            if !empty {
                source["messages"] = if opencode {
                    json!([{"id":"msg_a","type":"user","text":"kept"}])
                } else {
                    json!([{"role":"user","parts":[{"type":"text","text":"kept"}]}])
                };
            }
            std::fs::write(&path, source.to_string()).unwrap();
            let output = if opencode {
                lab.offline(&["session", "import", "chat.json", "--json"])
            } else {
                lab.offline(&["import", "chat.json", "--json"])
            };
            assert!(output.status.success() && output.stderr.is_empty());
            let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
            let id = Uuid::parse_str(receipt["session_id"].as_str().unwrap()).unwrap();
            let expected = if empty {
                "Imported session"
            } else {
                "uNtitled"
            };
            assert_eq!(receipt["title"], expected);
            assert_eq!(repo.get_session(id).unwrap().unwrap().title, expected);
            let messages = repo.load_messages(id).unwrap();
            if empty {
                assert!(messages.is_empty());
            } else {
                assert_eq!(messages.len(), 1);
                assert_eq!(
                    messages[0].public_parts().cloned().collect::<Vec<_>>(),
                    vec![MessagePart::text("kept")]
                );
            }
        }
    }
    assert_eq!(repo.list_sessions().unwrap().len(), 5);
    assert_eq!(
        repo.workspace_empty_session_candidates(&key).unwrap(),
        vec![(draft.id, draft.title)]
    );
}

#[test]
fn current_opencode_import_recognizes_named_empty_sessions_and_replaces_location() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let workspace = &lab.paths.workspace_root;
    std::fs::create_dir(workspace.join("sub")).unwrap();
    std::fs::write(
        workspace.join("import.json"),
        current_opencode_export().to_string(),
    )
    .unwrap();
    let out = lab.offline(&["session", "import", "import.json", "--directory", "sub/.."]);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("OpenCode") && text.contains("messages: 0 (0 parts)"),
        "{text}"
    );
    assert!(!text.contains("elsewhere") && !text.contains("ses_dddddddd0004"));
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let rows = repo.list_sessions().unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert!(text.contains(&format!("Imported session {}", row.id)));
    assert_eq!(row.title, "Imported");
    assert_eq!(row.workspace_path, normalize_path(workspace));
    assert!(repo.load_messages(row.id).unwrap().is_empty());
    assert!(row.parent_id.is_none());

    // An empty title/content match cannot establish duplicate identity.
    let out = lab.offline(&[
        "import",
        "import.json",
        "--from-opencode",
        "--skip-existing",
        "--json",
    ]);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    let receipt = serde_json::from_slice::<Value>(&out.stdout).unwrap();
    assert_eq!(receipt["source"], "opencode_text");
    assert_eq!(receipt["skipped"], false);
    assert_eq!(receipt["messages"], 0);
    assert!(receipt["warning"]
        .as_str()
        .unwrap()
        .contains("fully compare"));
    assert_ne!(receipt["session_id"], row.id.to_string());
    assert_eq!(repo.list_sessions().unwrap().len(), 2);
}

#[test]
fn opencode_format_checks_current_transfers_before_storage_and_keeps_errors_private() {
    let lab = Lab::new();
    let file = lab.paths.workspace_root.join("PRIVATE.json");
    let args = ["session", "import", "PRIVATE.json", "--format", "opencode"];
    let absent = lab.offline(&args);
    assert_eq!(absent.status.code(), Some(1));
    assert!(absent.stdout.is_empty());
    assert_eq!(absent.stderr, b"Failed to read session data\n");
    for extra in [
        &["--json"][..],
        &["--from-opencode"],
        &["--include-media"],
        &["--from-opencode", "--include-media"],
    ] {
        let usage = lab.offline(&[&args[..], extra].concat());
        assert_eq!(usage.status.code(), Some(2));
        assert!(usage.stdout.is_empty());
    }
    let top = lab.offline(&args[1..]);
    assert_eq!(top.status.code(), Some(2));
    let reject = |wire: &str| {
        std::fs::write(&file, wire).unwrap();
        let result = lab.offline(&args);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(result.stdout.is_empty());
        assert_eq!(result.stderr, b"Failed to import session: Bad Request\n");
        assert!(!lab.root.path().join("data").exists());
        assert!(!lab.root.path().join("state").exists());
    };
    reject("PRIVATE malformed");
    reject(r#"{"session":{"title":"PRIVATE"},"messages":[]}"#);
    let mut doc = current_opencode_export();
    doc["info"]["title"] = json!("PRIVATE title");
    doc["messages"] = json!([
        {"type":"user","id":"msg_q","text":"PRIVATE question","time":{"created":1}},
        {"type":"assistant","id":"msg_a","time":{"created":2,"completed":3},
         "agent":"build","model":{"id":"PRIVATE","providerID":"local"},
         "content":[{"type":"text","text":"PRIVATE answer"}]}
    ]);
    for (path, value) in [
        ("/info/tokens", Value::Null),
        (
            "/messages/0",
            json!({"id":"msg_q","role":"user","text":"PRIVATE"}),
        ),
        (
            "/messages/1",
            json!({"info":{"id":"msg_a","role":"assistant"},"parts":[{"type":"text","text":"PRIVATE"}]}),
        ),
        ("/messages/0/time", Value::Null),
        ("/messages/1/time/completed", json!(1)),
        ("/messages/1/time/completed", Value::Null),
        ("/messages/1/model/providerID", json!("")),
        ("/messages/1/agent", Value::Null),
        ("/messages/1/id", json!("msg_q")),
        (
            "/messages/1/content/0",
            json!({"type":"text","text":"PRIVATE","messageID":"msg_q"}),
        ),
    ] {
        let mut bad = doc.clone();
        *bad.pointer_mut(path).unwrap() = value;
        reject(&bad.to_string());
    }
    for (row, key, value) in [
        (0, "role", json!("user")),
        (0, "parts", json!([])),
        (0, "files", json!({"PRIVATE":"wrong shape"})),
        (1, "sessionID", json!("ses_PRIVATE")),
    ] {
        let mut bad = doc.clone();
        bad["messages"][row][key] = value;
        reject(&bad.to_string());
    }
    doc["messages"][1]["time"] = json!({"created":2});
    doc["messages"].as_array_mut().unwrap().remove(0);
    reject(&doc.to_string());
}

fn opencode_import_receipt(out: Output, incomplete: bool) -> Uuid {
    assert!(out.status.success(), "{out:?}");
    if incomplete {
        assert_eq!(
            out.stderr,
            b"warning: Could not fully compare this conversation. Imported a fresh session.\n"
        );
    } else {
        assert!(out.stderr.is_empty(), "{out:?}");
    }
    let line = String::from_utf8(out.stdout).unwrap();
    let id = Uuid::parse_str(line.trim_end().strip_prefix("Imported session: ").unwrap()).unwrap();
    assert_eq!(line, format!("Imported session: {id}\n"));
    id
}

#[test]
fn opencode_format_imports_settled_text_and_skips_exact_local_repeats() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let root = &lab.paths.workspace_root;
    let file = root.join("input.json");
    std::fs::create_dir(root.join("sub")).unwrap();
    let mut doc = current_opencode_export();
    doc["info"]["title"] = json!("PRIVATE title");
    doc["messages"] = json!([
        {"type":"user","id":"msg_q","time":{"created":1},"text":"settled question",
         "files":[{"name":"private.png","source":{"type":"uri","uri":"file:///private.png"}}]},
        {"type":"assistant","id":"msg_pending","time":{"created":2},
         "agent":"build","model":{"id":"PRIVATE","providerID":"local"},
         "content":[{"type":"text","text":"unfinished"}]},
        {"type":"shell","id":"msg_shell","time":{"created":3},"shellID":"sh_unused","status":"running","command":"PRIVATE"},
        {"type":"assistant","id":"msg_done","time":{"created":4,"completed":5},
         "agent":"build","model":{"id":"PRIVATE","providerID":"local"},
         "content":[{"type":"reasoning","text":"PRIVATE"},{"type":"text","text":"settled answer"}]},
        {"type":"idle","id":"msg_idle","time":{"created":6},"outcome":"succeeded"}
    ]);
    let import = |value: &Value| {
        std::fs::write(&file, value.to_string()).unwrap();
        lab.offline(&[
            "session",
            "import",
            "--format=opencode",
            "input.json",
            "--directory",
            "sub/..",
        ])
    };
    let id = opencode_import_receipt(import(&doc), false);
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let before = repo.list_sessions().unwrap();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].id, id);
    assert_eq!(before[0].workspace_path, normalize_path(root));
    assert_ne!(before[0].model_id, "PRIVATE");
    let rows = repo.load_messages(id).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].parts, [MessagePart::text("settled question")]);
    assert_eq!(rows[1].parts, [MessagePart::text("settled answer")]);
    assert!(rows.iter().all(|row| row.session_id == id));
    doc["info"]["id"] = json!("ses_fresh");
    let skip = import(&doc);
    assert!(skip.status.success() && skip.stdout.is_empty());
    assert_eq!(skip.stderr, b"Session already exists\n");
    assert_eq!(repo.list_sessions().unwrap(), before);
    assert_eq!(repo.load_messages(id).unwrap(), rows);
    doc["messages"][0]["text"] = json!("different question");
    assert_ne!(opencode_import_receipt(import(&doc), false), id);
    // Existing migration readers retain their explicit compatibility choices.
    let normal = lab.offline(&[
        "session",
        "import",
        "input.json",
        "--from-opencode",
        "--json",
    ]);
    assert!(normal.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&normal.stdout).unwrap()["messages"],
        3
    );
    assert!(!lab.root.path().join("state").exists());
}

#[test]
fn opencode_format_retries_after_a_lost_receipt_without_another_import() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let mut doc = current_opencode_export();
    doc["messages"] =
        json!([{"id":"msg_question","type":"user","text":"PRIVATE","time":{"created":1}}]);
    std::fs::write(lab.paths.workspace_root.join("input.json"), doc.to_string()).unwrap();
    let args = ["session", "import", "input.json", "--format", "opencode"];
    let (read, write) = std::io::pipe().unwrap();
    drop(read);
    let lost = lab
        .command(&args)
        .env_remove("OPENCODE_RS_MODELS")
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .stdout(write)
        .output()
        .unwrap();
    assert_eq!(lost.status.code(), Some(1));
    assert_eq!(lost.stderr,b"error: The chat was imported but printing failed. Check session list --full before retrying.\n");
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let saved = repo.list_sessions().unwrap();
    assert_eq!(saved.len(), 1);
    let retry = lab.offline(&args);
    assert!(retry.status.success() && retry.stdout.is_empty());
    assert_eq!(retry.stderr, b"Session already exists\n");
    assert_eq!(repo.list_sessions().unwrap(), saved);
}

#[test]
fn opencode_format_round_trips_local_full_empty_and_sanitized_exports() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let root = &lab.paths.workspace_root;
    std::fs::create_dir(root.join("target")).unwrap();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let src = seed(&repo, &normalize_path(root), None);
    let import = || {
        lab.offline(&[
            "session",
            "import",
            "input.json",
            "--format",
            "opencode",
            "--directory",
            "target",
            "--skip-existing",
        ])
    };
    let file = root.join("input.json");
    std::fs::write(&file, current_opencode_export().to_string()).unwrap();
    let empty = opencode_import_receipt(import(), true);
    assert!(repo.load_messages(empty).unwrap().is_empty());
    for redacted in [false, true] {
        let id = src.to_string();
        let mut args = vec!["export", &id, "--to-opencode"];
        if redacted {
            args.push("--sanitize");
        }
        let out = lab.offline(&args);
        assert!(out.status.success(), "{out:?}");
        std::fs::write(&file, out.stdout).unwrap();
        let new = opencode_import_receipt(import(), redacted);
        assert_ne!(src, new);
        let text = if redacted {
            "[redacted: text]"
        } else {
            "private prompt"
        };
        assert_eq!(
            repo.load_messages(new).unwrap()[0].parts,
            [MessagePart::text(text)]
        );
        if redacted {
            assert_ne!(opencode_import_receipt(import(), true), new);
        } else {
            let skip = import();
            assert!(skip.status.success() && skip.stdout.is_empty());
            assert_eq!(skip.stderr, b"Session already exists\n");
        }
    }
    assert_eq!(repo.list_sessions().unwrap().len(), 5);
}

#[test]
fn opencode_visible_content_requires_matching_declared_owners_before_storage() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let file = lab.paths.workspace_root.join("input.json");
    let mut export = current_opencode_export();
    export["messages"] = json!([
        {"type":"user","id":"msg_q","text":"PRIVATE question","files":[
            {"mime":"image/png","data":"iVBORw0KGgo=","source":{"type":"inline"}}
        ]},
        {"type":"assistant","id":"msg_a","content":[{"type":"text","text":"PRIVATE answer"}]},
        {"info":{"id":"msg_b","role":"user"},"parts":[
            {"type":"text","text":"PRIVATE legacy"},
            {"type":"file","mime":"image/png","url":"data:image/png;base64,iVBORw0KGgo="}
        ]}
    ]);
    let reject = |wire: String, media: bool| {
        std::fs::write(&file, wire).unwrap();
        for prefix in [&["session", "import"][..], &["import"]] {
            let mut args = prefix.to_vec();
            args.extend(["input.json", "--skip-existing"]);
            if media {
                args.extend(["--from-opencode", "--include-media", "--json"]);
            }
            let out = lab.offline(&args);
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert!(out.stdout.is_empty());
            let err = String::from_utf8(out.stderr).unwrap();
            assert!(err.contains("OpenCode"), "{err}");
            for raw in ["PRIVATE", "iVBOR", "msg_", "ses_", "input.json"] {
                assert!(!err.contains(raw), "{err}");
            }
            assert!(!lab.root.path().join("data").exists());
            assert!(!lab.root.path().join("state").exists());
        }
    };
    for (path, field, value, media) in [
        ("/messages/0", "sessionID", json!("ses_PRIVATE"), false),
        ("/messages/1", "messageID", json!("msg_PRIVATE"), false),
        (
            "/messages/1/content/0",
            "sessionID",
            json!("ses_PRIVATE"),
            false,
        ),
        ("/messages/1/content/0", "messageID", json!("msg_q"), false),
        ("/messages/2/info", "sessionID", Value::Null, false),
        (
            "/messages/2/parts/0",
            "messageID",
            json!({"bad":"PRIVATE"}),
            false,
        ),
        (
            "/messages/2/parts/0",
            "sessionID",
            json!("ses_PRIVATE"),
            false,
        ),
        ("/messages/2", "id", json!("msg_PRIVATE"), false),
        ("/messages/0/files/0", "messageID", json!("msg_a"), true),
        ("/messages/0/files/0", "sessionID", Value::Null, true),
        (
            "/messages/2/parts/1",
            "sessionID",
            json!("ses_PRIVATE"),
            true,
        ),
        ("/messages/2/parts/1", "messageID", json!(""), true),
    ] {
        let mut bad = export.clone();
        bad.pointer_mut(path).unwrap()[field] = value;
        reject(bad.to_string(), media);
    }
    for (field, media) in [
        (r#""id":"msg_q""#, false),
        (r#""type":"text""#, false),
        (r#""mime":"image/png""#, true),
    ] {
        let wire = export.to_string().replacen(
            field,
            &format!(r#"{field},"sessionID":"ses_dddddddd0004","sessionID":"ses_dddddddd0004""#),
            1,
        );
        assert_ne!(wire, export.to_string());
        reject(wire, media);
    }
}

#[test]
fn opencode_owner_checks_preserve_visible_rows_and_skip_unrelated_parts() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let mut export = current_opencode_export();
    export["messages"] = json!([
        {"type":"user","id":"msg_q","text":"Keep","sessionID":"ses_dddddddd0004","files":[
            {"data":"iVBORw0KGgo=","mime":"image/png","source":{"type":"inline"},"messageID":"msg_q"},
            {"data":"private","mime":"unknown","sessionID":null}
        ]},
        {"type":"assistant","id":"msg_a","content":[
            {"type":"text","ignored":true,"text":"private","messageID":1},
            {"type":"tool","sessionID":"ses_other"},
            {"type":"text","text":"Reply","messageID":"msg_a"}
        ]},
        {"info":{"id":"msg_l","role":"user","sessionID":"ses_dddddddd0004"},"parts":[
            {"type":"text","messageID":"msg_l","text":"Followup"},
            {"type":"file","url":"file:///private","mime":"image/png","sessionID":null}
        ]},
        {"type":"user","hidden":true,"text":"private","sessionID":false}
    ]);
    std::fs::write(
        lab.paths.workspace_root.join("input.json"),
        export.to_string(),
    )
    .unwrap();
    let out = lab.offline(&[
        "session",
        "import",
        "input.json",
        "--from-opencode",
        "--include-media",
        "--json",
    ]);
    assert!(out.status.success(), "{out:?}");
    let receipt: Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = Uuid::parse_str(receipt["session_id"].as_str().unwrap()).unwrap();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let rows = repo.load_messages(id).unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|m| m.session_id == id));
    assert_eq!(receipt["parts"], 4);
    assert_eq!(rows[0].parts[0], MessagePart::text("Keep"));
    assert_eq!(rows[1].parts, [MessagePart::text("Reply")]);
    assert_eq!(rows[2].parts, [MessagePart::text("Followup")]);
}

#[test]
fn current_opencode_import_is_text_only_and_deduplicates_with_explicit_imports() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let workspace = &lab.paths.workspace_root;
    let mut payload = current_opencode_export();
    payload.as_object_mut().unwrap().remove("location");
    payload["info"]["permissions"] = json!([{"action":"edit","effect":"allow"}]);
    payload["info"]["model"] = json!({"id":"private-model","providerID":"private-provider"});
    payload["messages"] = json!([
        {"id":"msg_a","type":"user","text":"visible question","files":[
            {"url":"file:///private-wrong","mime":"application/pdf"},
            {"url":"data:application/pdf;base64,JVBERi0xLjcK","mime":"application/pdf"}
        ]},
        {"id":"msg_b","type":"assistant","content":[
            {"type":"reasoning","text":"private reasoning"},
            {"type":"text","text":"visible answer"},
            {"type":"tool","input":{"command":"private command"}}
        ]}
    ]);
    let file = workspace.join("import.json");
    std::fs::write(&file, payload.to_string()).unwrap();
    let out = lab.offline(&["import", "import.json", "--json"]);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    let receipt = serde_json::from_slice::<Value>(&out.stdout).unwrap();
    assert_eq!(receipt["source"], "opencode_text");
    assert_eq!(receipt["messages"], 2);
    assert_eq!(receipt["parts"], 2);
    assert_ne!(receipt["model_id"], "private-model");
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let id = Uuid::parse_str(receipt["session_id"].as_str().unwrap()).unwrap();
    let messages = repo.load_messages(id).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].parts, [MessagePart::text("visible question")]);
    assert_eq!(messages[1].parts, [MessagePart::text("visible answer")]);
    assert!(repo
        .list_approvals(&normalize_path(workspace))
        .unwrap()
        .is_empty());

    for extra in [vec![], vec!["--from-opencode"]] {
        let mut args = vec!["session", "import", "import.json", "--skip-existing"];
        args.extend(extra);
        let out = lab.offline(&args);
        assert!(out.status.success() && out.stdout.is_empty(), "{out:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.starts_with("Session already exists."));
        assert!(!err.contains(&id.to_string()));
    }
    assert_eq!(repo.list_sessions().unwrap().len(), 1);
}

#[test]
fn current_opencode_import_rejects_mixed_or_stripped_files_before_creating_storage() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let file = lab.paths.workspace_root.join("import.json");
    for (pointer, value) in [
        ("/info/projectID", json!("")),
        ("/info/location/directory", json!("")),
        ("/info/time/created", json!(10)),
        ("/info/title", json!("\n  ")),
        ("/info/cost", json!(-1)),
        ("/info/tokens/cache/read", json!(-2)),
        ("/info/tokens", Value::Null),
        (
            "/messages",
            json!([{"type":"user","id":"msg_a","hidden":true,"text":"hidden"}]),
        ),
        (
            "/messages",
            json!([{"type":"shell","id":"msg_a","output":"hidden"}]),
        ),
        (
            "/messages",
            json!([{"type":"assistant","id":"msg_a","content":[{"type":"reasoning","text":"hidden"}]}]),
        ),
    ] {
        let mut payload = current_opencode_export();
        *payload.pointer_mut(pointer).unwrap() = value;
        std::fs::write(&file, payload.to_string()).unwrap();
        for args in [
            &["import", "import.json"][..],
            &["import", "import.json", "--from-opencode"],
        ] {
            let out = lab.offline(args);
            assert!(
                !out.status.success() && out.stdout.is_empty(),
                "{pointer} {out:?}"
            );
            assert!(!database_path(&lab.paths).exists());
        }
    }
    let mut mixed = current_opencode_export();
    mixed["session"] = json!({"title":"Untrusted"});
    std::fs::write(&file, mixed.to_string()).unwrap();
    assert!(!lab
        .offline(&["session", "import", "import.json"])
        .status
        .success());
    mixed["messages"] = json!([{"type":"user","id":"msg_a","text":"not imported"}]);
    std::fs::write(&file, mixed.to_string()).unwrap();
    assert!(!lab
        .offline(&["import", "import.json", "--from-opencode"])
        .status
        .success());
    assert!(!database_path(&lab.paths).exists());
}

#[test]
fn opencode_import_resolves_relative_directory_and_skips_only_the_same_local_data() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let workspace = &lab.paths.workspace_root;
    std::fs::create_dir(workspace.join("sub")).unwrap();
    let file = workspace.join("conversation.json");
    let mut content = json!({
        "info": {
            "id": "ses_dddddddd0004", "title": "Imported", "projectID": "proj_other",
            "cost": 42, "tokens": {"input": 100, "output": 123, "reasoning": 0, "cache": {"read": 0, "write": 0}},
            "time": {"created": 1, "updated": 2},
            "location": {"directory": "/elsewhere"},
            "permissions": [{"action":"edit", "effect":"allow"}]
        },
        "location": {"directory": "/elsewhere"},
        "messages": [
            {"id":"msg_a", "type":"user", "text":"Private question", "time":{"created":1}},
            {"id":"msg_b", "type":"assistant", "content":[
                {"type":"text", "text":"Private reply"}, {"type":"tool","name":"bash","input":"never"}
            ], "time":{"created":2}}
        ]
    });
    std::fs::write(&file, content.to_string()).unwrap();
    let args = [
        "session",
        "import",
        "conversation.json",
        "--from-opencode",
        "--directory",
        "sub/..",
        "--skip-existing",
        "--json",
    ];
    let import = || {
        let result = lab.offline(&args);
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
        assert!(!String::from_utf8_lossy(&result.stdout).contains("Private"));
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let receipt = import();
    assert_eq!(receipt["skipped"], false);
    assert_eq!(receipt["workspace_path"], normalize_path(workspace));
    assert_eq!(receipt["messages"], 2);
    assert_eq!(receipt["parts"], 2);
    let id = Uuid::parse_str(receipt["session_id"].as_str().unwrap()).unwrap();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let rows = repo.list_sessions().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].workspace_path, normalize_path(workspace));
    assert!(rows[0].parent_id.is_none());
    let messages = repo.load_messages(id).unwrap();
    assert_eq!(messages[1].parts, [MessagePart::text("Private reply")]);
    assert_eq!(messages[0].parts, [MessagePart::text("Private question")]);
    assert!(repo
        .list_approvals(&normalize_path(workspace))
        .unwrap()
        .is_empty());

    assert_eq!(import(), json!({"skipped":true}));
    content["info"]["id"] = json!("ses_new_origin");
    std::fs::write(&file, content.to_string()).unwrap();
    assert_eq!(import(), json!({"skipped":true}));
    assert_eq!(repo.list_sessions().unwrap(), rows);
    content["messages"][0]["text"] = json!("Different question");
    std::fs::write(&file, content.to_string()).unwrap();
    let next = import();
    assert_eq!(next["skipped"], false);
    assert_ne!(next["session_id"], receipt["session_id"]);
    assert_eq!(repo.list_sessions().unwrap().len(), 2);
    assert_eq!(repo.load_messages(id).unwrap(), messages);
}

#[test]
fn terminal_row_privacy_does_not_change_piped_tables_search_queries_or_json() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let title = "synthetic-credential-marker";
    let id = repo
        .create_session(
            &NewSession::new(normalize_path(&lab.paths.workspace_root), "model").with_title(title),
        )
        .unwrap()
        .id;
    for command in [&["session", "list"][..], &["sessions"]] {
        for options in [
            &["--full"][..],
            &["--no-pager"],
            &["--search", "marker"],
            &["--search", "marker", "--json"],
            &["--search", "missing synthetic-credential-marker"],
            &["--json"],
        ] {
            let args = [command, options].concat();
            let baseline = lab.offline(&args);
            let guarded = lab
                .command(&args)
                .env("SESSION_TEST_API_KEY", title)
                .env("OPENCODE_RS_MODELS", "missing.toml")
                .output()
                .unwrap();
            assert!(baseline.status.success() && guarded.status.success());
            assert_eq!(baseline.stdout, guarded.stdout);
            assert_eq!(baseline.stderr, guarded.stderr);
            let text = String::from_utf8(guarded.stdout).unwrap();
            assert!(text.contains(title));
            if options.contains(&"--json") {
                let rows: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(rows[0]["id"], id.to_string());
            }
        }
    }
    assert!(!lab.root.path().join("state").exists());
}

#[test]
fn source_preview_checks_leave_piped_search_snippets_and_ranking_unchanged() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let workspace = normalize_path(&lab.paths.workspace_root);
    let create = |title: &str| {
        repo.create_session(&NewSession::new(&workspace, "model").with_title(title))
            .unwrap()
            .id
    };
    let marker = "synthetic-preview-marker";
    let id = create("Ranked first");
    repo.append_message(&Message::text(
        id,
        Role::User,
        format!("needle{}{marker}", "m".repeat(80)),
        now_millis(),
    ))
    .unwrap();
    repo.append_message(&Message::new(
        id,
        Role::Tool,
        vec![MessagePart::tool_result(
            "local",
            "read",
            format!("{marker}{}needle", "b".repeat(34)),
            false,
            false,
        )],
        now_millis(),
    ))
    .unwrap();
    repo.append_message(&Message::text(
        create("Other result"),
        Role::User,
        "needle",
        now_millis(),
    ))
    .unwrap();
    for json in [false, true] {
        let mut args = vec!["sessions", "--full", "--search", "needle"];
        if json {
            args.push("--json");
        }
        let plain = lab.offline(&args);
        let guarded = lab
            .command(&args)
            .env("PREVIEW_API_KEY", marker)
            .env("OPENCODE_RS_MODELS", "missing.toml")
            .output()
            .unwrap();
        assert!(plain.status.success() && guarded.status.success());
        assert_eq!(plain.stdout, guarded.stdout);
        assert_eq!(plain.stderr, guarded.stderr);
        let text = std::str::from_utf8(&plain.stdout).unwrap();
        assert!(text.contains("synthetic-") && text.contains("marker"));
        assert!(!text.contains(marker) && !text.contains("(private row)"));
        if json {
            let rows: Vec<Value> = serde_json::from_str(text).unwrap();
            assert_eq!(rows[0]["id"], id.to_string());
            assert_eq!(rows[0]["match_count"], 2);
            assert_eq!(rows[0]["snippets"][0]["source"], "message");
            assert_eq!(rows[0]["snippets"][1]["source"], "tool");
        }
    }
    assert!(!lab.root.path().join("state").exists());
}

fn import_with_route(lab: &Lab, catalog: &str, model: &str, keyed: bool, nested: bool) -> Output {
    let root = &lab.paths.workspace_root;
    std::fs::write(root.join("models.toml"), catalog).unwrap();
    let source = json!({
        "session":{"title":"Private source", "model_id":model},
        "messages":[{"role":"user","created_at":1,"parts":[{"type":"text","text":"PRIVATE_CONTENT"}]}]
    });
    std::fs::write(root.join("chat.json"), source.to_string()).unwrap();
    let mut cmd = lab.command(if nested {
        &["session", "import"]
    } else {
        &["import"]
    });
    if !nested {
        cmd.arg("--skip-existing");
    }
    cmd.args(["chat.json", "--json"])
        .env("OPENCODE_RS_MODELS", root.join("models.toml"))
        .env_remove("PRIVATE_IMPORT_ROUTE")
        .env_remove("PRIVATE_CURRENT_ROUTE");
    if keyed {
        cmd.env("PRIVATE_IMPORT_ROUTE", "private-fixture-key");
    }
    cmd.output().unwrap()
}

const IMPORT_ROUTES: &str = r#"[[providers]]
id="one"
kind="anthropic"
base_url="http://127.0.0.1:1/private"
api_key_env="PRIVATE_IMPORT_ROUTE"
[[providers]]
id="two"
kind="anthropic"
base_url="http://127.0.0.1:1/other"
api_key_env="PRIVATE_CURRENT_ROUTE"
[[models]]
id="current"
provider="two"
context_window=4096
max_output=256
[[models]]
id="source"
provider="one"
context_window=4096
max_output=256
retired_replacement="current"
"#;

#[test]
fn imports_refuse_conflicting_routes_before_history_and_allow_a_unique_source() {
    let lab = import_profile();
    std::fs::write(&lab.paths.project_config, "default_model = 'current'").unwrap();
    let path = database_path(&lab.paths);
    let duplicate_model =
        "[[models]]\nid='source'\nprovider='two'\ncontext_window=8192\nmax_output=512\n";
    let duplicate_provider = "[[providers]]\nid='one'\nkind='anthropic'\nbase_url='http://127.0.0.1:1/alternate'\napi_key_env='PRIVATE_CURRENT_ROUTE'\n";
    let duplicate_current = duplicate_model.replace("'source'", "'current'");
    for (extra, requested) in [
        (duplicate_model, "source"),
        (duplicate_provider, "source"),
        (&duplicate_current, "unknown"),
        (&duplicate_current, "current"),
    ] {
        for nested in [false, true] {
            let catalog = if nested {
                format!("{extra}{IMPORT_ROUTES}")
            } else {
                format!("{IMPORT_ROUTES}{extra}")
            };
            let output = import_with_route(&lab, &catalog, requested, nested, nested);
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty());
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(error.contains("duplicate model or provider IDs"), "{error}");
            for private in [
                "Private source",
                "PRIVATE_",
                "private-fixture-key",
                "127.0.0.1",
            ] {
                assert!(!error.contains(private));
            }
            assert!(!path.exists());
            assert!(!lab.root.path().join("state").exists());
        }
    }
    // A keyed, exact model does not use the conflicting configured fallback.
    let catalog = format!("{IMPORT_ROUTES}{duplicate_current}");
    let created = import_with_route(&lab, &catalog, "source", true, true);
    assert!(created.status.success(), "{created:?}");
    let receipt: Value = serde_json::from_slice(&created.stdout).unwrap();
    assert_eq!(receipt["model_id"], "source");
    let retry = import_with_route(&lab, IMPORT_ROUTES, "source", true, false);
    assert!(retry.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&retry.stdout).unwrap(),
        json!({"skipped":true})
    );
    let literal = format!("{IMPORT_ROUTES}[[models]]\nid='one/source#high'\nprovider='one'\ncontext_window=8192\nmax_output=256\n");
    let created = import_with_route(&lab, &literal, "one/source#high", true, false);
    assert!(created.status.success(), "{created:?}");
    let receipt: Value = serde_json::from_slice(&created.stdout).unwrap();
    assert_eq!(receipt["model_id"], "one/source#high");
}

#[test]
fn import_retries_compare_the_effective_literal_route_and_leave_archives_alone() {
    let lab = import_profile();
    let import = |model, key| {
        let output = import_with_route(&lab, IMPORT_ROUTES, model, key, false);
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let skipped = json!({"skipped":true});
    assert_eq!(import("source", false)["model_id"], "current");
    assert_eq!(import("source", false), skipped);
    // A qualified CLI selector in imported data isn't a literal local ID.
    assert_eq!(import("one/source", true), skipped);
    let selected = import("source", true);
    assert_eq!(selected["model_id"], "source");
    assert_eq!(import("source", true), skipped);
    assert_eq!(import("source", false), skipped);
    let id = Uuid::parse_str(selected["session_id"].as_str().unwrap()).unwrap();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    db.set_session_archived(id, true).unwrap();
    let before = db.get_session(id).unwrap();
    let history = db.load_messages(id).unwrap();
    let next = import("source", true);
    assert_eq!(next["model_id"], "source");
    assert_ne!(next["session_id"], selected["session_id"]);
    assert_eq!(import("source", true), skipped);
    assert_eq!(db.list_sessions().unwrap().len(), 3);
    assert_eq!(db.get_session(id).unwrap(), before);
    assert_eq!(db.load_messages(id).unwrap(), history);
    assert_eq!(db.session_archives().unwrap().get(&id), Some(&true));
}

fn import_profile() -> Lab {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let mut export = current_opencode_export();
    export["messages"] = json!([
        {"id":"msg_a", "type":"user", "text":"private question", "time":{"created":1}},
        {"id":"msg_b", "type":"assistant", "content":[{"type":"text", "text":"private reply"}], "time":{"created":2}}
    ]);
    std::fs::write(
        lab.paths.workspace_root.join("chat.json"),
        export.to_string(),
    )
    .unwrap();
    lab
}

fn reject_import_profile(lab: &Lab) {
    for args in [
        &["import", "chat.json", "--json"][..],
        &["session", "import", "chat.json", "--skip-existing"],
    ] {
        let result = lab.offline(args);
        assert_eq!(result.status.code(), Some(1), "{args:?}");
        assert!(result.stdout.is_empty());
        let diagnostic = String::from_utf8(result.stderr).unwrap();
        assert!(
            diagnostic.contains("Cannot open local session history"),
            "{diagnostic}"
        );
        assert!(
            !diagnostic.contains("private")
                && !diagnostic.contains(&*lab.root.path().to_string_lossy())
        );
        assert!(!lab.root.path().join("state").exists());
    }
}

#[test]
fn guarded_import_refuses_an_unrelated_database_before_migrations_or_logging() {
    let lab = import_profile();
    std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
    let path = database_path(&lab.paths);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE private_data(value TEXT); INSERT INTO private_data VALUES ('private');",
    )
    .unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    reject_import_profile(&lab);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(std::fs::read_dir(&lab.paths.data_dir).unwrap().count(), 1);
}

#[test]
fn native_import_requires_parts_when_a_message_carries_text_or_content() {
    let lab = import_profile();
    let path = lab.paths.workspace_root.join("chat.json");
    for row in [
        json!({"role":"user","text":"private sentence"}),
        json!({"role":"assistant","content":[{"type":"text","text":"private reply"}]}),
        json!({"role":"user","content":null}),
    ] {
        let data = json!({"session":{}, "messages":[{"role":"user","parts":[]},row]});
        std::fs::write(&path, data.to_string()).unwrap();
        for args in [
            &["import", "chat.json"][..],
            &[
                "session",
                "import",
                "chat.json",
                "--skip-existing",
                "--json",
            ],
        ] {
            let output = lab.offline(args);
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty());
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(error.contains("message 2 has text or content but no parts array"));
            assert!(!error.contains("private"));
        }
    }
    for parts in [Value::Null, json!({"text":"private"}), json!("private")] {
        let data = json!({"session":{}, "messages":[{"role":"user","parts":parts}]});
        std::fs::write(&path, data.to_string()).unwrap();
        let output = lab.offline(&["import", "chat.json"]);
        assert_eq!(output.status.code(), Some(1));
        assert!(
            output.stdout.is_empty()
                && !String::from_utf8_lossy(&output.stderr).contains("private")
        );
    }
    assert!(!lab.root.path().join("data").exists());
    assert!(!lab.root.path().join("state").exists());

    let compatible = json!({"session":{}, "messages":[
        {"role":"user","extension":"future"},
        {"role":"assistant","parts":[],"text":"ignored"},
        {"role":"user","parts":[{"type":"text","text":"kept"}],"content":["ignored"]}
    ]});
    std::fs::write(&path, compatible.to_string()).unwrap();
    let output = lab.offline(&["session", "import", "chat.json", "--json"]);
    assert!(output.status.success() && output.stderr.is_empty());
    let receipt = serde_json::from_slice::<Value>(&output.stdout).unwrap();
    assert_eq!(receipt["messages"], 3);
    assert_eq!(receipt["parts"], 1);
    let saved = lab.offline(&["session", "export", receipt["session_id"].as_str().unwrap()]);
    assert!(saved.status.success());
    let export = serde_json::from_slice::<Value>(&saved.stdout).unwrap();
    assert_eq!(export["messages"][0]["parts"], json!([]));
    assert_eq!(export["messages"][1]["parts"], json!([]));
    assert_eq!(export["messages"][2]["parts"][0]["text"], "kept");
    assert!(!export.to_string().contains("ignored"));
}

#[test]
fn malformed_native_imports_keep_data_private_in_both_aliases_and_formats() {
    const PRIVATE: &str = "PrivateTransferSentinel";
    let lab = import_profile();
    let path = lab.paths.workspace_root.join("chat.json");
    for row in [
        json!({"role":PRIVATE}),
        json!({"role":"user","parts":[{"type":format!("{PRIVATE}{}", "x".repeat(65_536))}]}),
        json!({"role":"assistant","parts":[{"type":"step_meta","model_id":"test","input_tokens":PRIVATE}]}),
    ] {
        let payload = json!({"session":{"title":PRIVATE},"messages":[row]});
        std::fs::write(&path, serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
        for args in [
            &["import", "chat.json"][..],
            &["import", "chat.json", "--json"],
            &["session", "import", "chat.json"],
            &[
                "session",
                "import",
                "chat.json",
                "--json",
                "--skip-existing",
            ],
        ] {
            let output = lab.offline(args);
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty());
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(!error.contains(PRIVATE) && error.len() < 160);
            let (line, column) = error
                .trim_end()
                .strip_prefix("error: this file is not a valid TruongCode session export at line ")
                .unwrap()
                .split_once(" column ")
                .unwrap();
            assert!(line.parse::<usize>().unwrap() > 0 && column.parse::<usize>().unwrap() > 0);
        }
    }
    for info in [Value::Null, json!({"title":PRIVATE})] {
        let mixed = json!({"session":{},"info":info,"messages":[]});
        std::fs::write(&path, mixed.to_string()).unwrap();
        let output = lab.offline(&["import", "chat.json"]);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("both session and info") && !error.contains(PRIVATE));
    }
    for root in ["state", "data", "cfg"] {
        assert!(!lab.root.path().join(root).exists());
    }

    let future = json!({
        "session":{"title":"Valid", "future_metadata":PRIVATE}, "future":PRIVATE,
        "messages":[{"role":"user", "future_field":PRIVATE, "parts":[{"type":"text","text":"ok"}]}]
    });
    std::fs::write(&path, future.to_string()).unwrap();
    let output = lab.offline(&["session", "import", "chat.json", "--json"]);
    assert!(output.status.success() && output.stderr.is_empty());
    let result = serde_json::from_slice::<Value>(&output.stdout).unwrap();
    assert!(!result.to_string().contains(PRIVATE));
    assert_eq!(result["parts"], 1);
}

#[test]
fn guarded_import_invalid_input_and_configuration_create_no_implicit_state() {
    let lab = import_profile();
    std::fs::write(lab.paths.workspace_root.join("invalid.json"), "not json").unwrap();
    for args in [
        &["import", "missing.json"][..],
        &["session", "import", "invalid.json", "--json"],
    ] {
        let result = lab.offline(args);
        assert_eq!(result.status.code(), Some(1));
        assert!(!result.stderr.is_empty() && result.stdout.is_empty());
        assert!(!lab.root.path().join("data").exists());
        assert!(!lab.root.path().join("state").exists());
    }
    std::fs::write(&lab.paths.project_config, "broken [").unwrap();
    assert_eq!(lab.offline(&["import", "chat.json"]).status.code(), Some(1));
    assert!(!lab.root.path().join("data").exists());
    assert!(!lab.root.path().join("state").exists());
    let result = lab.offline(&["--log-level", "debug", "session", "import", "missing.json"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(
        std::fs::read_to_string(lab.root.path().join("state/opencode-rs/debug.log"))
            .unwrap()
            .contains("Local CLI diagnostics enabled")
    );
    assert!(!lab.root.path().join("data").exists());
}

#[test]
fn guarded_import_keeps_local_wal_rows_and_skips_only_the_same_conversation() {
    let lab = import_profile();
    let path = database_path(&lab.paths);
    let first = lab.offline(&["session", "import", "chat.json", "--json"]);
    assert!(
        first.status.success() && first.stderr.is_empty(),
        "{first:?}"
    );
    let id = serde_json::from_slice::<Value>(&first.stdout).unwrap()["session_id"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let repo = SqliteRepository::open_existing(&path).unwrap().unwrap();
    assert_eq!(repo.load_messages(id).unwrap().len(), 2);
    let other = seed(&repo, &normalize_path(&lab.paths.workspace_root), None);
    assert!(
        std::fs::metadata(lab.paths.data_dir.join("opencode.db-wal"))
            .unwrap()
            .len()
            > 32
    );
    let before = repo.list_sessions().unwrap();
    let skipped = lab.offline(&["import", "chat.json", "--skip-existing", "--json"]);
    assert!(
        skipped.status.success() && skipped.stderr.is_empty(),
        "{skipped:?}"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&skipped.stdout).unwrap(),
        json!({"skipped":true})
    );
    assert_eq!(repo.list_sessions().unwrap(), before);
    let next = lab.offline(&["import", "chat.json", "--json"]);
    assert!(next.status.success() && next.stderr.is_empty(), "{next:?}");
    assert_ne!(
        serde_json::from_slice::<Value>(&next.stdout).unwrap()["session_id"],
        json!(id)
    );
    assert_eq!(repo.list_sessions().unwrap().len(), 3);
    assert_eq!(repo.load_messages(other).unwrap().len(), 1);
    drop(repo);
    let reopened = SqliteRepository::open_existing(&path).unwrap().unwrap();
    assert_eq!(reopened.list_sessions().unwrap().len(), 3);
    drop(reopened);
    assert_eq!(std::fs::read_dir(&lab.paths.data_dir).unwrap().count(), 1);
    assert!(!lab.root.path().join("state").exists());
}

#[test]
fn guarded_import_preserves_detached_sidecars_and_hardlinked_native_history() {
    for suffix in ["-wal", "-shm", "-journal"] {
        let lab = import_profile();
        std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
        let orphan = lab.paths.data_dir.join(format!("opencode.db{suffix}"));
        std::fs::write(&orphan, b"private orphan").unwrap();
        reject_import_profile(&lab);
        assert_eq!(std::fs::read(&orphan).unwrap(), b"private orphan");
        assert!(!database_path(&lab.paths).exists());
        assert_eq!(std::fs::read_dir(&lab.paths.data_dir).unwrap().count(), 1);
    }

    let lab = import_profile();
    let original = lab.root.path().join("private.db");
    let repo = SqliteRepository::open(&original).unwrap();
    seed(&repo, &normalize_path(&lab.paths.workspace_root), None);
    drop(repo);
    let before = std::fs::read(&original).unwrap();
    std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
    std::fs::hard_link(&original, database_path(&lab.paths)).unwrap();
    reject_import_profile(&lab);
    assert_eq!(std::fs::read(&original).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn guarded_import_refuses_a_redirected_parent_or_native_history_file() {
    use std::os::unix::fs::symlink;
    for parent in [false, true] {
        let lab = import_profile();
        let destination = lab.root.path().join("private");
        let other = destination.join("opencode.db");
        let repo = SqliteRepository::open(&other).unwrap();
        seed(&repo, &normalize_path(&lab.paths.workspace_root), None);
        drop(repo);
        let before = std::fs::read(&other).unwrap();
        if parent {
            std::fs::create_dir_all(lab.paths.data_dir.parent().unwrap()).unwrap();
            symlink(&destination, &lab.paths.data_dir).unwrap();
        } else {
            std::fs::create_dir_all(&lab.paths.data_dir).unwrap();
            symlink(&other, database_path(&lab.paths)).unwrap();
        }
        reject_import_profile(&lab);
        assert_eq!(std::fs::read(&other).unwrap(), before);
        assert_eq!(std::fs::read_dir(&destination).unwrap().count(), 1);
    }
}

#[test]
fn session_new_plan_agent_saves_the_read_only_mode_and_respects_inactive_files() {
    use opencode_core::AgentMode;
    let lab = Lab::new();
    std::fs::write(
        &lab.paths.project_config,
        "default_model = 'claude-sonnet-5-5'\n[agents.plan]\nmodel = 'gpt-6.2-sol'\n",
    )
    .unwrap();
    let path = database_path(&lab.paths);
    let command = ["session", "new", "--agent", "plan", "--json"];
    assert!(!lab
        .offline(&["session", "new", "--agent", "plan", "--mode", "build"])
        .status
        .success());
    let file = lab.paths.project_agent_alias_dir.join("plan.md");
    std::fs::create_dir_all(&lab.paths.project_agent_alias_dir).unwrap();
    std::fs::write(&file, "---\ndisabled: true\n---\n").unwrap();
    assert!(!lab.offline(&command).status.success());
    assert!(!path.exists());
    std::fs::remove_file(&file).unwrap();
    let plain = new_id(lab.offline(&command), true);
    let repo = SqliteRepository::open(&path).unwrap();
    let row = repo.get_session(plain).unwrap().unwrap();
    assert_eq!(row.mode, AgentMode::Plan);
    assert_eq!(row.model_id, "gpt-6.2-sol");
    assert!(repo.get_session_agent(plain).unwrap().is_none());
    std::fs::write(
        &file,
        "---\nmode: primary\nmodel: claude-sonnet-5-5\n---\nprivate custom prompt",
    )
    .unwrap();
    let custom = new_id(lab.offline(&command), true);
    let row = repo.get_session(custom).unwrap().unwrap();
    assert_eq!(row.mode, AgentMode::Plan);
    assert_eq!(row.model_id, "claude-sonnet-5-5");
    assert_eq!(
        repo.get_session_agent(custom).unwrap().as_deref(),
        Some("plan")
    );
    assert!(!lab.paths.auth_file.exists());
}

#[test]
fn explicit_export_and_sanitized_review_leave_closed_history_exactly_as_found() {
    let lab = Lab::new();
    let path = database_path(&lab.paths);
    let repo = SqliteRepository::open(&path).unwrap();
    let owner = normalize_path(&lab.paths.workspace_root);
    let first = seed(&repo, &owner, None);
    let worker = seed(&repo, &owner, Some(first));
    let other = seed(&repo, "other", None);
    repo.set_session_archived(first, true).unwrap();
    let last = seed(&repo, &owner, None);
    drop(repo);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP INDEX idx_sessions_primary_updated;")
        .unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    let check = || {
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read_dir(&lab.paths.data_dir).unwrap().count(), 1);
        assert!(!lab.root.path().join("state").exists());
    };
    check();
    for id in [first, worker, other, last] {
        let result = lab.offline(&["session", "export", "--session", &id.to_string()]);
        assert!(result.status.success(), "{result:?}");
        let body: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(body["session"]["id"], json!(id));
        check();
        let scrubbed = lab.offline(&["export", &id.to_string(), "--sanitize"]);
        assert!(scrubbed.status.success(), "{scrubbed:?}");
        let shape: Value = serde_json::from_slice(&scrubbed.stdout).unwrap();
        assert_eq!(shape["message_count"], 1);
        assert!(!shape.to_string().contains("private"));
        check();
    }
    assert!(lab.offline(&["export"]).status.success());
    check();
    let missing = lab.offline(&["export", &Uuid::new_v4().to_string()]);
    assert!(!missing.status.success() && missing.stdout.is_empty());
    check();
    let wal = path.with_file_name(format!(
        "{}-wal",
        path.file_name().unwrap().to_str().unwrap()
    ));
    std::fs::write(&wal, b"interrupted").unwrap();
    let last = last.to_string();
    for args in [&["export"][..], &["export", &last]] {
        let out = lab.offline(args);
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("private"));
        assert_eq!(std::fs::read(&wal).unwrap(), b"interrupted");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read_dir(&lab.paths.data_dir).unwrap().count(), 2);
    }
}

#[test]
fn session_id_pipes_are_empty_on_absence_and_refuse_ambiguous_output_or_incomplete_queries() {
    let lab = Lab::new();
    for prefix in [&["sessions"][..], &["session", "list"]] {
        let run = |args: &[&str]| lab.offline(&[prefix, &["--ids"], args].concat());
        for flags in [
            &[][..],
            &["--search", "PRIVATE"],
            &["--archived"],
            &["--limit", "0"],
        ] {
            let output = run(flags);
            assert!(
                output.status.success() && output.stdout.is_empty() && output.stderr.is_empty(),
                "{output:?}"
            );
        }
        let short = run(&["--search", "x"]);
        assert_eq!(short.status.code(), Some(1));
        assert!(
            short.stdout.is_empty()
                && String::from_utf8_lossy(&short.stderr).contains("at least 2")
        );
        assert_eq!(run(&["--json"]).status.code(), Some(2));
    }
    for format in ["json", "table", "opencode"] {
        let out = lab.offline(&["session", "list", "--format", format, "--ids"]);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
    }
    for name in ["cfg", "data", "state"] {
        assert!(!lab.root.path().join(name).exists());
    }
}

#[test]
fn session_id_pipes_keep_scope_filters_archive_and_search_order_without_copying_labels() {
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let active = seed(&db, &key, None);
    let second = db
        .create_session(&NewSession::new(&key, "model").with_title("private private"))
        .unwrap()
        .id;
    seed(&db, &key, Some(active));
    let foreign = seed(&db, "PRIVATE_OTHER", None);
    let archived = seed(&db, &key, None);
    db.set_session_archived(archived, true).unwrap();
    let before = db.list_sessions().unwrap();
    for prefix in [&["session", "list"][..], &["sessions"]] {
        let run = |flags: &[&str]| lab.offline(&[prefix, flags].concat());
        for flags in [
            &[][..],
            &["--limit", "1"],
            &["--search", "private"],
            &["--search", "private", "--match-offset", "1", "--limit", "1"],
            &["--search", "private", "--sort", "updated"],
            &["--archived"],
            &["--since", "2020-02-29", "--until", "2020-03-01"],
        ] {
            let reference = run(&[flags, &["--json"]].concat());
            assert!(reference.status.success());
            let rows: Vec<Value> = serde_json::from_slice(&reference.stdout).unwrap();
            let expected: String = rows
                .iter()
                .map(|row| format!("{}\n", row["id"].as_str().unwrap().parse::<Uuid>().unwrap()))
                .collect();
            let ids = run(&[flags, &["--ids"]].concat());
            assert!(ids.status.success(), "{ids:?}");
            assert_eq!(ids.stderr, reference.stderr);
            assert_eq!(ids.stdout, expected.as_bytes());
            assert!(!String::from_utf8_lossy(&ids.stderr)
                .to_lowercase()
                .contains("private"));
        }
    }
    let run = |suffix: &[&str]| lab.offline(&[&["session", "list", "--ids"][..], suffix].concat());
    let response = String::from_utf8(run(&[]).stdout).unwrap();
    assert_eq!(response.lines().count(), 2);
    assert!(response.contains(&active.to_string()) && response.contains(&second.to_string()));
    assert!(!response.contains(&foreign.to_string()));
    assert_eq!(
        run(&["--archived"]).stdout,
        format!("{archived}\n").as_bytes()
    );
    assert_eq!(
        run(&["-n", "1"]).stdout,
        format!("{}\n", response.lines().next().unwrap()).as_bytes()
    );
    let (read, write) = std::io::pipe().unwrap();
    drop(read);
    let closed = lab
        .command(&["session", "list", "--ids"])
        .stdout(write)
        .output()
        .unwrap();
    assert!(
        closed.status.success() && closed.stderr.is_empty(),
        "{closed:?}"
    );
    assert_eq!(db.list_sessions().unwrap(), before);
    assert!(!lab.root.path().join("state").exists());
}

#[test]
fn opencode_transfer_requires_an_explicit_chat_on_a_pipe_before_any_output_or_database_access() {
    let lab = Lab::new();
    let file = lab.paths.workspace_root.join("chosen.json");
    for args in [
        &["session", "export", "--to-opencode"][..],
        &["export", "--to-opencode", "--json", "--sanitize"],
        &[
            "session",
            "export",
            "--to-opencode",
            "--pick",
            "-o",
            "chosen.json",
        ],
    ] {
        let result = lab.offline(args);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8_lossy(&result.stderr).contains("Pass a session ID"));
        assert!(!database_path(&lab.paths).exists() && !file.exists());
    }
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    db.create_session(
        &NewSession::new(normalize_path(&lab.paths.workspace_root), "test")
            .with_title("NEVER_IMPLICIT"),
    )
    .unwrap();
    let denied = lab.offline(&["session", "export", "--to-opencode"]);
    assert!(!denied.status.success() && denied.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&denied.stderr).contains("NEVER_IMPLICIT"));
}

#[test]
fn opencode_independent_sanitized_backups_never_collapse_to_one_chat() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let root = &lab.paths.workspace_root;
    std::fs::create_dir(root.join("other")).unwrap();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let mut ids = std::collections::HashSet::new();
    for payload in ["private question one", "private question two"] {
        let source = db
            .create_session(
                &NewSession::new(normalize_path(root), "source").with_title("private title"),
            )
            .unwrap();
        db.append_message(&Message::text(
            source.id,
            Role::User,
            payload,
            source.created_at,
        ))
        .unwrap();
        let out = lab.offline(&[
            "export",
            &source.id.to_string(),
            "--to-opencode",
            "--sanitize",
        ]);
        assert!(out.status.success(), "{out:?}");
        assert!(!String::from_utf8_lossy(&out.stdout).contains("private"));
        std::fs::write(root.join("source.json"), out.stdout).unwrap();
        // A replay of the same file is also inconclusive. Neither external
        // IDs nor the identical placeholder can establish chat identity.
        for args in [
            &[
                "session",
                "import",
                "source.json",
                "--directory",
                "other",
                "--skip-existing",
                "--json",
            ][..],
            &[
                "import",
                "source.json",
                "--directory",
                "other",
                "--skip-existing",
                "--json",
                "--from-opencode",
            ],
        ] {
            let out = lab.offline(args);
            assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
            let r: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(r["skipped"], false);
            assert!(r["warning"].as_str().unwrap().contains("fully compare"));
            let id = Uuid::parse_str(r["session_id"].as_str().unwrap()).unwrap();
            assert!(ids.insert(id));
            assert_ne!(id, source.id);
            let rows = db.load_messages(id).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].parts, [MessagePart::text("[redacted: text]")]);
        }
        assert_eq!(
            db.load_messages(source.id).unwrap()[0].parts,
            [MessagePart::text(payload)]
        );
        let full = lab.offline(&["export", &source.id.to_string(), "--to-opencode"]);
        assert!(full.status.success(), "{full:?}");
        std::fs::write(root.join("full.json"), full.stdout).unwrap();
        let import_full = || {
            let out = lab.offline(&[
                "session",
                "import",
                "full.json",
                "--directory",
                "other",
                "--skip-existing",
                "--json",
            ]);
            assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
            serde_json::from_slice::<Value>(&out.stdout).unwrap()
        };
        let saved = import_full();
        let copy = Uuid::parse_str(saved["session_id"].as_str().unwrap()).unwrap();
        assert_ne!(copy, source.id);
        assert_eq!(
            db.load_messages(copy).unwrap()[0].parts,
            [MessagePart::text(payload)]
        );
        assert_eq!(import_full(), json!({"skipped":true}));
    }
    assert_eq!(db.list_sessions().unwrap().len(), 8);
}

#[test]
fn opencode_only_complete_redaction_markers_are_inconclusive() {
    let lab = Lab::new();
    std::fs::remove_file(&lab.paths.project_config).unwrap();
    let mut export = current_opencode_export();
    let file = lab.paths.workspace_root.join("input.json");
    for (text, answer, inconclusive) in [
        (
            "[redacted]",
            "[redacted: text, tool_call, tool_result, recording]",
            true,
        ),
        ("[redacted: text]", "actual answer", false),
        ("[redacted: text] was the question", "[redacted]", false),
        ("[redacted: unknown]", "[redacted]", false),
        ("[redacted:text:msg_qa] said yes", "[redacted]", false),
        ("[redacted:text:msg_qa]", "[redacted:text:msg_answer]", true),
    ] {
        export["messages"] = json!([
            {"type":"user","id":"msg_qa","text":text,"time":{"created":1},
             "files":[{"name":"ignored","source":{"type":"uri","uri":"file:///private"}}]},
            {"type":"assistant","id":"msg_answer","agent":"build","model":{"id":"source","providerID":"local"},
             "time":{"created":2,"completed":2},"content":[
                {"type":"text","text":answer},
                {"type":"text","text":"private","hidden":true},
                {"type":"tool","output":"not evidence"}
            ]}
        ]);
        std::fs::write(&file, export.to_string()).unwrap();
        let run = || {
            let out = lab.offline(&[
                "session",
                "import",
                "input.json",
                "--skip-existing",
                "--json",
            ]);
            assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
            serde_json::from_slice::<Value>(&out.stdout).unwrap()
        };
        let first = run();
        assert_eq!(first["skipped"], false);
        assert_eq!(first.get("warning").is_some(), inconclusive);
        let replay = run();
        if inconclusive {
            assert_eq!(replay["skipped"], false);
            assert_ne!(first["session_id"], replay["session_id"]);
            let out = lab.offline(&["import", "input.json", "--skip-existing"]);
            assert!(
                out.status.success()
                    && String::from_utf8_lossy(&out.stderr).contains("fully compare")
            );
        } else {
            assert_eq!(replay, json!({"skipped":true}));
        }
    }
    let defaults = lab.offline(&["import", "input.json", "--json"]);
    assert!(defaults.status.success() && defaults.stderr.is_empty());
    let receipt: Value = serde_json::from_slice(&defaults.stdout).unwrap();
    assert!(receipt.get("warning").is_none() && receipt.get("skipped").is_none());

    // Real evidence may also come from a deliberately included attachment.
    export["messages"][0]["files"] = json!([
        {"mime":"image/png","source":{"type":"inline"},"data":"iVBORw0KGgo="}
    ]);
    std::fs::write(file, export.to_string()).unwrap();
    let media = || {
        let out = lab.offline(&[
            "import",
            "input.json",
            "--from-opencode",
            "--include-media",
            "--skip-existing",
            "--json",
        ]);
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let attached = media();
    assert_eq!(attached["parts"], 3);
    assert!(attached.get("warning").is_none());
    assert_eq!(media(), json!({"skipped":true}));
}

#[test]
fn opencode_transfer_files_round_trip_as_current_text_including_redacted_and_empty_chats() {
    for (sanitize, empty) in [(false, false), (true, false), (true, true), (false, true)] {
        let lab = Lab::new();
        let target = lab.root.path().join("destination");
        std::fs::create_dir(&target).unwrap();
        let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
        let key = normalize_path(&lab.paths.workspace_root);
        let session = db
            .create_session(&NewSession::new(&key, "ORIGINAL_ROUTE").with_title("Original title"))
            .unwrap();
        if !empty {
            for (role, content) in [
                (Role::User, "Visible prompt"),
                (Role::Assistant, "Visible answer"),
            ] {
                db.append_message(&Message::text(
                    session.id,
                    role,
                    content,
                    session.created_at,
                ))
                .unwrap();
            }
        }
        let id = session.id.to_string();
        let out = "private-destination.json";
        let mut args = vec![
            "session",
            "export",
            "-s",
            &id,
            "--to-opencode",
            "-o",
            out,
            "--json",
        ];
        if sanitize {
            args.push("--sanitize");
        }
        let written = lab.offline(&args);
        assert!(
            written.status.success() && written.stderr.is_empty(),
            "{written:?}"
        );
        let bytes = std::fs::read(lab.paths.workspace_root.join(out)).unwrap();
        let count = if empty { 0 } else { 2 };
        assert_eq!(
            serde_json::from_slice::<Value>(&written.stdout).unwrap(),
            json!({"format":"opencode","sanitized":sanitize,"messages":count,"bytes":bytes.len()})
        );
        let repeat = lab.offline(&args);
        assert!(!repeat.status.success() && repeat.stdout.is_empty());
        assert_eq!(
            std::fs::read(lab.paths.workspace_root.join(out)).unwrap(),
            bytes
        );
        let imported = lab.run(&[
            "session",
            "import",
            out,
            "--directory",
            target.to_str().unwrap(),
            "--json",
        ]);
        assert!(imported.status.success(), "{imported:?}");
        let result: Value = serde_json::from_slice(&imported.stdout).unwrap();
        assert_eq!(result["source"], "opencode_text");
        assert_eq!(result["messages"], count);
        let new = db
            .list_sessions()
            .unwrap()
            .into_iter()
            .find(|row| row.id != session.id)
            .unwrap();
        assert_eq!(
            new.workspace_path,
            normalize_path(&canonicalize_workspace(&target).unwrap())
        );
        assert_ne!(new.model_id, "ORIGINAL_ROUTE");
        let messages = db.load_messages(new.id).unwrap();
        assert_eq!(messages.len(), count);
        if !empty {
            for (row, role, original) in [
                (&messages[0], Role::User, "Visible prompt"),
                (&messages[1], Role::Assistant, "Visible answer"),
            ] {
                assert_eq!(row.role, role);
                assert_eq!(
                    row.parts,
                    vec![MessagePart::text(if sanitize {
                        "[redacted: text]"
                    } else {
                        original
                    })]
                );
            }
        }
    }
}

#[test]
fn opencode_transfer_refuses_recordings_but_can_emit_their_public_shape() {
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let session = db
        .create_session(&NewSession::new(
            normalize_path(&lab.paths.workspace_root),
            "test",
        ))
        .unwrap();
    db.append_message(&Message::new(
        session.id,
        Role::User,
        vec![MessagePart::recording(
            "audio/wav",
            "AQ==",
            Some("hidden.wav".into()),
        )],
        42,
    ))
    .unwrap();
    let id = session.id.to_string();
    for args in [
        &["export", &id, "--to-opencode"][..],
        &[
            "export",
            &id,
            "--to-opencode",
            "--include-recordings",
            "-o",
            "clip.json",
        ],
    ] {
        let blocked = lab.offline(args);
        assert!(!blocked.status.success() && blocked.stdout.is_empty());
        assert!(!lab.paths.workspace_root.join("clip.json").exists());
    }
    let ok = lab.offline(&["export", &id, "--to-opencode", "--sanitize"]);
    assert!(ok.status.success(), "{ok:?}");
    let text = String::from_utf8(ok.stdout).unwrap();
    assert!(
        text.contains("[redacted: recording]")
            && !text.contains("AQ==")
            && !text.contains("hidden.wav")
    );
}

#[test]
fn opencode_project_summaries_can_select_one_local_identity_before_counting() {
    use opencode_storage::snapshots::workspace_hash;
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let local_id = workspace_hash(&lab.paths.workspace_root);
    let unmounted = "Q:/Archive/Project with spaces";
    let other_id = workspace_hash(std::path::Path::new(unmounted));
    let first = db.create_session(&NewSession::new(&key, "test")).unwrap();
    let second = seed(&db, unmounted, None);
    seed(&db, unmounted, Some(second));
    let archived = seed(&db, unmounted, None);
    db.set_session_archived(archived, true).unwrap();
    let args = ["session", "list", "--format", "opencode"];
    let read = |flags: &[&str]| {
        let output = lab.offline(&[&args[..], flags].concat());
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        let json = String::from_utf8(output.stdout).unwrap();
        assert!(!json.contains("private prompt"));
        serde_json::from_str::<Vec<Value>>(&json).unwrap()
    };
    let old = read(&[]);
    assert_eq!(old.len(), 1);
    assert!(old[0].get("projectId").is_none());
    let here = read(&["--project", "current"]);
    assert_eq!(
        here,
        vec![json!({
            "id":first.id,"updated":first.updated_at,"created":first.created_at,
            "projectId":local_id,"directory":key,
        })]
    );
    let both = read(&["--project", "all", "-n", "2"]);
    assert_eq!(both.len(), 2);
    assert_eq!(both[0]["id"], json!(second));
    assert_eq!(both[0]["projectId"], other_id);
    assert_eq!(both[0]["directory"], unmounted);
    assert_eq!(both[1], here[0]);
    let recovered = both[0]["projectId"].as_str().unwrap();
    assert_eq!(read(&["--project", recovered]), vec![both[0].clone()]);
    assert_eq!(
        read(&["--project", &local_id.to_ascii_uppercase(), "-n", "1"]),
        here
    );
    assert!(read(&["--project", recovered, "--since", "2999-01-01"]).is_empty());
    assert!(read(&["--project", &"f".repeat(64)]).is_empty());
    let past = read(&["--project", recovered, "--archived"]);
    assert_eq!(past.len(), 1);
    assert_eq!(past[0]["id"], json!(archived));
    assert_eq!(past[0]["projectId"], recovered);
    assert!(read(&["--archived", "--project", "current"]).is_empty());
}

#[test]
fn opencode_project_selection_is_explicit_and_rejected_before_profile_creation() {
    let lab = Lab::new();
    for bad in [
        &["--project", "all"][..],
        &["--format", "json", "--project", "all"],
        &["--format", "opencode", "--project", "private-query"],
        &["--format", "opencode", "--project", "ARCHIVE"],
        &["--format", "opencode", "--project", ""],
        &[
            "--format",
            "opencode",
            "--project",
            "all",
            "--search",
            "private-query",
        ],
    ] {
        let out = lab.offline(&[&["session", "list", "--log-level", "debug"][..], bad].concat());
        assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
        let message = String::from_utf8(out.stderr).unwrap();
        assert!(!message.contains("private-query"));
        assert!(
            message.contains("--project") || message.contains("--search"),
            "{message}"
        );
    }
    let out = lab.offline(&[
        "session",
        "list",
        "--format",
        "opencode",
        "--project",
        "all",
    ]);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, b"[]\n");
    for name in ["cfg", "state", "data"] {
        assert!(!lab.root.path().join(name).exists(), "{name}");
    }
}
