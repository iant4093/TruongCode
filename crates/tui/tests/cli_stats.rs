//! Exercise the real CLI with private SQLite data and no model configuration.
use std::process::{Command, Output};

use opencode_core::{normalize_path, now_millis, Message, MessagePart, Role};
use opencode_integrations::config::ConfigPaths;
use opencode_storage::repository::{NewSession, SqliteRepository};
use opencode_tui::runtime::{canonicalize_workspace, database_path};
use serde_json::{json, Value};
use tempfile::TempDir;

struct Lab {
    root: TempDir,
    paths: ConfigPaths,
}

impl Lab {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let workspace = root.path().join("project");
        std::fs::create_dir_all(&workspace).unwrap();
        let paths = ConfigPaths::from_roots(
            root.path().join("cfg"),
            root.path().join("data"),
            canonicalize_workspace(&workspace).unwrap(),
        );
        // A stats request must not attempt project configuration or auth.
        std::fs::write(&paths.project_config, "malformed TOML [").unwrap();
        Self { root, paths }
    }

    fn run(&self, args: &[&str]) -> Output {
        let root = self.root.path();
        Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .current_dir(&self.paths.workspace_root)
            .arg("stats")
            .args(args)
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

    fn json(&self, args: &[&str]) -> Value {
        let output = self.run(&[args, &["--json"]].concat());
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn seed(&self) {
        let repo = SqliteRepository::open(database_path(&self.paths)).unwrap();
        let key = normalize_path(&self.paths.workspace_root);
        let top = repo
            .create_session(&NewSession::new(&key, "base").with_title("private-title"))
            .unwrap();
        let sub = repo
            .create_session(&NewSession::new(&key, "other").with_parent_id(top.id))
            .unwrap();
        let foreign = repo
            .create_session(&NewSession::new("another-project", "other"))
            .unwrap();
        let now = now_millis();
        repo.append_message(&Message::new(
            top.id,
            Role::User,
            vec![
                MessagePart::text("private-prompt"),
                MessagePart::document(
                    "application/pdf",
                    "private-attachment",
                    Some("private-filename".into()),
                ),
            ],
            now,
        ))
        .unwrap();
        for (id, model, tool, time) in [
            (top.id, "base", "read", now),
            (top.id, "base", "read", now),
            (sub.id, "other", "grep", now),
            (foreign.id, "third", "list", now),
            (top.id, "historic", "bash", 946_684_800_000),
            (top.id, "before", "edit", 946_684_799_999),
            (top.id, "after", "write", 978_307_200_000),
        ] {
            repo.append_message(&Message::new(
                id,
                Role::Assistant,
                vec![
                    MessagePart::text("private-reply"),
                    MessagePart::tool_call(
                        "private-id",
                        tool,
                        json!({"command":"private-argument"}),
                    ),
                    MessagePart::step_meta(model, u32::MAX, 30, 20, 4, 0.125),
                ],
                time,
            ))
            .unwrap();
            repo.append_message(&Message::new(
                id,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "private-id",
                    tool,
                    "private-result",
                    false,
                    false,
                )],
                time,
            ))
            .unwrap();
        }
    }
}

