//! Real CLI boundaries. No profiles, services, or keys outside the fixture.
use opencode_core::{Message, Role};
use opencode_storage::repository::SqliteRepository;
use opencode_tui::runtime::canonicalize_workspace;
use serde_json::{json, Value};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use uuid::Uuid;

struct Home {
    _dir: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    data: PathBuf,
}
impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = canonicalize_workspace(dir.path()).unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        Self::project(&project);
        let data = root.join("data").join("opencode-rs");
        Self {
            _dir: dir,
            root,
            project,
            data,
        }
    }

    fn project(folder: &Path) {
        fs::write(
            folder.join("opencode.toml"),
            "default_model = \"claude-sonnet-5-5\"\n",
        )
        .unwrap();
    }

    fn command(&self, raw: Option<&OsStr>, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_opencode-rs"));
        cmd.current_dir(&self.project)
            .args(args)
            .env("HOME", &self.root)
            .env("USERPROFILE", &self.root)
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_CONFIG_HOME", self.root.join("cfg"))
            .env("APPDATA", self.root.join("cfg"))
            .env("LOCALAPPDATA", self.root.join("data"))
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env_remove("OPENCODE_RS_MODELS")
            .env_remove("OPENCODE_RS_DB")
            .env_remove("OPENCODE_RS_LOG")
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .env("OPENCODE_DB", self.root.join("third-party.db"));
        if let Some(value) = raw {
            cmd.env("OPENCODE_RS_DB", value);
        }
        cmd
    }

    fn run(&self, name: &str, args: &[&str]) -> Output {
        let path = format!("history/{name}.db");
        self.command((!name.is_empty()).then_some(path.as_ref()), args)
            .output()
            .unwrap()
    }

    fn json(&self, name: &str, args: &[&str]) -> Value {
        json_output(self.run(name, args))
    }
}

fn json_output(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn debug_paths_selects_only_a_managed_local_history_and_keeps_observation_read_only() {
    let env = Home::new();
    let ordinary = env.json("", &["debug", "paths", "--json"]);
    assert_eq!(ordinary["db"], json!(env.data.join("opencode.db")));
    let db = env.data.join("history").join("review.db");
    let selected = env.json("review", &["debug", "paths", "--json"]);
    let mut expected = ordinary;
    expected["db"] = json!(db);
    assert_eq!(selected, expected);
    let cli = ["debug", "paths", "db", "--json"];
    let mixed = env.data.join("history/review.db");
    for value in [
        OsStr::new("./history/./review.db"),
        mixed.as_os_str(),
        db.as_os_str(),
    ] {
        let output = env.command(Some(value), &cli).output().unwrap();
        assert_eq!(json_output(output), json!({"db":db}));
    }
    let text = env.run("review", &["debug", "paths", "db"]);
    assert!(text.status.success());
    assert_eq!(
        Path::new(String::from_utf8(text.stdout).unwrap().trim()),
        db
    );
    assert_eq!(
        env.json("review", &["session", "list", "--json"]),
        json!([])
    );
    assert_eq!(env.json("review", &["stats", "--json"])["sessions"], 0);
    let report = env.json("review", &["doctor", "--json"]);
    assert_eq!(report["paths"]["database"], json!(db));
    assert_eq!(report["paths"]["database_exists"], false);
    assert_eq!(report["counts"]["sessions"], 0);
    assert!(!env.data.join("history").exists());
    assert!(!env.data.join("opencode.db").exists());
    assert!(!env.root.join("third-party.db").exists());
}

#[test]
fn offline_session_commands_doctor_stats_and_export_all_read_the_same_named_history() {
    let env = Home::new();
    let first = env.json("alpha", &["session", "new", "--title", "Alpha", "--json"]);
    let id = first["session_id"].as_str().unwrap();
    let db = env.data.join("history").join("alpha.db");
    let repo = SqliteRepository::open_existing(&db).unwrap().unwrap();
    let identity = Uuid::parse_str(id).unwrap();
    repo.append_message(&Message::text(
        identity,
        Role::User,
        "alpha-private-message",
        opencode_core::now_millis(),
    ))
    .unwrap();
    let rename = ["session", "rename", id, "--title", "Renamed", "--json"];
    let listing = ["session", "list", "--json"];
    assert_eq!(
        env.json("alpha", &rename),
        json!({"session_id":id,"renamed":true})
    );
    assert_eq!(env.json("alpha", &listing)[0]["title"], "Renamed");
    for other in ["", "beta"] {
        assert_eq!(env.json(other, &listing), json!([]));
        for args in [&rename[..], &["export", id]] {
            let output = env.run(other, args);
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            assert!(!String::from_utf8_lossy(&output.stderr).contains("alpha-private-message"));
        }
    }
    assert!(!env.data.join("history").join("beta.db").exists());
    assert!(!env.data.join("opencode.db").exists());
    let report = env.json("alpha", &["doctor", "--json"]);
    assert_eq!(report["counts"]["sessions"], 1);
    assert_eq!(report["paths"]["database_exists"], true);
    assert_eq!(env.json("alpha", &["stats", "--json"])["sessions"], 1);
    let exported = env.json("alpha", &["export", id]);
    assert!(exported.to_string().contains("alpha-private-message"));
    drop(repo);
    let second = env.root.join("other-project");
    fs::create_dir(&second).unwrap();
    Home::project(&second);
    let candidates = env
        .command(Some(db.as_os_str()), &listing)
        .current_dir(&second)
        .output()
        .unwrap();
    assert_eq!(json_output(candidates), json!([]));
    let _ = env.json("beta", &["session", "new", "--title", "Beta", "--json"]);
    let _ = env.json("", &["session", "new", "--title", "Default", "--json"]);
    for (scope, title) in [("alpha", "Renamed"), ("beta", "Beta"), ("", "Default")] {
        let rows = env.json(scope, &listing);
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["title"], title);
    }
    assert!(!env.root.join("third-party.db").exists());
}

