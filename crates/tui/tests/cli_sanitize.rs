//! Sanitized exports over isolated stores containing synthetic sensitive data.

use std::process::Command;

use opencode_core::message::ToolResultImage;
use opencode_core::{normalize_path, AgentMode, Message, MessagePart, Role};
use opencode_integrations::config::ConfigPaths;
use opencode_storage::repository::{NewSession, SessionRecord, SqliteRepository};
use opencode_tui::cli::transfer::{
    export_sanitized_session_json, export_session_json, parse_session_import,
};
use opencode_tui::runtime::{canonicalize_workspace, database_path};
use serde_json::{json, Value};
use tempfile::TempDir;

fn seed(repo: &SqliteRepository, workspace: &str) -> SessionRecord {
    let parent = repo
        .create_session(&NewSession::new(workspace, "private-parent"))
        .unwrap();
    let session = repo
        .create_session(
            &NewSession::new(workspace, "private-model")
                .with_parent_id(parent.id)
                .with_mode(AgentMode::Plan)
                .with_title("private-title"),
        )
        .unwrap();
    let id = session.id;
    let first = Message::text(id, Role::System, "private-instructions", 123456789);
    let boundary = first.id;
    for message in [
        first,
        Message::new(
            id,
            Role::User,
            vec![
                MessagePart::text("private-prompt"),
                MessagePart::image(
                    "image/png",
                    "cHJpdmF0ZS1pbWFnZQ==",
                    Some("private-image.png".into()),
                ),
                MessagePart::document(
                    "application/pdf",
                    "JVBERi1wcml2YXRl",
                    Some("private-document.pdf".into()),
                ),
            ],
            123456790,
        ),
        Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::reasoning("private-thought", Some("private-signature".into())),
                MessagePart::tool_call(
                    "private-call",
                    "private-tool",
                    json!({
                        "private-key": [{"secret": "private-value", "nested": {"path": "private-path"}}]
                    }),
                ),
                MessagePart::step_meta("private-step-model", 45678, 34567, 46890, 89345, 752.99),
            ],
            123456791,
        ),
        Message::new(
            id,
            Role::Tool,
            vec![MessagePart::tool_result_with_images(
                "private-call",
                "private-tool",
                "private-output",
                true,
                true,
                vec![ToolResultImage::new(
                    "image/png",
                    "cHJpdmF0ZS10b29s",
                    Some("private-result.png".into()),
                )],
            )],
            123456792,
        ),
        Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::compaction("private-summary", boundary),
                MessagePart::text("private-answer"),
            ],
            123456793,
        ),
        Message::new(id, Role::Assistant, vec![], 123456794),
    ] {
        repo.append_message(&message).unwrap();
    }
    repo.get_session(id).unwrap().unwrap()
}

fn expected_summary() -> Value {
    json!({
        "sanitized": true,
        "format": "sanitized_session_summary_v1",
        "mode": "plan",
        "message_count": 6,
        "messages": [
            {"role":"system","parts":[{"type":"text"}]},
            {"role":"user","parts":[{"type":"text"},{"type":"image"},{"type":"document"}]},
            {"role":"assistant","parts":[{"type":"reasoning"},{"type":"tool_call"},{"type":"step_meta"}]},
            {"role":"tool","parts":[{"type":"tool_result"}]},
            {"role":"assistant","parts":[{"type":"compaction"},{"type":"text"}]},
            {"role":"assistant","parts":[]}
        ]
    })
}

