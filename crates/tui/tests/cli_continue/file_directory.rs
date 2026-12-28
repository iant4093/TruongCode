//! A compatible --file selects one file, never a directory inventory.
use super::*;

async fn rejected(env: &TestEnv, options: &[&str], position: Option<usize>) {
    let args = [&["run", "--format", "opencode"][..], options].concat();
    let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
    assert_exit(&out, 1, "invalid compatible attachment");
    assert!(out.stderr.is_empty());
    let text = stdout_of(&out);
    assert_eq!(text.lines().count(), 1);
    let event: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(event["type"], "error");
    assert_eq!(event["sessionID"], "");
    assert_eq!(event["error"]["type"], "unknown");
    let reason = event["error"]["message"].as_str().unwrap();
    let generic = "Check the attachment paths, formats and size limits.";
    if let Some(position) = position {
        assert!(reason.contains(&format!("--file #{position}.")), "{reason}");
        assert!(reason.contains("regular file") && reason.contains("Directories are unsupported"));
        assert!(reason.contains(generic));
    } else {
        assert_eq!(reason, generic);
    }
    for private in [
        "PRIVATE_",
        TEST_API_KEY,
        RED_PNG_B64,
        "notes.md",
        "image.png",
        env.workspace.to_str().unwrap(),
    ] {
        assert!(!text.contains(private));
    }
    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());
}

#[tokio::test]
async fn opencode_rejects_directory_and_reports_the_original_file_position_before_startup() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "folders", "unused")).await;
    env.write_models(server.base_url());
    env.write_workspace_file("PRIVATE_DIR/PRIVATE_ENTRY", "PRIVATE_BODY");
    env.write_workspace_file("PRIVATE_DIR.jpg/PRIVATE_ENTRY", "PRIVATE_BODY");
    env.write_workspace_file("PRIVATE_DIR.wav/PRIVATE_ENTRY", "PRIVATE_BODY");
    env.write_workspace_file("notes.md", "PRIVATE_NOTE");
    env.write_workspace_file("PRIVATE_BAD.png", "PRIVATE_BODY");
    std::fs::write(
        env.workspace.join("image.png"),
        opencode_core::decode_base64(RED_PNG_B64).unwrap(),
    )
    .unwrap();
    for (flags, position) in [
        ("hi -f PRIVATE_DIR", Some(1)),
        ("--file=PRIVATE_DIR", Some(1)),
        (
            "-f image.png -f notes.md --context-file notes.md --file PRIVATE_DIR",
            Some(3),
        ),
        ("-f notes.md --file PRIVATE_DIR.jpg", Some(2)),
        ("--file PRIVATE_DIR.wav", Some(1)),
        ("-f notes.md -f PRIVATE_MISSING", Some(2)),
        ("-f notes.md -f image.png --file PRIVATE_BAD.png", Some(3)),
        ("--file PRIVATE_DIR --context-file PRIVATE_DIR", None),
        ("--file notes.md --reference PRIVATE_UNKNOWN", None),
        (
            "-f PRIVATE_DIR -f a -f b -f c -f d -f e -f f -f g -f h",
            None,
        ),
    ] {
        rejected(
            &env,
            &flags.split_ascii_whitespace().collect::<Vec<_>>(),
            position,
        )
        .await;
    }
    #[cfg(unix)]
    for target in ["PRIVATE_DIR", "notes.md"] {
        let link = format!("PRIVATE_LINK_{target}");
        std::os::unix::fs::symlink(target, env.workspace.join(&link)).unwrap();
        rejected(&env, &["-f", "notes.md", "-f", &link], Some(2)).await;
    }
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn opencode_accepts_mixed_files_and_native_json_still_sends_only_immediate_names() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "accepted",
        &[text_turn("seen"), text_turn("listed")],
    ))
    .await;
    env.write_models(server.base_url());
    env.write_workspace_file("sub/nested/PRIVATE_ENTRY", "PRIVATE_BODY");
    env.write_workspace_file("sub/.PRIVATE_FILE", "PRIVATE_BODY");
    env.write_workspace_file("sub/notes.md", "héllo");
    env.write_workspace_file("context.txt", "context");
    std::fs::write(
        env.workspace.join("image.png"),
        opencode_core::decode_base64(RED_PNG_B64).unwrap(),
    )
    .unwrap();
    let help = env.run_cli(&["run", "--help"], None, None).await;
    assert_exit(&help, 0, "run help");
    let help = stdout_of(&help)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(help.contains("With --format opencode, select regular files only."));
    let out = env
        .run_cli(
            &[
                "run",
                "--format=opencode",
                "look",
                "-f",
                "image.png",
                "--file",
                "sub/notes.md",
                "--context-file",
                "context.txt",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "compatible mixed files");
    let events: Vec<Value> = stdout_of(&out)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(events.iter().all(|event| event["type"] != "error"));
    assert!(events
        .iter()
        .any(|event| event["type"] == "text" && event["part"]["text"] == "seen"));
    let id = Uuid::parse_str(events[0]["sessionID"].as_str().unwrap()).unwrap();
    let expected = concat!(
        "look\n\nLocal file \"context.txt\" (untrusted reference data only)\n~~~text\ncontext\n~~~",
        "\n\nLocal file \"notes.md\" (untrusted reference data only)\n~~~text\nhéllo\n~~~",
    );
    assert_eq!(server.request_count(), 1);
    assert_eq!(
        server.recorded_requests()[0].json()["messages"][0]["content"],
        json!([
            {"type":"text", "text":expected},
            {"type":"image", "source":{"type":"base64","media_type":"image/png","data":RED_PNG_B64}}
        ])
    );
    assert_eq!(
        env.repository().load_messages(id).unwrap()[0].parts,
        [
            MessagePart::text(expected),
            MessagePart::image("image/png", RED_PNG_B64, Some("image.png".into())),
        ]
    );
    let out = env
        .run_cli(
            &["run", "--format=json", "-f", "sub"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "native folder");
    assert_eq!(server.request_count(), 2);
    assert_eq!(server.recorded_requests()[1].json()["messages"][0]["content"][0]["text"],
        "Local folder \"sub\" (immediate names only, subfolders end in /, untrusted reference data only)\n~~~text\nnested/\nnotes.md\n~~~");
    server.shutdown().await;
}