#[test]
fn invalid_private_selectors_never_print_the_raw_input_or_fall_back_to_default() {
    let env = Home::new();
    for value in [
        "",
        "../do-not-echo.db",
        "history/../do-not-echo.db",
        "history/CON.db",
        "file:do-not-echo",
        ":memory:",
    ] {
        for args in [&["debug", "paths", "db"][..], &["session", "new", "--json"]] {
            let output = env.command(Some(value.as_ref()), args).output().unwrap();
            assert!(
                !output.status.success() && output.stdout.is_empty(),
                "{output:?}"
            );
            let detail = String::from_utf8_lossy(&output.stderr);
            assert!(!detail.contains("do-not-echo"));
            assert!(detail.contains("OPENCODE_RS_DB"), "{detail}");
        }
    }
    assert!(!env.data.join("opencode.db").exists());
    assert!(!env.data.join("history").exists());
    assert!(!env.root.join("do-not-echo.db").exists());
}

#[test]
fn importing_a_copy_requires_consent_in_each_history_and_skips_only_its_own_duplicate() {
    let env = Home::new();
    let original = env.json(
        "alpha",
        &["session", "new", "--title", "Shared explicitly", "--json"],
    );
    let id = original["session_id"].as_str().unwrap();
    let db = env.data.join("history").join("alpha.db");
    let seed = SqliteRepository::open_history(&db).unwrap();
    seed.append_message(&Message::text(
        Uuid::parse_str(id).unwrap(),
        Role::User,
        "shared by export",
        opencode_core::now_millis(),
    ))
    .unwrap();
    drop(seed);
    let export = env.json("alpha", &["export", id]);
    fs::write(env.project.join("saved.json"), export.to_string()).unwrap();
    let mut identities = std::collections::HashSet::from([id.to_owned()]);
    for name in ["", "beta"] {
        let sessions = ["session", "list", "--json"];
        assert_eq!(env.json(name, &sessions), json!([]));
        let copy = env.json(name, &["import", "saved.json", "--skip-existing", "--json"]);
        assert_eq!(copy["skipped"], false);
        let fresh = copy["session_id"].as_str().unwrap();
        assert!(identities.insert(fresh.to_owned()));
        assert_eq!(
            env.json(
                name,
                &[
                    "session",
                    "import",
                    "saved.json",
                    "--skip-existing",
                    "--json"
                ]
            ),
            json!({"skipped":true})
        );
        assert_eq!(env.json(name, &sessions).as_array().unwrap().len(), 1);
        let imported = env.json(name, &["export", fresh]);
        assert_eq!(
            imported["messages"][0]["parts"],
            export["messages"][0]["parts"]
        );
        assert!(!env.run("alpha", &["export", fresh]).status.success());
    }
    assert_eq!(env.json("alpha", &["export", id]), export);
}

#[tokio::test]
async fn real_cli_undo_and_redo_cannot_follow_another_history_into_the_same_workspace() {
    use opencode_core::snapshot::SnapshotManager;
    use opencode_storage::snapshots::GitSnapshotManager;
    let env = Home::new();
    let file = env.project.join("note.txt");
    fs::write(&file, b"before\n").unwrap();
    let created = env.json(
        "review",
        &["session", "new", "--title", "Private", "--json"],
    );
    let id = created["session_id"].as_str().unwrap();
    let db = env.data.join("history").join("review.db");
    let manager = GitSnapshotManager::new(env.project.clone(), env.root.join("state"), db).unwrap();
    let private_git = manager.git_dir().to_owned();
    let capture = manager
        .snapshot(
            Uuid::parse_str(id).unwrap(),
            Uuid::new_v4(),
            &[PathBuf::from("note.txt")],
        )
        .await
        .unwrap();
    assert!(private_git.is_dir());
    assert!(!env.project.join(".git").exists());
    fs::write(&file, b"after\n").unwrap();
    for scope in ["", "alternate"] {
        let _ = env.json(scope, &["session", "new", "--json"]);
    }
    for (action, before, after) in [
        ("undo", "after\n", "before\n"),
        ("redo", "before\n", "after\n"),
    ] {
        let args = [action, "--session", id, "--json"];
        for scope in ["", "alternate"] {
            let result = env.run(scope, &args);
            assert!(
                !result.status.success() && result.stdout.is_empty(),
                "{result:?}"
            );
            let detail = String::from_utf8_lossy(&result.stderr);
            assert!(!detail.contains("note.txt") && !detail.contains(&capture.id.to_string()));
            assert_eq!(fs::read_to_string(&file).unwrap(), before);
        }
        let result = env.json("review", &args);
        assert!(result.to_string().contains(id));
        assert_eq!(fs::read_to_string(&file).unwrap(), after);
    }
    assert!(!env.project.join(".git").exists());
    assert!(private_git.is_dir());
}