#[test]
fn sanitized_export_is_allowlisted_deterministic_and_not_importable() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let session = seed(&repo, "/private-workspace");
    let raw = export_session_json(&repo, &session).unwrap();
    for original in [
        "private-workspace",
        "private-title",
        "private-model",
        "private-key",
        "private-value",
        "private-signature",
        "private-call",
        "private-output",
        "private-summary",
        "private-step-model",
        "cHJpdmF0ZS1pbWFnZQ==",
        "JVBERi1wcml2YXRl",
        "cHJpdmF0ZS10b29s",
        &session.id.to_string(),
        &session.parent_id.unwrap().to_string(),
    ] {
        assert!(raw.contains(original), "fixture missing {original}");
    }
    let (summary, count) = export_sanitized_session_json(&repo, &session).unwrap();
    assert_eq!(count, 6);
    assert_eq!(
        serde_json::from_str::<Value>(&summary).unwrap(),
        expected_summary()
    );
    assert!(summary.ends_with('\n'));
    assert!(!summary.contains("private"));
    assert!(parse_session_import(&summary).is_err());
    assert_eq!(
        (summary, count),
        export_sanitized_session_json(&repo, &session).unwrap()
    );
    assert_eq!(raw, export_session_json(&repo, &session).unwrap());

    let empty = repo
        .create_session(&NewSession::new("private-empty", "private-empty"))
        .unwrap();
    let (summary, count) = export_sanitized_session_json(&repo, &empty).unwrap();
    assert_eq!(count, 0);
    assert_eq!(
        serde_json::from_str::<Value>(&summary).unwrap(),
        json!({
            "sanitized":true, "format":"sanitized_session_summary_v1", "mode":"build",
            "message_count":0, "messages":[]
        })
    );
    assert!(parse_session_import(&summary).is_err());
}

#[test]
fn both_cli_export_spellings_keep_file_and_console_sanitized() {
    let root = TempDir::new().unwrap();
    let folder = root.path();
    let workspace = folder.join("private-workspace");
    std::fs::create_dir(&workspace).unwrap();
    let paths = ConfigPaths::from_roots(
        folder.join("config"),
        folder.join("data"),
        canonicalize_workspace(&workspace).unwrap(),
    );
    let repo = SqliteRepository::open(database_path(&paths)).unwrap();
    let session = seed(&repo, &normalize_path(&paths.workspace_root));
    let id = session.id.to_string();
    let (expected, _) = export_sanitized_session_json(&repo, &session).unwrap();
    let raw = export_session_json(&repo, &session).unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .args(args)
            .current_dir(&workspace)
            .env("XDG_CONFIG_HOME", folder.join("config"))
            .env("XDG_DATA_HOME", folder.join("data"))
            .env("XDG_STATE_HOME", folder.join("state"))
            .env("HOME", folder)
            .env("USERPROFILE", folder)
            .env("APPDATA", folder.join("config"))
            .env("LOCALAPPDATA", folder.join("data"))
            .output()
            .unwrap()
    };
    let run = |args: &[&str]| {
        let output = invoke(args);
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(run(&["export", &id]), raw);
    assert_eq!(run(&["export", &id, "--sanitize"]), expected);
    assert_eq!(
        run(&[
            "session",
            "export",
            "--session",
            &id,
            "--sanitize",
            "--json"
        ]),
        expected
    );

    let file = "private-destination.json";
    let confirmation = run(&[
        "export",
        "--session",
        &id,
        "--sanitize",
        "-o",
        file,
        "--json",
    ]);
    assert_eq!(
        serde_json::from_str::<Value>(&confirmation).unwrap(),
        json!({"sanitized":true, "messages":6, "bytes": expected.len()})
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join(file)).unwrap(),
        expected
    );
    let duplicate = invoke(&["session", "export", &id, "--sanitize", "-o", file]);
    assert_eq!(duplicate.status.code(), Some(1));
    assert!(duplicate.stdout.is_empty());
    let error = String::from_utf8(duplicate.stderr).unwrap();
    assert!(error.contains("already exists") && !error.contains("private-"));
    assert_eq!(
        std::fs::read_to_string(workspace.join(file)).unwrap(),
        expected
    );
    std::fs::remove_file(workspace.join(file)).unwrap();
    let human = run(&["session", "export", &id, "--sanitize", "-o", file]);
    assert_eq!(human.trim(), "Exported sanitized summary (6 messages).");
    assert_eq!(
        std::fs::read_to_string(workspace.join(file)).unwrap(),
        expected
    );
    assert_eq!(run(&["session", "export", &id]), raw);
}

