//! Test real lineage commands without credentials, transcript output or a provider.
use opencode_core::{normalize_path, now_millis, Message, MessagePart, Role};
use opencode_integrations::config::ConfigPaths;
use opencode_storage::repository::{NewSession, SqliteRepository};
use opencode_tui::runtime::{canonicalize_workspace, database_path};
use serde_json::{json, Value};
use std::process::{Command, Output};
use tempfile::TempDir;
use uuid::Uuid;

struct Lab {
    root: TempDir,
    paths: ConfigPaths,
}

impl Lab {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("project");
        std::fs::create_dir(&directory).unwrap();
        let paths = ConfigPaths::from_roots(
            root.path().join("cfg"),
            root.path().join("data"),
            canonicalize_workspace(&directory).unwrap(),
        );
        Self { root, paths }
    }

    fn run(&self, args: &[&str]) -> Output {
        let root = self.root.path();
        Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .args(args)
            .current_dir(&self.paths.workspace_root)
            .env("XDG_CONFIG_HOME", root.join("cfg"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("APPDATA", root.join("cfg"))
            .env("LOCALAPPDATA", root.join("data"))
            .output()
            .unwrap()
    }

    fn output(&self, args: &[&str]) -> String {
        let result = self.run(args);
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
        String::from_utf8(result.stdout).unwrap()
    }

    fn lineage(&self, id: Uuid) -> Value {
        let data = self.output(&["session", "lineage", &id.to_string(), "--json"]);
        assert!(!data.contains("private") && !data.contains("project"));
        serde_json::from_str(&data).unwrap()
    }
}

#[test]
fn lineage_is_workspace_only_metadata_and_never_loads_project_configuration() {
    let lab = Lab::new();
    std::fs::write(&lab.paths.project_config, "malformed [").unwrap();
    let path = database_path(&lab.paths);
    let missing = Uuid::new_v4();
    let result = lab.run(&["session", "lineage", &missing.to_string(), "--json"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stdout.is_empty());
    assert!(!lab
        .run(&["session", "lineage", "invalid-uuid"])
        .status
        .success());
    assert!(!path.exists());
    let db = SqliteRepository::open(&path).unwrap();
    let workspace = normalize_path(&lab.paths.workspace_root);
    let src = db
        .create_session(&NewSession::new(&workspace, "private model").with_title("private title"))
        .unwrap();
    let first = Message::new(
        src.id,
        Role::User,
        vec![MessagePart::text("private text")],
        now_millis(),
    );
    db.append_message(&first).unwrap();
    let src = db.get_session(src.id).unwrap().unwrap();
    let child = db
        .create_session(&NewSession::new(&workspace, "private").with_parent_id(src.id))
        .unwrap();
    let foreign = db
        .create_session(&NewSession::new("/private elsewhere", "private"))
        .unwrap();
    let copy = db
        .fork_session_copy(&src, "private copy", None, false)
        .unwrap();
    let id = copy.session.id;
    let (review, _) = db.review_fork(&copy.session, None).unwrap();
    let leaf = db
        .fork_session_copy_before(&review, Some(copy.message_ids[0]), "private partial")
        .unwrap()
        .0
        .session;
    db.set_session_archived(id, true).unwrap();
    let before = db.list_sessions().unwrap();
    let links = lab.lineage(id);
    assert_eq!(
        links,
        json!({
            "session_id":id,
            "origin":{"session_id":src.id,"boundary":{"type":"through","message_id":first.id},"copied_messages":1},
            "forks":[{"session_id":leaf.id,"boundary":{"type":"before","message_id":copy.message_ids[0]},"copied_messages":0}]
        })
    );
    let text = lab.output(&["session", "lineage", &id.to_string()]);
    for expected in [
        format!("Forked from {}", src.id),
        format!("through {}", first.id),
        format!("Fork {}", leaf.id),
        format!("before {}", copy.message_ids[0]),
        "0 messages copied".into(),
    ] {
        assert!(text.contains(&expected), "{text}");
    }
    assert!(!text.contains("private") && !text.contains(&workspace));
    for other in [child.id, foreign.id, missing] {
        let result = lab.run(&["session", "lineage", &other.to_string(), "--json"]);
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        let message = String::from_utf8(result.stderr).unwrap();
        assert!(message.contains("top-level session"));
        assert!(!message.contains("private") && !message.contains(&src.id.to_string()));
    }
    assert_eq!(db.list_sessions().unwrap(), before);
    db.move_session_to_workspace(id, "/other").unwrap();
    for root in [src.id, leaf.id] {
        assert_eq!(
            lab.lineage(root),
            json!({"session_id":root,"origin":null,"forks":[]})
        );
        let text = lab.output(&["session", "lineage", &root.to_string()]);
        assert!(text.contains("No recorded fork source") && text.contains("No direct forks"));
        assert!(!text.contains(&id.to_string()) && !text.contains(&first.id.to_string()));
    }
}

#[test]
fn imported_exports_cannot_claim_an_existing_fork_relationship() {
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let workspace = normalize_path(&lab.paths.workspace_root);
    let src = db
        .create_session(&NewSession::new(&workspace, "test"))
        .unwrap();
    let message = Message::new(
        src.id,
        Role::User,
        vec![MessagePart::text("hello")],
        now_millis(),
    );
    db.append_message(&message).unwrap();
    let fork = db
        .fork_session_from_message(src.id, message.id, "branch")
        .unwrap()
        .session;
    let raw = lab.output(&["session", "export", &fork.id.to_string()]);
    assert!(!raw.contains(&src.id.to_string()) && !raw.contains(&message.id.to_string()));
    let mut data: Value = serde_json::from_str(&raw).unwrap();
    data["session"]["fork_session_id"] = json!(src.id);
    data["session"]["fork_boundary"] = json!({"type":"through","message_id":message.id});
    data["origin"] = lab.lineage(fork.id)["origin"].clone();
    std::fs::write(lab.paths.workspace_root.join("fork.json"), data.to_string()).unwrap();
    let result = lab.output(&["session", "import", "fork.json", "--json"]);
    let imported: Value = serde_json::from_str(&result).unwrap();
    let id = Uuid::parse_str(imported["session_id"].as_str().unwrap()).unwrap();
    assert_ne!(id, fork.id);
    assert_eq!(
        lab.lineage(id),
        json!({"session_id":id,"origin":null,"forks":[]})
    );
    assert_eq!(lab.lineage(src.id)["forks"].as_array().unwrap().len(), 1);
}

#[test]
fn lineage_appears_in_help_and_generated_shell_completions() {
    let lab = Lab::new();
    assert!(lab.output(&["session", "--help"]).contains("lineage"));
    let help = lab.output(&["session", "lineage", "--help"]);
    assert!(help.contains("<UUID>") && help.contains("--json"));
    assert!(help.contains("<UUID|ses_NAME>") && help.contains("session names"));
    assert!(help.contains("session lineage <UUID> --json"));
    assert!(help.contains("session lineage ses_review"));
    for shell in ["bash", "zsh", "fish", "powershell", "sh"] {
        assert!(
            lab.output(&["--completions", shell])
                .contains("/session/lineage/"),
            "{shell}"
        );
    }
    assert!(!database_path(&lab.paths).exists());
}