#[test]
fn stats_scope_includes_worker_usage_without_any_transcript_or_arguments() {
    let lab = Lab::new();
    lab.seed();
    let stats = lab.json(&["--days", "2"]);
    assert_eq!(stats["sessions"], 1);
    assert_eq!(stats["subagents"], 1);
    assert_eq!(stats["active_days"], 1);
    assert_eq!(stats["user_messages"], 1);
    assert_eq!(stats["assistant_messages"], 3);
    assert_eq!(
        stats["usage"],
        json!({
            "steps":3,"input_tokens":3*u64::from(u32::MAX),"output_tokens":90,
            "cache_read_tokens":60,"cache_write_tokens":12,"cost_usd":0.375
        })
    );
    assert_eq!(stats["tool_calls"], 3);
    assert_eq!(
        stats["tools"],
        json!([{"name":"read","calls":2},{"name":"grep","calls":1}])
    );
    assert_eq!(
        stats["tool_outcomes"],
        json!({
            "totals": {"succeeded":3,"failed":0,"unfinished":0},
            "by_tool": {
                "read": {"succeeded":2,"failed":0,"unfinished":0},
                "grep": {"succeeded":1,"failed":0,"unfinished":0},
            }
        })
    );
    assert_eq!(stats["models"][0]["model_id"], "base");
    assert_eq!(stats["models"][0]["input_tokens"], 2 * u64::from(u32::MAX));
    assert_eq!(stats["models"][1]["model_id"], "other");
    assert!(!stats.to_string().contains("private-"));
    assert!(!stats.to_string().contains("another-project"));
    assert_eq!(
        lab.json(&["--project", ".", "--year", "2000"]),
        lab.json(&["--year", "2000"])
    );
    let another = lab.paths.workspace_root.join("another project");
    std::fs::create_dir(&another).unwrap();
    let other = lab.json(&["--project", "another project", "--days", "2"]);
    assert_eq!(other["scope"], "selected workspace");
    assert_eq!(other["usage"]["steps"], 0);
    assert!(!other.to_string().contains("another project"));
    let all = lab.json(&["--all-projects", "--days", "2"]);
    assert_eq!(all["sessions"], 2);
    assert_eq!(all["usage"]["steps"], 4);
    assert_eq!(lab.json(&["--all"])["usage"]["steps"], 6);
}