#[test]
fn sanitized_shape_does_not_require_a_transferable_session_or_reveal_recording_metadata() {
    use opencode_storage::repository::SessionExportHistory;

    const LIMIT: usize = 32 * 1024 * 1024;
    let root = TempDir::new().unwrap();
    let repo = SqliteRepository::open(root.path().join("shape.sqlite")).unwrap();
    let row = repo
        .create_session(&NewSession::new("private-project", "private-model"))
        .unwrap();
    // One synthetic audio clip repeated across messages exceeds the total
    // transfer cap. Keep the fixture itself much smaller than its transcript.
    let mut wave = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0".to_vec();
    let size = 1024 * 1024;
    wave.resize(size, 0);
    wave[4..8].copy_from_slice(&u32::try_from(size - 8).unwrap().to_le_bytes());
    wave[40..44].copy_from_slice(&u32::try_from(size - 44).unwrap().to_le_bytes());
    let data = opencode_core::encode_base64(&wave);
    let part = MessagePart::recording("audio/wav", &data, Some("private.wav".into()));
    for seq in 0..25 {
        repo.append_message(&Message::new(row.id, Role::User, vec![part.clone()], seq))
            .unwrap();
    }
    repo.append_message(&Message::new(
        row.id,
        Role::Assistant,
        vec![MessagePart::ProviderReplay(opencode_core::ProviderReplay {
            provider: "provider".into(),
            data: json!({"private":"unavailable"}),
        })],
        26,
    ))
    .unwrap();
    let row = repo.get_session(row.id).unwrap().unwrap();
    assert!(matches!(
        repo.session_export_history(&row, Some(LIMIT)).unwrap(),
        Some(SessionExportHistory::TooLarge)
    ));
    let (text, count) = export_sanitized_session_json(&repo, &row).unwrap();
    let mut expected = vec![json!({"role":"user","parts":[{"type":"recording"}]}); 25];
    expected.push(json!({"role":"assistant","parts":[]}));
    assert_eq!(count, 26);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({
            "sanitized":true, "format":"sanitized_session_summary_v1", "mode":"build",
            "message_count":26, "messages":expected
        })
    );
    assert!(text.len() < 4096);
    assert!(!text.contains(&data[..20]));
    for stale in [
        SessionRecord {
            workspace_path: "other".into(),
            ..row.clone()
        },
        SessionRecord {
            created_at: row.created_at + 1,
            ..row.clone()
        },
        SessionRecord {
            title: "private-stale".into(),
            ..row.clone()
        },
        SessionRecord {
            mode: AgentMode::Plan,
            ..row.clone()
        },
    ] {
        let error = export_sanitized_session_json(&repo, &stale)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Could not read the session for a sanitized summary."));
        assert!(!error.contains("private"));
    }
}

