//! Exercise the real CLI with private SQLite data and no model configuration.
use std::process::{Command, Output};

use opencode_core::{normalize_path, now_millis, Message, MessagePart, Role};
use opencode_integrations::config::ConfigPaths;
use opencode_storage::repository::{NewSession, SqliteRepository};
use opencode_tui::runtime::{canonicalize_workspace, database_path};
use serde_json::{json, Value};
use tempfile::TempDir;

#[cfg(unix)]
#[path = "cli_stats/calendar.rs"]
mod calendar;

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
        self.run_in(args, None)
    }

    fn run_in(&self, args: &[&str], zone: Option<&str>) -> Output {
        self.command(args, zone).output().unwrap()
    }

    fn command(&self, args: &[&str], zone: Option<&str>) -> Command {
        let root = self.root.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_opencode-rs"));
        if let Some(zone) = zone {
            // Never change the parent process's timezone or another test's.
            command.env("TZ", zone);
        }
        command
            .current_dir(&self.paths.workspace_root)
            .arg("stats")
            .args(args)
            .env("XDG_CONFIG_HOME", root.join("cfg"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("APPDATA", root.join("cfg"))
            .env("LOCALAPPDATA", root.join("data"));
        command
    }

    fn json(&self, args: &[&str]) -> Value {
        self.json_in(args, None)
    }

    fn json_in(&self, args: &[&str], zone: Option<&str>) -> Value {
        let output = self.run_in(&[args, &["--json"]].concat(), zone);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
        serde_json::from_slice(&output.stdout).unwrap()
    }

    #[cfg(unix)]
    fn local(&self, zone: &str, args: &[&str]) -> Value {
        self.json_in(&[&["--local-time"][..], args].concat(), Some(zone))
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
fn stats_without_explicit_diagnostics_leave_fresh_state_config_and_data_roots_absent() {
    let lab = Lab::new();
    let root = lab.root.path();
    assert!(root.is_absolute());
    for flag in [
        &[][..],
        &["--local-time"],
        &["--local-time", "--log-level=none"],
    ] {
        let valid = lab.run(&[flag, &["--year", "2024", "--json"]].concat());
        assert!(valid.status.success() && valid.stderr.is_empty());
        let invalid = lab.run(&[flag, &["--since", "2024-02-31"]].concat());
        assert!(!invalid.status.success() && invalid.stdout.is_empty());
        for name in ["cfg", "data", "state"] {
            assert!(!root.join(name).exists(), "created {name} with {flag:?}");
        }
    }
    let before = lab.run(&["--local-time", "--year", "2024", "--json"]);
    let diagnostic = lab.run(&[
        "--local-time",
        "--year",
        "2024",
        "--json",
        "--log-level=debug",
    ]);
    assert!(diagnostic.status.success() && diagnostic.stderr.is_empty());
    assert_eq!(diagnostic.stdout, before.stdout);
    let log = std::fs::read_to_string(root.join("state/opencode-rs/debug.log")).unwrap();
    assert!(log.contains("Local CLI diagnostics enabled"));
    assert!(!root.join("cfg").exists() && !root.join("data").exists());
}

#[test]
fn system_local_stats_preserve_absolute_bounds_and_reject_unsupported_years_without_writes() {
    let lab = Lab::new();
    let exact = [
        "--since",
        "2000-02-29T00:00:00.123Z",
        "--until",
        "2000-02-29T01:00:00.123+01:00",
    ];
    let utc = lab.json(&exact);
    assert!(utc.get("time_zone").is_none());
    let mut local = lab.json(&[&exact[..], &["--local-time"]].concat());
    assert_eq!(
        local.as_object_mut().unwrap().remove("time_zone"),
        Some(json!("system local"))
    );
    assert_eq!(local, utc);
    for flags in [
        ["--year", "2038"],
        ["--since", "1969-12-31"],
        ["--until", "2038-01-01"],
    ] {
        let output = lab.run(&[&flags[..], &["--local-time"]].concat());
        assert!(!output.status.success() && output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("1970 through 2037"));
    }
    assert_eq!(lab.json(&["--year", "2038"])["sessions"], 0);
    assert!(!database_path(&lab.paths).exists());
}

#[cfg(unix)]
#[test]
fn local_stats_select_system_years_leap_days_and_offset_changes_in_child_processes() {
    let lab = Lab::new();
    let ny = "America/New_York";
    let year = lab.local(ny, &["--year", "2024"]);
    assert_eq!(year["from_ms"], 1_704_085_200_000_i64);
    assert_eq!(year["to_ms_exclusive"], 1_735_707_600_000_i64);
    let last = lab.local(ny, &["--until", "2037-12-31"]);
    assert_eq!(
        last,
        lab.local(ny, &["--until", "2037-12-31T23:59:59.999-05:00"])
    );
    let day = |zone, date| lab.local(zone, &["--since", date, "--until", date]);
    let spring = day(ny, "2024-03-10");
    assert_eq!(spring["from_ms"], 1_710_046_800_000_i64);
    assert_eq!(spring["to_ms_exclusive"], 1_710_129_600_000_i64);
    let fall = day(ny, "2024-11-03");
    assert_eq!(fall["from_ms"], 1_730_606_400_000_i64);
    assert_eq!(fall["to_ms_exclusive"], 1_730_696_400_000_i64);
    let half_hour = day("Australia/Lord_Howe", "2024-10-06");
    assert_eq!(
        half_hour["to_ms_exclusive"].as_i64().unwrap() - half_hour["from_ms"].as_i64().unwrap(),
        23 * 3_600_000 + 1_800_000
    );
    let kathmandu = "Asia/Kathmandu";
    let leap = day(kathmandu, "2024-02-29");
    assert_eq!(leap["from_ms"], 1_709_144_100_000_i64);
    let days = lab.local(kathmandu, &["--days", "2"]);
    let now = days["to_ms_exclusive"].as_i64().unwrap() - 1;
    let offset = 345 * 60_000;
    assert_eq!(
        days["from_ms"],
        ((now + offset) / 86_400_000 - 1) * 86_400_000 - offset
    );
    assert_eq!(lab.local(ny, &["--all"])["from_ms"], 0);
    assert!(!database_path(&lab.paths).exists());
}

#[cfg(unix)]
#[test]
fn local_stats_disambiguate_repeated_hours_and_reject_missing_civil_times() {
    let lab = Lab::new();
    let ny = "America/New_York";
    let repeated = [
        "--local-time",
        "--since",
        "2024-11-03T01:30:00.123-04:00",
        "--until",
        "2024-11-03T01:30:00.123-05:00",
    ];
    let data = lab.json_in(&repeated, Some(ny));
    assert_eq!(data["from_ms"], 1_730_611_800_123_i64);
    assert_eq!(data["to_ms_exclusive"], 1_730_615_400_124_i64);
    let text = String::from_utf8(lab.run_in(&repeated, Some(ny)).stdout).unwrap();
    assert!(
        text.contains("01:30:00.123-04:00 to 2024-11-03 01:30:00.123-05:00 system local"),
        "{text}"
    );
    // Compare only after conversion. Raw wall values here appear inverted.
    let exact = lab.local(
        ny,
        &[
            "--since",
            "2024-03-10T05:00:00.001Z",
            "--until",
            "2024-03-10T00:00:00.001",
        ],
    );
    assert_eq!(exact["from_ms"], 1_710_046_800_001_i64);
    assert_eq!(exact["to_ms_exclusive"], 1_710_046_800_002_i64);
    for (zone, flag, input, reason) in [
        (ny, "--since", "2024-11-03T01:30", "occurs twice"),
        (ny, "--until", "2024-03-10T02:30", "does not exist"),
        ("Pacific/Apia", "--until", "2011-12-30", "skipped"),
        ("Pacific/Apia", "--since", "2011-12-30", "skipped"),
        (
            "America/St_Johns",
            "--since",
            "1988-10-30",
            "crossed this date twice",
        ),
        (
            "America/St_Johns",
            "--until",
            "1988-10-29",
            "crossed this date twice",
        ),
    ] {
        let error = lab.run_in(&["--local-time", flag, input], Some(zone));
        assert!(!error.status.success() && error.stdout.is_empty());
        assert!(String::from_utf8_lossy(&error.stderr).contains(reason));
    }
    let later = lab.run_in(
        &[
            "--local-time",
            "--since",
            "2024-03-10T01:00",
            "--until",
            "2024-03-10T05:59:59.999Z",
        ],
        Some(ny),
    );
    assert!(!later.status.success() && later.stdout.is_empty());
    let missing_midnight = lab.run_in(
        &[
            "--local-time",
            "--since",
            "2018-11-04",
            "--until",
            "2018-11-04",
        ],
        Some("America/Sao_Paulo"),
    );
    assert!(
        String::from_utf8_lossy(&missing_midnight.stdout).contains("2018-11-04 01:00:00.000-02:00")
    );
    assert!(!database_path(&lab.paths).exists());
}

#[test]
#[cfg(unix)]
fn local_stats_keep_both_days_when_absolute_instants_cross_midnight_backwards() {
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let session = db.create_session(&NewSession::new(&key, "base")).unwrap();
    for when in [594_178_230_000, 594_178_275_000] {
        db.append_message(&Message::new(
            session.id,
            Role::Assistant,
            vec![MessagePart::text("private-answer")],
            when,
        ))
        .unwrap();
    }
    let zone = Some("America/St_Johns");
    let args = [
        "--local-time",
        "--since",
        "1988-10-30T01:30:30Z",
        "--until",
        "1988-10-30T01:31:15Z",
    ];
    let report = lab.json_in(&args, zone);
    assert_eq!(
        report["activity"],
        json!([
            {"date":"1988-10-29","replies":1}, {"date":"1988-10-30","replies":1}
        ])
    );
    let output = lab.run_in(&args, zone);
    assert!(output.status.success() && output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Sat █\nSun █"), "{text}");
}

#[test]
#[cfg(unix)]
fn local_stats_share_calendar_buckets_with_worker_usage_targets_and_late_tool_results() {
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let root = db.create_session(&NewSession::new(&key, "base")).unwrap();
    let child = db
        .create_session(&NewSession::new(&key, "worker").with_parent_id(root.id))
        .unwrap();
    let foreign = db
        .create_session(&NewSession::new("another-project", "elsewhere"))
        .unwrap();
    let start = 1_710_046_800_000;
    let end = 1_710_129_600_000;
    for (id, when) in [
        (root.id, start - 1),
        (child.id, start),
        (child.id, end - 1),
        (foreign.id, start),
    ] {
        let mut parts = vec![MessagePart::step_meta("base", 10, 5, 0, 0, 0.125)];
        if when == end - 1 {
            parts.push(MessagePart::tool_call("private-call", "read", json!({})));
        }
        db.append_message(&Message::new(id, Role::Assistant, parts, when))
            .unwrap();
    }
    db.append_message(&Message::new(
        child.id,
        Role::Tool,
        vec![MessagePart::tool_result(
            "private-call",
            "read",
            "private-result",
            false,
            false,
        )],
        end,
    ))
    .unwrap();
    db.append_message(&Message::new(
        root.id,
        Role::User,
        vec![MessagePart::text("private-prompt")],
        end,
    ))
    .unwrap();
    drop(db);
    let original = std::fs::read(database_path(&lab.paths)).unwrap();
    let ny = "America/New_York";
    let utc = lab.json_in(&["--year", "2024"], Some(ny));
    assert_eq!(utc["active_days"], 2);
    assert_eq!(
        utc,
        lab.json_in(&["--year", "2024"], Some("Asia/Kathmandu"))
    );
    let local = lab.local(ny, &["--year", "2024"]);
    assert_eq!(local["active_days"], 3);
    assert_eq!(local["best_streak"], 2);
    assert_eq!(local["reply_days"], 2);
    assert_eq!(
        local["activity"],
        json!([
            {"date":"2024-03-09","replies":1}, {"date":"2024-03-10","replies":2}
        ])
    );
    assert_eq!(local["usage"], utc["usage"]);
    let day = ["--since", "2024-03-10", "--until", "2024-03-10"];
    let id = root.id.to_string();
    let scoped = lab.local(
        ny,
        &[
            &day[..],
            &[
                "--session",
                &id,
                "--cost-target",
                ".25",
                "--token-target",
                "30",
            ],
        ]
        .concat(),
    );
    assert_eq!(scoped["active_days"], 1);
    assert_eq!(
        scoped["activity"],
        json!([{"date":"2024-03-10","replies":2}])
    );
    assert_eq!(scoped["subagents"], 1);
    assert_eq!(scoped["targets"]["cost_usd"]["status"], "reached");
    assert_eq!(scoped["targets"]["tokens"]["status"], "reached");
    assert_eq!(scoped["tool_outcomes"]["totals"]["succeeded"], 1);
    assert!(!scoped.to_string().contains("private-"));
    assert_eq!(
        lab.local(ny, &[&day[..], &["--all-projects"]].concat())["usage"]["steps"],
        3
    );
    let text = String::from_utf8(
        lab.run_in(&[&day[..], &["--local-time"]].concat(), Some(ny))
            .stdout,
    )
    .unwrap();
    assert!(text.lines().any(|line| line == "Sun █"), "{text}");
    assert!(
        !text
            .lines()
            .any(|line| line.starts_with("Mon ") && line.contains('█')),
        "{text}"
    );
    assert_eq!(std::fs::read(database_path(&lab.paths)).unwrap(), original);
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
    assert!(text.ends_with("  3 finished calls · 0 cancelled · 0 unfinished\n  +1 more tool\n"));
    assert!(!text.contains("grep"));
    assert!(!text.contains("private-"));
}

#[test]
fn stats_explicit_ranges_match_the_existing_schema_and_include_both_instants() {
    let lab = Lab::new();
    lab.seed();
    let year = lab.json(&["--year", "2000"]);
    let custom = lab.json(&[
        "--project",
        ".",
        "--since",
        "2000-01-01",
        "--until",
        "2000-12-31",
    ]);
    assert_eq!(custom, year);
    let exact = [
        "--since",
        "1999-12-31T16:00-08:00",
        "--until",
        "2000-01-01T05:30:00.000+05:30",
    ];
    let report = lab.json(&exact);
    assert_eq!(report["from_ms"], 946_684_800_000_i64);
    assert_eq!(report["to_ms_exclusive"], 946_684_800_001_i64);
    assert_eq!(report["usage"]["steps"], 1);
    assert_eq!(report["models"][0]["model_id"], "historic");
    assert_eq!(
        report["activity"],
        json!([{"date":"2000-01-01","replies":1}])
    );
    let until = lab.json(&["--until", "1999-12-31"]);
    assert_eq!(until["from_ms"], 0);
    assert_eq!(until["to_ms_exclusive"], report["from_ms"]);
    assert_eq!(until["usage"]["steps"], 1);
    assert_eq!(until["models"][0]["model_id"], "before");
    let now = now_millis();
    let since = lab.json(&["--since", "2000-01-01T00:00:00.001Z", "--all-projects"]);
    assert_eq!(since["from_ms"], report["to_ms_exclusive"]);
    assert!((now + 1..=now_millis() + 1).contains(&since["to_ms_exclusive"].as_i64().unwrap()));
    assert_eq!(since["usage"]["steps"], 5);
    assert_eq!(since["scope"], "all projects");
}

#[test]
fn stats_leap_days_and_dst_offsets_report_precise_utc_windows_without_creating_history() {
    let lab = Lab::new();
    let leap = ["--since", "2000-02-29", "--until", "2000-02-29"];
    let report = lab.json(&leap);
    assert_eq!(report["from_ms"], 951_782_400_000_i64);
    assert_eq!(report["to_ms_exclusive"], 951_868_800_000_i64);
    let text = String::from_utf8(lab.run(&leap).stdout).unwrap();
    assert!(
        text.contains("2000-02-29 00:00:00.000 to 2000-02-29 23:59:59.999 UTC"),
        "{text}"
    );
    let spring = [
        "--since",
        "2024-03-10T00:00-08:00",
        "--until",
        "2024-03-10T23:59:59.999-07:00",
    ];
    let report = lab.json(&spring);
    assert_eq!(report["from_ms"], 1_710_057_600_000_i64);
    assert_eq!(report["to_ms_exclusive"], 1_710_140_400_000_i64);
    let text = String::from_utf8(lab.run(&spring).stdout).unwrap();
    assert!(
        text.contains("2024-03-10 08:00:00.000 to 2024-03-11 06:59:59.999 UTC"),
        "{text}"
    );
    assert!(!database_path(&lab.paths).exists());
}

#[test]
fn stats_custom_ranges_reject_invalid_bounds_and_other_time_selectors_before_storage() {
    let lab = Lab::new();
    for flag in ["--since", "--until"] {
        for selector in [&["--days", "2"][..], &["--year", "2000"], &["--all"]] {
            let args = [&[flag, "2000-02-29"][..], selector].concat();
            let result = lab.run(&args);
            assert_eq!(result.status.code(), Some(2), "{args:?}");
            assert!(result.stdout.is_empty());
        }
    }
    for args in [
        &["--since", "1900-02-29"][..],
        &["--until", "2024-02-30"],
        &["--since", "2024-01-01T00:00:00.0001Z"],
        &["--until", "2024-01-01T00:00+24:00"],
        &["--since", "1970-01-01T00:00+01:00"],
        &["--until", "9999-12-31T23:00-02:00"],
        &[
            "--since",
            "2000-01-01T00:00:00.001Z",
            "--until",
            "1999-12-31T23:00-01:00",
        ],
    ] {
        let result = lab.run(args);
        assert!(!result.status.success(), "{args:?}");
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
    assert!(!database_path(&lab.paths).exists());
}

#[test]
fn stats_session_tracks_only_original_work_in_the_selected_primary_and_its_workers() {
    use opencode_core::agent::{AuxiliaryKind, AuxiliaryUsage, MessageStore};
    use uuid::Uuid;

    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let root = db
        .create_session(&NewSession::new(&key, "base").with_title("private-root"))
        .unwrap();
    let child = |workspace: &str, parent| {
        db.create_session(&NewSession::new(workspace, "worker").with_parent_id(parent))
            .unwrap()
            .id
    };
    let worker = child(&key, root.id);
    let nested = child(&key, worker);
    let foreign = child("/private-project", root.id);
    let returned = child(&key, foreign);
    let other = db.create_session(&NewSession::new(&key, "base")).unwrap();
    // Usage is not bounded by the worker picker's visible prefix.
    for _ in 0..128 {
        child(&key, root.id);
    }
    let at = 946_684_800_000;
    for (id, model, when) in [
        (root.id, "base", at),
        (worker, "worker", at),
        (nested, "nested", at + 86_400_000),
        (foreign, "private-foreign", at),
        (returned, "private-returned", at),
        (other.id, "private-unrelated", at),
        (nested, "private-outside", at - 1),
    ] {
        db.append_message(&Message::new(
            id,
            Role::User,
            vec![MessagePart::text("private-prompt")],
            when,
        ))
        .unwrap();
        db.append_message(&Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::step_meta(model, 4, 3, 2, 1, 0.125),
                MessagePart::tool_call("private-call", model, json!({})),
            ],
            when,
        ))
        .unwrap();
        db.append_message(&Message::new(
            id,
            Role::Tool,
            vec![MessagePart::tool_result(
                "private-call",
                model,
                "private-result",
                id == nested,
                false,
            )],
            when,
        ))
        .unwrap();
        db.record_auxiliary_usage(&AuxiliaryUsage {
            id: Uuid::new_v4(),
            session_id: id,
            kind: AuxiliaryKind::Goal,
            model_id: "review".into(),
            usage: Default::default(),
            cost_usd: 0.25,
            created_at: when,
        })
        .unwrap();
    }
    db.set_session_archived(root.id, true).unwrap();
    let id = root.id.to_string();
    let args = ["--session", &id, "--year", "2000"];
    let stats = lab.json(&args);
    assert_eq!(stats["scope"], "session and workers");
    assert_eq!(stats["sessions"], 1);
    assert_eq!(stats["subagents"], 2);
    assert_eq!(stats["user_messages"], 3);
    assert_eq!(stats["primary_prompts"], 1);
    assert_eq!(stats["assistant_messages"], 3);
    assert_eq!(stats["usage"]["steps"], 3);
    assert_eq!(stats["usage"]["goal_checks"], 3);
    assert_eq!(stats["usage"]["cost_usd"], 1.125);
    assert_eq!(stats["usage"]["cache_read_tokens"], 6);
    assert_eq!(stats["best_streak"], 2);
    assert_eq!(
        stats["activity"],
        json!([
            {"date":"2000-01-01","replies":2},
            {"date":"2000-01-02","replies":1}
        ])
    );
    assert_eq!(stats["tool_calls"], 3);
    assert_eq!(
        stats["tool_outcomes"]["totals"],
        json!({"succeeded":2,"failed":1,"unfinished":0})
    );
    assert_eq!(stats["tool_outcomes"]["by_tool"]["nested"]["failed"], 1);
    assert!(!stats.to_string().contains("private-"));
    let output = lab.run(&[&args[..], &["--cost", "--tools", "--limit", "1"]].concat());
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Usage · session and workers · 2000-01-01 to 2000-12-31 UTC"));
    assert!(text.contains("Recorded cost · $1.125000"));
    assert!(text.contains("Models · showing 1 of 4"));
    assert!(text.contains("review · 0 steps"));
    assert!(text.contains("Tools · showing 1 of 3"));
    assert!(!text.contains("private-"));
}

#[test]
fn stats_session_rejects_unknown_foreign_and_worker_roots_the_same_way() {
    let lab = Lab::new();
    let missing = uuid::Uuid::new_v4().to_string();
    let absent = lab.run(&["--session", &missing, "--json"]);
    assert_eq!(absent.status.code(), Some(1));
    assert!(absent.stdout.is_empty());
    assert!(!database_path(&lab.paths).exists());
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let root = db.create_session(&NewSession::new(&key, "base")).unwrap();
    let child = db
        .create_session(&NewSession::new(&key, "base").with_parent_id(root.id))
        .unwrap();
    let selected = lab.paths.workspace_root.join("private-project");
    std::fs::create_dir(&selected).unwrap();
    let foreign = db
        .create_session(&NewSession::new(normalize_path(&selected), "other"))
        .unwrap();
    let id = root.id.to_string();
    assert_eq!(lab.json(&["--session", &id, "--all"])["usage"]["steps"], 0);
    assert_eq!(
        lab.json(&[
            "--project",
            "private-project",
            "-s",
            &foreign.id.to_string()
        ])["scope"],
        "session and workers"
    );
    let wrong_project = lab.run(&["--project", "private-project", "--session", &id]);
    assert_eq!(wrong_project.status.code(), Some(1));
    assert_eq!(wrong_project.stderr, absent.stderr);
    for invalid in [missing, foreign.id.to_string(), child.id.to_string()] {
        let output = lab.run(&["--session", &invalid, "--json"]);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr, absent.stderr);
    }
    for args in [
        &["--session", "invalid"][..],
        &["--session", &id, "--all-projects"],
    ] {
        let output = lab.run(args);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn limited_tool_reports_count_hidden_failures_cancellations_and_missing_results_once() {
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let row = db
        .create_session(&NewSession::new(
            normalize_path(&lab.paths.workspace_root),
            "base",
        ))
        .unwrap();
    let time = 946_684_800_000;
    let calls = [
        ("a", "read"),
        ("b", "read"),
        ("c", "edit"),
        ("d", "grep"),
        ("e", "list"),
    ]
    .map(|(id, name)| MessagePart::tool_call(id, name, json!({"q":"PRIVATE_INPUT"})));
    db.append_message(&Message::new(row.id, Role::Assistant, calls.into(), time))
        .unwrap();
    db.append_message(&Message::new(
        row.id,
        Role::Tool,
        vec![
            MessagePart::tool_result("a", "read", "PRIVATE_RESULT", false, false),
            MessagePart::tool_result("b", "read", "PRIVATE_RESULT", false, false),
            MessagePart::tool_result("c", "edit", "PRIVATE_FAILURE", true, false),
            MessagePart::cancelled_tool_result("d", "grep", "PRIVATE_CANCELLED"),
        ],
        time,
    ))
    .unwrap();
    drop(db);
    let args = ["--year", "2000", "--limit", "1"];
    for flag in ["--tools", "--full"] {
        let output = lab.run(&[&args[..], &[flag]].concat());
        assert!(output.status.success() && output.stderr.is_empty());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains(
            "Tool outcomes · 2 succeeded · 1 failed · 1 cancelled · 1 unfinished · 66.7% success"
        ));
        assert!(
            text.ends_with(concat!(
                "Tools · showing 1 of 4\n",
                "  read · 2 · 2 succeeded · 0 failed · 0 unfinished · 100.0% success\n",
                "  3 finished calls · 1 cancelled · 1 unfinished\n",
                "  +3 more tools\n",
            )),
            "{text}"
        );
        for hidden in ["edit", "grep", "list", "PRIVATE_"] {
            assert!(!text.contains(hidden));
        }
    }
    let report = lab.json(&[&args[..], &["--tools"]].concat());
    assert_eq!(report, lab.json(&["--year", "2000"]));
    assert_eq!(report["tools"].as_array().unwrap().len(), 4);
    assert_eq!(
        report["tool_outcomes"]["totals"],
        json!({
            "succeeded":2,"failed":1,"cancelled":1,"unfinished":1
        })
    );
    assert!(!report.to_string().contains("PRIVATE_"));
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
    let instant = "2000-12-31T23:59:59.999Z";
    let exact = lab.json(&["--since", instant, "--until", instant]);
    assert_eq!(exact["tool_outcomes"]["totals"], counts);
    assert_eq!(lab.json(&["--since", "2001-01-01"])["tool_calls"], 0);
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
fn stats_explicit_empty_project_matches_all_projects_and_never_expands_a_session_lookup() {
    let lab = Lab::new();
    lab.seed();
    let path = database_path(&lab.paths);
    let original = std::fs::read(&path).unwrap();
    let args = ["--year", "2000"];
    let all = lab.json(&["--year", "2000", "--all-projects"]);
    assert_eq!(all["scope"], "all projects");
    assert_eq!(lab.json(&["--year", "2000", "--project", ""]), all);
    assert_eq!(lab.json(&["--year", "2000", "--project="]), all);
    assert_eq!(lab.json(&args)["scope"], "current workspace");
    assert_eq!(
        lab.json(&["--project", ".", "--year", "2000"]),
        lab.json(&args)
    );
    let output = lab.run(&["--year", "2000", "--project", ""]);
    assert!(output.status.success() && output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("all projects"));
    assert!(!text.contains("private-") && !text.contains("another-project"));
    assert_eq!(lab.json(&["--project=", "--days", "2"])["sessions"], 2);
    assert_eq!(lab.json(&["--days", "2"])["sessions"], 1);
    for bad in [
        &["--project"][..],
        &["--project", "   "],
        &["--project=", "--all-projects"],
        &[
            "--project=",
            "--session",
            "00000000-0000-0000-0000-000000000001",
        ],
    ] {
        let out = lab.run(bad);
        assert!(!out.status.success() && out.stdout.is_empty(), "{bad:?}");
        assert!(!out.stderr.is_empty());
    }
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[test]
fn stats_conflicting_ranges_report_one_bare_error_before_storage() {
    let lab = Lab::new();
    for args in [
        &["--days", "3", "--all"][..],
        &["--all", "--days", "3"],
        &["--year", "2000", "--days", "2", "--local-time"],
        &["--all", "--year", "2000", "--json"],
        &["--all", "--year", "2000", "--days", "3"],
    ] {
        let out = lab.run(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty());
        assert_eq!(
            String::from_utf8(out.stderr).unwrap().replace("\r\n", "\n"),
            "--days, --year, and --all cannot be combined\n"
        );
    }
    assert!(!database_path(&lab.paths).exists());
    assert!(!lab.root.path().join("state").exists());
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
fn stats_targets_reject_invalid_numbers_and_keep_empty_history_unreported() {
    let lab = Lab::new();
    assert!(lab.json(&[]).get("targets").is_none());
    let args = [
        "--cost-target",
        "1000000000",
        "--token-target",
        "9007199254740991",
    ];
    let empty = lab.json(&args);
    let targets = &empty["targets"];
    assert_eq!(targets["advisory_only"], true);
    assert_eq!(targets["cost_usd"]["target"], 1e9);
    assert_eq!(targets["tokens"]["target"], 9_007_199_254_740_991_u64);
    for key in ["cost_usd", "tokens"] {
        assert_eq!(targets[key]["status"], "no_data");
        assert!(targets[key]["recorded"].is_null());
    }
    let out = lab.run(&args);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("no recorded usage") && text.contains("advisory only"));
    assert!(!text.contains("$0.000000"));
    for (flag, invalid) in [
        (
            "--cost-target",
            &[
                "0",
                "0.000000",
                "-1",
                "inf",
                "NaN",
                "1e3",
                "0.0000001",
                "1000000000.000001",
                "1.2.3",
                "",
            ][..],
        ),
        (
            "--token-target",
            &[
                "0",
                "-1",
                "inf",
                "NaN",
                "1.5",
                "9007199254740992",
                "18446744073709551616",
            ],
        ),
    ] {
        for value in invalid {
            let out = lab.run(&[&format!("{flag}={value}"), "--json"]);
            assert_eq!(out.status.code(), Some(2), "{flag}={value}");
            assert!(out.stdout.is_empty());
        }
    }
    assert!(!database_path(&lab.paths).exists());
}

#[test]
fn stats_targets_compare_exact_totals_across_dates_scopes_and_worker_receipts() {
    use opencode_core::agent::{AuxiliaryKind, AuxiliaryUsage, MessageStore};
    use opencode_core::TokenUsage;
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let root = db.create_session(&NewSession::new(&key, "base")).unwrap();
    let worker = db
        .create_session(&NewSession::new(&key, "base").with_parent_id(root.id))
        .unwrap();
    let other = db.create_session(&NewSession::new(&key, "base")).unwrap();
    let foreign = db
        .create_session(&NewSession::new("/elsewhere", "base"))
        .unwrap();
    let at = 946_684_800_000;
    for (id, time, cost) in [
        (root.id, at, 0.1),
        (root.id, at - 1, 0.0000001),
        (other.id, at, 1.0),
        (foreign.id, at, 2.0),
    ] {
        db.append_message(&Message::new(
            id,
            Role::Assistant,
            vec![MessagePart::step_meta("base", 10, 2, 0, 0, cost)],
            time,
        ))
        .unwrap();
    }
    db.record_auxiliary_usage(&AuxiliaryUsage {
        id: uuid::Uuid::new_v4(),
        session_id: worker.id,
        model_id: "base".into(),
        kind: AuxiliaryKind::Compaction,
        usage: TokenUsage {
            input_tokens: 0,
            output_tokens: 1,
            cache_read_tokens: 4,
            cache_write_tokens: 3,
        },
        cost_usd: 0.7,
        created_at: at,
    })
    .unwrap();
    let id = root.id.to_string();
    let args = [
        "--session",
        &id,
        "--year",
        "2000",
        "--cost-target",
        ".8",
        "--token-target",
        "20",
        "--limit",
        "1",
    ];
    let mut data = lab.json(&args);
    let instant = "2000-01-01T00:00:00Z";
    let scoped = lab.json(&[
        "--session",
        &id,
        "--since",
        instant,
        "--until",
        instant,
        "--cost-target",
        ".8",
        "--token-target",
        "20",
    ]);
    assert_eq!(scoped["usage"], data["usage"]);
    assert_eq!(scoped["targets"], data["targets"]);
    assert_eq!(scoped["usage"]["compactions"], 1);
    let targets = data.as_object_mut().unwrap().remove("targets").unwrap();
    assert_eq!(
        data,
        lab.json(&["--session", &id, "--year", "2000", "--limit", "1"])
    );
    assert_eq!(
        targets["cost_usd"],
        json!({"target":0.8,"recorded":0.8,"status":"reached","incomplete":false})
    );
    assert_eq!(
        targets["tokens"],
        json!({"target":20,"recorded":20,"status":"reached","incomplete":false})
    );
    assert!(targets["token_counting"]
        .as_str()
        .unwrap()
        .contains("zero input"));
    let text = String::from_utf8(lab.run(&args).stdout).unwrap();
    assert!(text.contains("Cost target · $0.800000 · reached"));
    assert!(text.contains("Token target · 20 recorded of 20 · reached"));
    assert!(text.contains("only for requests with zero input"));
    let workspace = lab.json(&["--year", "2000", "--cost-target", "1.800001"]);
    assert_eq!(workspace["targets"]["cost_usd"]["status"], "below");
    assert!(workspace["targets"].get("tokens").is_none());
    let all = lab.json(&["--year", "2000", "--all-projects", "--token-target", "44"]);
    assert_eq!(all["targets"]["tokens"]["recorded"], 44);
    assert_eq!(all["targets"]["tokens"]["status"], "reached");
    assert!(all["targets"].get("cost_usd").is_none());
    let tiny = lab.run(&[
        "--year",
        "1999",
        "--session",
        &id,
        "--cost-target",
        "0.000001",
    ]);
    let text = String::from_utf8(tiny.stdout).unwrap();
    assert!(text.contains("Recorded cost · <$0.000001"));
    assert!(text.contains("Cost target · $0.000001 · below target"));
    for flag in ["--cost", "--full"] {
        let tiny = lab.run(&["--year", "1999", "--session", &id, flag]);
        assert!(tiny.status.success() && tiny.stderr.is_empty());
        let shown = String::from_utf8(tiny.stdout).unwrap();
        assert_eq!(shown.matches("<$0.000001").count(), 2);
        assert!(!shown.contains("target") && !shown.contains("unconfirmed"));
    }
}

#[test]
fn stats_targets_disclose_unpriced_steps_missing_counts_and_ambiguous_cache_totals() {
    let lab = Lab::new();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let key = normalize_path(&lab.paths.workspace_root);
    let root = db
        .create_session(&NewSession::new(&key, "removed-model"))
        .unwrap();
    let at = 946_684_800_000;
    let unavailable = || MessagePart::step_meta("removed-model", 0, 0, 0, 0, 0.0);
    for parts in [
        vec![MessagePart::step_meta(
            "removed-model",
            100,
            5,
            120,
            10,
            0.125,
        )],
        vec![MessagePart::step_meta("removed-model", 0, 1, 7, 3, 0.0)],
        vec![unavailable()],
        vec![MessagePart::step_meta("removed-model", 0, 0, 0, 0, 0.125)],
        vec![MessagePart::text("private-omitted")],
        vec![
            MessagePart::step_meta("removed-model", 200, 105, 0, 0, 50.0),
            unavailable(),
        ],
    ] {
        db.append_message(&Message::new(root.id, Role::Assistant, parts, at))
            .unwrap();
    }
    db.append_message(&Message::new(
        root.id,
        Role::Assistant,
        vec![unavailable()],
        at - 1,
    ))
    .unwrap();
    let args = [
        "--year",
        "2000",
        "--cost-target",
        "1",
        "--token-target",
        "117",
        "--full",
    ];
    let report = lab.json(&args);
    assert!(!report.to_string().contains("private-"));
    let targets = &report["targets"];
    // The extra $50 receipt belongs to a step with two incompatible
    // records. Every report must measure the same steps as targets.
    let mut expected = report.clone();
    expected.as_object_mut().unwrap().remove("targets");
    assert_eq!(expected["usage"]["steps"], 4);
    assert_eq!(expected["usage"]["cost_usd"], 0.25);
    assert_eq!(expected["usage"]["input_tokens"], 100);
    assert_eq!(expected["usage"]["output_tokens"], 6);
    for extra in [
        &[][..],
        &["--tools"],
        &["--models"],
        &["--cost"],
        &["--full"],
    ] {
        let detail = [&["--year", "2000"][..], extra].concat();
        assert_eq!(lab.json(&detail), expected);
        let output = lab.run(&detail);
        assert!(output.status.success() && output.stderr.is_empty());
        let shown = String::from_utf8(output.stdout).unwrap();
        assert!(shown.contains("Recorded cost · $0.250000"));
        assert!(shown.contains("Missing or ambiguous step reports · 2"));
        assert!(shown.contains("Requests with zero or unreported cost · 2 · pricing unconfirmed"));
        assert!(shown.contains("Tokens · 100 input · 6 output · 127 cache read · 13 cache write"));
        assert_eq!(
            shown.contains("removed-model · 4 steps"),
            matches!(extra, ["--models" | "--cost" | "--full"])
        );
        for hidden in ["target", "private-", "$50", "uncertain cache overlap"] {
            assert!(!shown.contains(hidden));
        }
    }
    assert_eq!(targets["missing_step_reports"], 2);
    assert_eq!(targets["unconfirmed_costs"], 2);
    assert_eq!(targets["missing_token_reports"], 2);
    assert_eq!(targets["uncertain_cache_overlap"], 1);
    assert_eq!(
        targets["cost_usd"],
        json!({"target":1.0,"recorded":0.25,"status":"incomplete","incomplete":true})
    );
    assert_eq!(
        targets["tokens"],
        json!({"target":117,"recorded":116,"status":"incomplete","incomplete":true})
    );
    let text = String::from_utf8(lab.run(&args).stdout).unwrap();
    for phrase in [
        "incomplete records",
        "pricing unconfirmed",
        "Missing or ambiguous step reports",
        "uncertain cache overlap",
        "no token counts",
    ] {
        assert!(text.contains(phrase), "missing {phrase} in {text}");
    }
    assert!(!text.contains("below target") && !text.contains("remaining"));
    let crossed = lab.json(&[
        "--year",
        "2000",
        "--cost-target",
        "0.2",
        "--token-target",
        "116",
    ]);
    for target in ["cost_usd", "tokens"] {
        assert_eq!(crossed["targets"][target]["status"], "reached");
        assert_eq!(crossed["targets"][target]["incomplete"], true);
    }
    let unknown = [
        "--year",
        "1999",
        "--cost-target",
        "1",
        "--token-target",
        "1",
        "--full",
    ];
    let zero = lab.json(&unknown);
    for target in ["cost_usd", "tokens"] {
        assert_eq!(zero["targets"][target]["status"], "incomplete");
        assert!(zero["targets"][target]["recorded"].is_null());
    }
    let text = String::from_utf8(lab.run(&unknown).stdout).unwrap();
    assert!(text.contains("Recorded cost · unreported"));
    assert!(!text.contains("$0.000000"));
    for flag in ["--cost", "--full"] {
        let output = lab.run(&["--year", "1999", flag]);
        assert!(output.status.success() && output.stderr.is_empty());
        let shown = String::from_utf8(output.stdout).unwrap();
        assert!(shown.contains("Recorded cost · unreported"));
        assert!(shown.contains("pricing unconfirmed"));
        assert!(shown
            .lines()
            .any(|line| line.contains("removed-model") && line.ends_with("· unreported")));
        assert!(!shown.contains("$0.000000") && !shown.contains("target"));
    }
}

#[test]
fn cost_views_distinguish_no_data_from_a_missing_receipt_and_keep_tool_scope() {
    let lab = Lab::new();
    let report = |args: &[&str]| {
        let out = lab.run(args);
        assert!(out.status.success() && out.stderr.is_empty());
        String::from_utf8(out.stdout).unwrap()
    };
    for extra in [
        &[][..],
        &["--models"],
        &["--tools"],
        &["--cost"],
        &["--full"],
    ] {
        let text = report(&[&["--year", "2000"][..], extra].concat());
        assert!(text.contains("Recorded cost · $0.000000"));
        for wrong in ["unreported", "target", "ambiguous", "unconfirmed"] {
            assert!(!text.contains(wrong));
        }
    }
    assert!(!lab.root.path().join("state").exists() && !database_path(&lab.paths).exists());
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let row = db
        .create_session(&NewSession::new(
            normalize_path(&lab.paths.workspace_root),
            "base",
        ))
        .unwrap();
    let id = row.id.to_string();
    db.append_message(&Message::new(
        row.id,
        Role::Assistant,
        vec![
            MessagePart::text("PRIVATE_REPLY"),
            MessagePart::tool_call("PRIVATE_ID", "read", json!({"path":"PRIVATE_TARGET"})),
        ],
        946_684_800_000,
    ))
    .unwrap();
    drop(db);
    let scope = ["--session", &id, "--year", "2000"];
    let original = lab.json(&scope);
    assert_eq!(original["tool_calls"], 1);
    for extra in [
        &[][..],
        &["--models"],
        &["--tools"],
        &["--cost"],
        &["--full"],
    ] {
        let args = [&scope[..], extra].concat();
        assert_eq!(lab.json(&args), original);
        let shown = report(&args);
        assert!(shown.contains("Tool calls 1"));
        assert!(shown.contains("Recorded cost · unreported"));
        assert!(shown.contains("Missing or ambiguous step reports · 1"));
        assert!(!shown.contains("target") && !shown.contains("PRIVATE_"));
        assert!(!shown.contains("pricing unconfirmed"));
        assert_eq!(
            shown.contains("read · 1 · 1 unfinished"),
            matches!(extra, ["--full" | "--tools"])
        );
        assert_eq!(
            shown.contains("Tool outcomes"),
            !matches!(extra, ["--models" | "--cost"])
        );
    }
    let tools = report(&[&scope[..], &["--cost", "--tools"]].concat());
    assert!(tools.contains("read · 1 · 1 unfinished"));
    assert!(!lab.root.path().join("state").exists());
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
    let fork_id = fork.session.id.to_string();
    let session = ["--session", &fork_id, "--year", "2000"];
    let copied = lab.json(&session);
    assert_eq!(copied["usage"]["steps"], 0);
    assert_eq!(copied["tool_calls"], 0);
    assert_eq!(copied["activity"], json!([]));
    let targets = lab.json(&[&session[..], &["--cost-target", "0.125"]].concat());
    assert_eq!(targets["targets"]["cost_usd"]["status"], "no_data");
    assert_eq!(targets["targets"]["missing_step_reports"], 0);
    let mut fresh = db
        .load_messages(fork.session.id)
        .unwrap()
        .into_iter()
        .find(|m| m.role == Role::Assistant && m.created_at == 946_684_800_000)
        .unwrap();
    fresh.id = uuid::Uuid::new_v4();
    db.append_message(&fresh).unwrap();
    let scoped = lab.json(&session);
    assert_eq!(scoped["usage"]["steps"], 1);
    assert_eq!(scoped["tool_calls"], 1);
    assert_eq!(scoped["tool_outcomes"]["totals"]["unfinished"], 1);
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

#[test]
fn utc_and_local_reports_leave_quiet_databases_untouched_and_include_live_wal() {
    let lab = Lab::new();
    let db = database_path(&lab.paths);
    let repo = SqliteRepository::open(&db).unwrap();
    let workspace = normalize_path(&lab.paths.workspace_root);
    let session = repo
        .create_session(&NewSession::new(&workspace, "base"))
        .unwrap();
    let id = session.id.to_string();
    let append = || {
        repo.append_message(&Message::new(
            session.id,
            Role::Assistant,
            vec![MessagePart::step_meta("base", 10, 5, 0, 0, 0.125)],
            now_millis() - 100,
        ))
        .unwrap()
    };
    let check = |n: u64| {
        for options in [&[][..], &["--local-time"][..]] {
            let report = lab.json(options);
            assert_eq!(report["assistant_messages"], n);
            assert_eq!(report["usage"]["steps"], n);
            let checked =
                lab.json(&[options, &["--session", &id, "--token-target", "123"]].concat());
            assert_eq!(checked["assistant_messages"], n);
            assert_eq!(checked["usage"]["steps"], n);
        }
        assert!(!lab.root.path().join("state").exists());
        assert!(!lab.root.path().join("cfg").exists());
    };
    append();
    check(1);
    append();
    check(2);
    drop(repo);
    let directory = db.parent().unwrap();
    let assert_quiet = || {
        let before = std::fs::read(&db).unwrap();
        assert_eq!(std::fs::read_dir(directory).unwrap().count(), 1);
        check(2);
        assert_eq!(std::fs::read_dir(directory).unwrap().count(), 1);
        assert_eq!(std::fs::read(&db).unwrap(), before);
    };
    assert_quiet();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o444)).unwrap();
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert_quiet();
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
}

#[test]
fn stats_never_rebuilds_missing_sidecars_or_reports_stale_totals() {
    for suffix in ["-shm", "-wal", "-journal"] {
        let lab = Lab::new();
        lab.seed();
        let db = database_path(&lab.paths);
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        let companion = std::path::PathBuf::from(name);
        std::fs::write(&companion, b"unverified").unwrap();
        let before = std::fs::read(&db).unwrap();
        for options in [&["--json"][..], &["--local-time"][..]] {
            let result = lab.run(options);
            assert!(!result.status.success() && result.stdout.is_empty());
            let err = String::from_utf8_lossy(&result.stderr);
            assert!(
                err.contains("usage database") && !err.contains("unverified"),
                "{err}"
            );
            assert_eq!(std::fs::read_dir(db.parent().unwrap()).unwrap().count(), 2);
            assert_eq!(std::fs::read(&db).unwrap(), before);
            assert_eq!(std::fs::read(&companion).unwrap(), b"unverified");
            assert!(!lab.root.path().join("state").exists());
        }
    }
}

#[test]
fn redirected_stats_keep_the_original_full_width_detail_rows() {
    let lab = Lab::new();
    lab.seed();
    let output = lab.run(&["--full", "--year", "2000"]);
    assert!(output.status.success() && output.stderr.is_empty());
    let expected = concat!(
        "Usage · current workspace · 2000-01-01 to 2000-12-31 UTC\n",
        "Sessions 1 · Subagents 0 · Active days 1\n",
        "Primary prompts 0 · Reply days 1 · Best streak 1 day\n",
        "User messages 0 · Assistant messages 1 · Steps 1 · Tool calls 1\n",
        "Tool outcomes · 1 succeeded · 0 failed · 0 unfinished · 100.0% success\n",
        "Tokens · 4294967295 input · 30 output · 20 cache read · 4 cache write\n",
        "Recorded cost · $0.125000\n",
        "\nModels · showing 1 of 1\n",
        "  historic · 1 steps · 4294967295 in · 30 out · 20 cache read · 4 cache write · $0.125000\n",
        "\nTools · showing 1 of 1\n",
        "  bash · 1 · 1 succeeded · 0 failed · 0 unfinished · 100.0% success\n",
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
}

#[test]
fn stats_tool_notices_distinguish_empty_history_from_unfinished_calls() {
    let lab = Lab::new();
    let report = |args: &[&str]| {
        let output = lab.run(args);
        assert!(output.status.success() && output.stderr.is_empty());
        String::from_utf8(output.stdout).unwrap()
    };
    for flag in ["--tools", "--full"] {
        let text = report(&[flag, "--year", "2000"]);
        assert!(text.contains("No tool calls recorded."));
        assert!(!text.contains("unavailable"));
    }
    assert!(!report(&["--cost", "--year", "2000"]).contains("No tool calls"));
    let empty = lab.json(&["--tools", "--year", "2000"]);
    assert_eq!(empty["tool_calls"], 0);
    assert_eq!(empty["tools"], json!([]));
    assert_eq!(empty, lab.json(&["--year", "2000"]));

    lab.seed();
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let row = db
        .create_session(&NewSession::new(
            normalize_path(&lab.paths.workspace_root),
            "test",
        ))
        .unwrap();
    db.append_message(&Message::new(
        row.id,
        Role::Assistant,
        vec![
            MessagePart::step_meta("premium", 1, 2, 3, 4, 0.75),
            MessagePart::tool_call(
                "private-id",
                "https://PRIVATE_TOOL",
                json!({"text":"PRIVATE_ARGUMENT"}),
            ),
        ],
        946_684_800_000,
    ))
    .unwrap();
    drop(db);
    let args = ["--cost", "--tools", "--year", "2000", "--limit", "1"];
    let text = report(&args);
    assert!(text.contains("Models · showing 1 of 2\n  premium · 1 steps · $0.750000"));
    assert!(text.contains("Tools · showing 1 of 2"));
    assert!(!text.contains("unavailable") && !text.contains("incomplete"));
    let full = report(&["--tools", "--year", "2000"]);
    assert!(full.contains("  [other] · 1 · 1 unfinished"));
    let json = lab.json(&args);
    assert_eq!(json["tools"].as_array().unwrap().len(), 2);
    assert_eq!(json["tool_outcomes"]["by_tool"]["[other]"]["unfinished"], 1);
    for shown in [full, text, json.to_string()] {
        assert!(!shown.contains("PRIVATE_"));
    }
}

#[test]
fn seven_day_stats_start_at_midnight_six_days_ago_and_include_the_current_millisecond() {
    use opencode_tui::cli::stats::window;
    use opencode_tui::runtime::session_date_range;

    const DAY: i64 = 86_400_000;
    // 2024-03-01 00:00 UTC. Exercise both sides of midnight without
    // changing the test process clock or assuming the day never rolls over.
    let midnight = 1_709_251_200_000_i64;
    for now in [midnight - 1, midnight, midnight + 1] {
        let first = if now < midnight {
            midnight - 7 * DAY
        } else {
            midnight - 6 * DAY
        };
        assert_eq!(window(Some(7), None, false, now), (first, now + 1));
    }

    let lab = Lab::new();
    let args = ["--days", "7"];
    let before = now_millis();
    let data = lab.json_in(&args, Some("UTC"));
    let sampled = data["to_ms_exclusive"].as_i64().unwrap() - 1;
    assert!((before..=now_millis()).contains(&sampled));
    assert_eq!(data["from_ms"], (sampled.div_euclid(DAY) - 6) * DAY);

    let before = now_millis();
    let result = lab.run_in(&args, Some("UTC"));
    let after = now_millis();
    assert!(
        result.status.success() && result.stderr.is_empty(),
        "{result:?}"
    );
    let text = String::from_utf8(result.stdout).unwrap();
    let (start, end) = text
        .lines()
        .next()
        .unwrap()
        .strip_prefix("Usage · current workspace · ")
        .unwrap()
        .strip_suffix(" UTC")
        .unwrap()
        .split_once(" to ")
        .unwrap();
    let shown = session_date_range(Some(start), Some(end)).unwrap();
    let first = shown.since.unwrap();
    let last = shown.until.unwrap();
    assert_eq!(last - first + 1, 7 * DAY);
    assert!(last >= before && last - DAY < after);
    assert!(!database_path(&lab.paths).exists());
}

#[test]
fn empty_stats_keep_the_scope_dates_and_facts_but_never_hide_a_prompt_or_auxiliary_request() {
    use opencode_core::agent::{AuxiliaryKind, AuxiliaryUsage, MessageStore};
    let lab = Lab::new();
    let text = |year: &str| {
        let out = lab.run(&["--year", year]);
        assert!(out.status.success() && out.stderr.is_empty());
        String::from_utf8(out.stdout).unwrap()
    };
    let empty = text("2000");
    assert_eq!(empty.lines().count(), 5);
    for line in [
        "Usage · current workspace · 2000-01-01 to 2000-12-31 UTC",
        "No activity in this range. No replies recorded.",
        "Sessions 0 · Subagents 0 · Active days 0",
        "Primary prompts 0 · Steps 0 · Tool calls 0",
        "Tokens 0 · Recorded cost · $0.000000",
    ] {
        assert!(empty.lines().any(|x| x == line), "{empty}");
    }
    assert!(!database_path(&lab.paths).exists());
    let db = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let session = db
        .create_session(&NewSession::new(
            normalize_path(&lab.paths.workspace_root),
            "local",
        ))
        .unwrap();
    db.append_message(&Message::text(
        session.id,
        Role::User,
        "PRIVATE_PROMPT",
        946_684_800_000,
    ))
    .unwrap();
    db.record_auxiliary_usage(&AuxiliaryUsage {
        id: uuid::Uuid::new_v4(),
        session_id: session.id,
        kind: AuxiliaryKind::Aside,
        model_id: "local".into(),
        usage: opencode_core::TokenUsage {
            input_tokens: 9,
            ..Default::default()
        },
        cost_usd: 0.125,
        created_at: 978_307_200_000,
    })
    .unwrap();
    let prompt = text("2000");
    let aside = text("2001");
    for report in [&prompt, &aside] {
        assert!(report.contains("No replies recorded."));
        assert!(!report.contains("No activity") && !report.contains("PRIVATE"));
    }
    assert!(prompt.contains("Primary prompts 1"));
    assert!(aside.contains("Side questions 1") && aside.contains("Recorded cost · $0.125000"));
}

#[test]
fn limited_model_reports_show_how_many_more_and_only_count_unrequested_tools() {
    let lab = Lab::new();
    lab.seed();
    let run = |flags: &[&str]| {
        let out = lab.run(flags);
        assert!(out.status.success() && out.stderr.is_empty());
        String::from_utf8(out.stdout).unwrap()
    };
    let args = ["--days", "2", "--models", "--cost", "--limit", "1"];
    let selected = run(&args);
    assert!(selected.contains("Models · showing 1 of 2") && selected.contains("  +1 more model\n"));
    assert!(selected.contains("Tool calls 3") && selected.contains("Recorded cost · $0.375000"));
    for hidden in [
        "Tool outcomes",
        "Tool details",
        "Tools ·",
        "  read ·",
        "grep",
        "private-",
    ] {
        assert!(!selected.contains(hidden), "{selected}");
    }
    let details = run(&[&args[..], &["--tools"]].concat());
    assert!(
        details.contains("Tool outcomes · 3 succeeded")
            && details.contains("Tools · showing 1 of 2")
    );
    assert!(details.contains("  +1 more model\n") && !details.contains("  +1 more models"));
    let all = run(&["--all", "--cost", "--limit", "2"]);
    assert!(all.contains("Models · showing 2 of 5") && all.contains("  +3 more models\n"));
    assert!(!run(&["--days", "2", "--models", "--limit", "2"]).contains("more model"));
    // A model-only JSON request always includes complete outcome data.
    let year = lab.json(&["--year", "2000"]);
    assert_eq!(
        year,
        lab.json(&["--year", "2000", "--models", "--cost", "--limit", "1"])
    );
    assert_eq!(year["tool_outcomes"]["totals"]["succeeded"], 1);
}