#[test]
fn stats_utc_year_boundaries_and_text_detail_limits_are_deterministic() {
    let lab = Lab::new();
    lab.seed();
    let stats = lab.json(&["--year", "2000"]);
    assert_eq!(stats["from_ms"], 946_684_800_000_i64);
    assert_eq!(stats["to_ms_exclusive"], 978_307_200_000_i64);
    assert_eq!(stats["usage"]["steps"], 1);
    assert_eq!(stats["models"][0]["model_id"], "historic");
    let output = lab.run(&["--full", "--days", "2", "--limit", "1"]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Recorded cost · $0.375000"));
    assert!(text.contains("Models · showing 1 of 2"));
    assert!(text.contains("Tools · showing 1 of 2"));
    assert!(text.contains("read · 2"));
    assert!(!text.contains("grep"));
    assert!(!text.contains("private-"));
}

#[test]
fn stats_completed_outcomes_stay_with_the_call_year_even_for_delayed_batches() {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let session = repo
        .create_session(&NewSession::new(
            normalize_path(&lab.paths.workspace_root),
            "base",
        ))
        .unwrap();
    let cutoff = 978_307_200_000;
    let calls = ["private-a", "private-b", "private-c"]
        .into_iter()
        .map(|id| MessagePart::tool_call(id, "read", json!({"path":"private-file"})))
        .collect();
    repo.append_message(&Message::new(
        session.id,
        Role::Assistant,
        calls,
        cutoff - 1,
    ))
    .unwrap();
    repo.append_message(&Message::new(
        session.id,
        Role::Tool,
        vec![
            MessagePart::tool_result("private-b", "read", "private-error", true, false),
            MessagePart::tool_result("private-a", "read", "private-success", false, false),
        ],
        cutoff,
    ))
    .unwrap();
    let report = lab.json(&["--year", "2000"]);
    let counts = json!({"succeeded":1,"failed":1,"unfinished":1});
    assert_eq!(report["tool_calls"], 3);
    assert_eq!(report["tools"], json!([{"name":"read","calls":3}]));
    assert_eq!(report["tool_outcomes"]["totals"], counts);
    assert_eq!(report["tool_outcomes"]["by_tool"]["read"], counts);
    assert!(!report.to_string().contains("private-"));
    let output = lab.run(&["--tools", "--year", "2000"]);
    assert!(output.status.success() && output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("read · 3 · 1 succeeded · 1 failed · 1 unfinished · 50.0% success"));
    assert!(!text.contains("private-"));
    let next = lab.json(&["--year", "2001"]);
    assert_eq!(next["tool_calls"], 0);
    assert_eq!(
        next["tool_outcomes"],
        json!({
            "totals":{"succeeded":0,"failed":0,"unfinished":0}, "by_tool":{}
        })
    );
}

#[test]
fn stats_calendar_groups_replies_but_counts_only_primary_prompts_across_projects() {
    const START: i64 = 946_684_800_000; // Jan 1, 2000 UTC
    const END: i64 = 978_307_200_000;
    const DAY: i64 = 86_400_000;
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let workspace = normalize_path(&lab.paths.workspace_root);
    let other = lab.paths.workspace_root.join("elsewhere");
    std::fs::create_dir(&other).unwrap();
    let main = db
        .create_session(&NewSession::new(&workspace, "base"))
        .unwrap();
    let worker = db
        .create_session(&NewSession::new(&workspace, "base").with_parent_id(main.id))
        .unwrap();
    let foreign = db
        .create_session(&NewSession::new(normalize_path(&other), "base"))
        .unwrap();
    for (id, role, time) in [
        (main.id, Role::Assistant, START - 1),
        (main.id, Role::User, START),
        (worker.id, Role::User, START),
        (main.id, Role::Assistant, START + DAY),
        (worker.id, Role::Assistant, START + 2 * DAY - 1),
        (worker.id, Role::Assistant, START + 2 * DAY),
        (foreign.id, Role::User, START + 2 * DAY),
        (foreign.id, Role::Assistant, START + 2 * DAY),
        (foreign.id, Role::Assistant, START + 3 * DAY),
        (main.id, Role::Assistant, START + 4 * DAY),
        (main.id, Role::Assistant, END - 1),
        (main.id, Role::Assistant, END),
    ] {
        db.append_message(&Message::text(id, role, "private", time))
            .unwrap();
    }
    let original = db.get_session(main.id).unwrap().unwrap();
    db.fork_session_copy(&original, "private fork", None, false)
        .unwrap();
    let local = lab.json(&["--year", "2000"]);
    assert_eq!(local["user_messages"], 2);
    assert_eq!(local["primary_prompts"], 1);
    assert_eq!(local["active_days"], 5);
    assert_eq!(local["reply_days"], 4);
    assert_eq!(local["best_streak"], 2);
    assert_eq!(
        local["activity"],
        json!([
            {"date":"2000-01-02","replies":2},
            {"date":"2000-01-03","replies":1},
            {"date":"2000-01-05","replies":1},
            {"date":"2000-12-31","replies":1}
        ])
    );
    let selected = lab.json(&["--project", "elsewhere", "--year", "2000"]);
    assert_eq!(selected["primary_prompts"], 1);
    assert_eq!(selected["reply_days"], 2);
    assert_eq!(selected["best_streak"], 2);
    let all = lab.json(&["--year", "2000", "--all-projects"]);
    assert_eq!(all["user_messages"], 3);
    assert_eq!(all["primary_prompts"], 2);
    assert_eq!(all["active_days"], 6);
    assert_eq!(all["reply_days"], 5);
    assert_eq!(all["best_streak"], 4);
    assert_eq!(all["activity"][1], json!({"date":"2000-01-03","replies":2}));
    assert!(!all.to_string().contains("private") && !all.to_string().contains("elsewhere"));
    let output = lab.run(&["--year", "2000"]);
    assert!(output.status.success() && output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Active days 5"));
    assert!(text.contains("Primary prompts 1 · Reply days 4 · Best streak 2 days"));
    assert!(text.contains("Replies by day") && text.contains("Jan") && text.contains("Dec"));
    assert!(text.contains("Sun █") && text.contains("Mon  ▒"), "{text}");
    assert!(!text.contains("private") && !text.contains("elsewhere"));
}

#[test]
fn cost_orders_by_recorded_spend_before_text_limits_without_losing_json_rows() {
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let session = db
        .create_session(&NewSession::new(
            normalize_path(&lab.paths.workspace_root),
            "base",
        ))
        .unwrap();
    for (model, cost) in [
        ("common", 0.5),
        ("common", 0.5),
        ("rare", 7.0),
        ("another", 1.0),
    ] {
        db.append_message(&Message::new(
            session.id,
            Role::Assistant,
            vec![MessagePart::step_meta(model, 2, 3, 0, 0, cost)],
            946_684_800_000,
        ))
        .unwrap();
    }
    let ordinary = lab.json(&["--all"]);
    assert_eq!(ordinary["models"][0]["model_id"], "common");
    let ranked = lab.json(&["--all", "--cost", "--limit", "1"]);
    assert_eq!(ranked["models"].as_array().unwrap().len(), 3);
    assert_eq!(ranked["models"][0]["model_id"], "rare");
    assert_eq!(ranked["models"][1]["model_id"], "common");
    assert_eq!(ranked["models"][2]["model_id"], "another");
    assert_eq!(ranked["usage"], ordinary["usage"]);
    let output = lab.run(&["--all", "--cost", "--limit", "1"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Recorded cost · $9.000000") && text.contains("Models · showing 1 of 3"));
    assert!(text
        .lines()
        .any(|line| line.starts_with("  rare ·") && line.ends_with("$7.000000")));
    assert!(
        !text.contains("common") && !text.contains("another") && !text.contains("Replies by day")
    );
}

#[test]
fn stats_missing_database_stays_missing_and_bad_ranges_fail_cleanly() {
    let lab = Lab::new();
    assert_eq!(lab.json(&[])["sessions"], 0);
    let empty = lab.json(&["--all-projects", "--all"]);
    assert_eq!(empty["primary_prompts"], 0);
    assert_eq!(empty["reply_days"], 0);
    assert_eq!(empty["best_streak"], 0);
    assert_eq!(empty["activity"], json!([]));
    assert!(String::from_utf8(lab.run(&["--all"]).stdout)
        .unwrap()
        .contains("No replies recorded."));
    for args in [
        &["--all", "--days", "3"][..],
        &["--days", "0"],
        &["--project", ".", "--all-projects"],
        &["--project", "missing-directory"],
        &["--year", "2000", "--all"],
        &["--limit", "0"],
    ] {
        let result = lab.run(args);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
    }
    assert!(!database_path(&lab.paths).exists());
}

#[test]
fn stats_copies_never_repeat_original_activity_and_real_new_steps_still_count() {
    let lab = Lab::new();
    lab.seed();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let workspace = normalize_path(&lab.paths.workspace_root);
    let before = lab.json(&["--year", "2000"]);
    let source = db
        .list_sessions_for_workspace(&workspace, None)
        .unwrap()
        .into_iter()
        .find(|s| s.parent_id.is_none())
        .unwrap();
    let fork = db
        .fork_session_copy(&source, "private-fork", None, false)
        .unwrap();
    assert_eq!(lab.json(&["--year", "2000"]), before);
    let mut fresh = db
        .load_messages(fork.session.id)
        .unwrap()
        .into_iter()
        .find(|m| m.role == Role::Assistant && m.created_at == 946_684_800_000)
        .unwrap();
    fresh.id = uuid::Uuid::new_v4();
    db.append_message(&fresh).unwrap();
    let after = lab.json(&["--year", "2000"]);
    assert_eq!(after["sessions"], 2);
    assert_eq!(after["usage"]["steps"], 2);
    assert_eq!(after["usage"]["cost_usd"], 0.25);
    assert_eq!(after["tool_calls"], 2);
    assert_eq!(after["active_days"], 1);
    let text = lab.run(&["--year", "2000", "--full"]);
    assert!(text.status.success());
    let output = String::from_utf8(text.stdout).unwrap();
    assert!(output.contains("Recorded cost · $0.250000"));
    assert!(!output.contains("private") && !output.contains(&fork.session.id.to_string()));
}