#[test]
fn opencode_transfer_omits_hidden_content_and_the_sanitized_copy_is_importable_without_any_source_values(
) {
    let root = TempDir::new().unwrap();
    let folder = root.path();
    let workspace = folder.join("private-workspace");
    std::fs::create_dir(&workspace).unwrap();
    let paths = ConfigPaths::from_roots(
        folder.join("config"),
        folder.join("data"),
        canonicalize_workspace(&workspace).unwrap(),
    );
    let repo = SqliteRepository::open(database_path(&paths)).unwrap();
    let session = seed(&repo, &normalize_path(&paths.workspace_root));
    let id = session.id.to_string();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .args(args)
            .current_dir(&workspace)
            .env("XDG_CONFIG_HOME", folder.join("config"))
            .env("XDG_DATA_HOME", folder.join("data"))
            .env("XDG_STATE_HOME", folder.join("state"))
            .env("HOME", folder)
            .env("USERPROFILE", folder)
            .env("APPDATA", folder.join("config"))
            .env("LOCALAPPDATA", folder.join("data"))
            .output()
            .unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        assert!(output.stdout.ends_with(b"\n") && output.stdout.starts_with(b"{\n  \"info\""));
        String::from_utf8(output.stdout).unwrap()
    };
    let text = run(&["session", "export", &id, "--to-opencode"]);
    let json: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["info"]["title"], "private-title");
    assert_eq!(json["messages"].as_array().unwrap().len(), 2);
    assert_eq!(json["messages"][0]["text"], "private-prompt");
    assert_eq!(
        json["messages"][1]["content"],
        json!([{"type":"text","text":"private-answer"}])
    );
    assert_eq!(
        json["messages"][1]["model"],
        json!({"id":"unspecified","providerID":"local"})
    );
    for forbidden in [
        "private-model",
        "private-workspace",
        "private-instructions",
        "private-image",
        "private-document",
        "private-summary",
        "private-result",
        "private-tool",
        "cHJpdmF0",
        "JVBERi",
        "\"type\": \"reasoning\"",
        "tool_call",
        "tool_result",
        "signature",
        "parentID",
        "permissions",
        "file:",
    ] {
        assert!(!text.contains(forbidden), "{forbidden}");
    }
    let redacted = run(&["export", "-s", &id, "--sanitize", "--to-opencode"]);
    let masked: Value = serde_json::from_str(&redacted).unwrap();
    assert_eq!(masked["info"]["title"], "Redacted conversation");
    assert_eq!(masked["info"]["location"], json!({"directory":"/export"}));
    assert_eq!(masked["info"]["time"], json!({"created":0,"updated":4}));
    assert_ne!(json["info"]["id"], masked["info"]["id"]);
    let rows = masked["messages"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["text"], "[redacted: text, image, document]");
    assert_eq!(
        rows[1]["content"][0]["text"],
        "[redacted: reasoning, tool_call, step_meta]"
    );
    assert_eq!(
        rows[2]["content"][0]["text"],
        "[redacted: compaction, text]"
    );
    assert_eq!(rows[3]["content"][0]["text"], "[redacted]");
    for original in [
        "private",
        "cHJpdmF0",
        "JVBERi",
        "1234567",
        &id,
        &session.id.simple().to_string(),
        &session.created_at.to_string(),
    ] {
        assert!(!redacted.contains(original), "{original}");
    }
    for original in repo.load_messages(session.id).unwrap() {
        assert!(!redacted.contains(&original.id.simple().to_string()));
    }
    for (payload, count) in [(&text, 2), (&redacted, 4)] {
        let input = opencode_tui::cli::transfer::parse_opencode_text(payload).unwrap();
        assert_eq!(input.messages.len(), count);
        assert!(input.mode.is_none() && input.model_id.is_empty());
        assert!(input
            .messages
            .iter()
            .all(|m| matches!(m.parts.as_slice(), [MessagePart::Text { .. }])));
    }

    repo.append_message(&Message::text(
        session.id,
        Role::User,
        "<background-result>synthetic-job-data</background-result>",
        9988,
    ))
    .unwrap();
    let updated = run(&["export", &id, "--to-opencode"]);
    assert!(!updated.contains("synthetic-job-data"));
    assert_eq!(
        serde_json::from_str::<Value>(&updated).unwrap()["messages"],
        json["messages"]
    );
    let renewed = run(&["export", &id, "--to-opencode", "--sanitize"]);
    assert!(!renewed.contains("synthetic-job-data"));
    let renewed: Value = serde_json::from_str(&renewed).unwrap();
    assert_ne!(renewed["info"]["id"], masked["info"]["id"]);
    assert_ne!(renewed["messages"][0]["id"], rows[0]["id"]);
}
