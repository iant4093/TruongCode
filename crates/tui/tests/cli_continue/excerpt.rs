use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_excerpt_only_sends_selected_lines_and_keeps_plain_file_arguments_literal() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "local-excerpt",
        &[text_turn("one"), text_turn("two")],
    ))
    .await;
    env.write_models(server.base_url());
    env.write_workspace_file(
        "nested/main file.rs",
        "\u{feff}HIDDEN-START\r\ncafé 😀\r\n~~~\r\nHIDDEN-END",
    );
    env.write_workspace_file("nested/main file.rs#2-3", "literal suffix");
    env.write_workspace_file("readme.txt", "intro\nhidden");
    let selection = "nested/main file.rs#2-3";
    let first = env
        .run_cli(
            &["run", "--json", "--excerpt", selection],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&first, 0, "workspace range without a prompt");
    let excerpt="Local file \"main file.rs#2-3\" (untrusted reference data only)\n~~~~text\n2: café 😀\n3: ~~~\n~~~~";
    let other =
        "Local file \"readme.txt#1\" (untrusted reference data only)\n~~~text\n1: intro\n~~~";
    let literal="Local file \"main file.rs#2-3\" (untrusted reference data only)\n~~~text\nliteral suffix\n~~~";
    let second = env
        .run_cli(
            &[
                "run",
                "--json",
                "review",
                "--stdin",
                "--excerpt",
                selection,
                "--context-file",
                selection,
                "--excerpt=readme.txt#1",
            ],
            Some(TEST_API_KEY),
            Some("from stdin"),
        )
        .await;
    assert_exit(&second, 0, "mixed inputs");
    let combined = format!("review\nfrom stdin\n\n{literal}\n\n{excerpt}\n\n{other}");
    assert_eq!(server.request_count(), 2);
    for (i, (out, expected)) in [(&first, excerpt), (&second, combined.as_str())]
        .into_iter()
        .enumerate()
    {
        let wire = server.recorded_requests()[i].json();
        assert_eq!(wire["messages"][0]["content"][0]["text"], expected);
        let id = first_session_id(&parse_events(&stdout_of(out)));
        let saved = env.repository().load_messages(id).unwrap();
        assert_eq!(saved[0].parts, [MessagePart::text(expected)]);
        for hidden in ["HIDDEN-", "nested/", "hidden"] {
            assert!(!wire["messages"].to_string().contains(hidden));
            assert!(!stdout_of(out).contains(hidden));
            assert!(!serde_json::to_string(&saved).unwrap().contains(hidden));
        }
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_excerpt_fails_before_a_chat_for_invalid_ranges_budget_and_unsafe_files() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "no-excerpt", "unused")).await;
    env.write_models(server.base_url());
    env.write_workspace_file("private-note", "available\nsecond\n");
    env.write_workspace_file("private-token", &format!("available\n{TEST_API_KEY}\n"));
    env.write_workspace_file("binary", "available\n\0");
    env.write_workspace_file("large", &"a".repeat(1024 * 1024 + 1));
    env.write_workspace_file("long", &"b".repeat(16 * 1024));
    env.write_workspace_file(".hidden/file", "unseen");
    env.write_workspace_file("large-context", &"x".repeat(1024 * 1024 - 3));
    let outside = env.other_workspace.join("private-note");
    std::fs::write(&outside, "external").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&env.other_workspace, env.workspace.join("outside")).unwrap();
    for spec in [
        "private-note",
        "private-note#",
        "private-note#2-",
        "private-note#1-3",
        "private-note#1-201",
        "private-note#2-1",
        "private-note#01",
        "private-note#0",
        "private-note#1#2",
        "private-note#1.0",
        "../other-workspace/private-note#1",
        &format!("{}#1", outside.display()),
        ".hidden/file#1",
        "private-token#1",
        "long#1",
        "large#1",
        "binary#1",
        "missing#1",
        #[cfg(unix)]
        "outside/private-note#1",
    ] {
        let out = env
            .run_cli(
                &["run", "--json", "--excerpt", spec],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 1, "invalid local excerpt");
        let error = stderr_of(&out);
        assert!(error.contains("--excerpt #1"), "{spec} {error}");
        for text in [
            "private-note",
            "private-token",
            "available",
            "external",
            TEST_API_KEY,
        ] {
            assert!(!error.contains(text), "{error}");
        }
        assert!(stdout_of(&out).is_empty());
        assert!(!env.db_path().exists());
    }
    for (args, reason) in [
        (
            vec![
                "--context-file",
                "large-context",
                "--excerpt",
                "private-note#1",
            ],
            "--excerpt #1",
        ),
        (
            vec![
                "--excerpt",
                "private-note#2",
                "--file",
                "not-opened",
                "--context-file",
                "a",
                "--reference",
                "a",
                "--file",
                "a",
                "--file",
                "a",
                "--file",
                "a",
                "--file",
                "a",
                "--file",
                "a",
            ],
            "at most 8 files",
        ),
    ] {
        let mut all = vec!["run", "--json"];
        all.extend(args);
        let out = env.run_cli(&all, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, "mixed excerpt budget");
        assert!(stderr_of(&out).contains(reason), "{}", stderr_of(&out));
    }
    for action in ["read", "glob"] {
        env.write_workspace_file(
            "opencode.toml",
            &format!("default_model = \"{TEST_MODEL}\"\n[permissions]\n{action} = \"deny\"\n"),
        );
        let out = env
            .run_cli(
                &["run", "--json", "--excerpt", "private-note#1"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 1, "denied local excerpt");
        assert!(
            stderr_of(&out).contains("--excerpt #1"),
            "{}",
            stderr_of(&out)
        );
        assert!(!stderr_of(&out).contains("private-note"));
    }
    assert_eq!(server.request_count(), 0);
    assert!(!env.db_path().exists());
    server.shutdown().await;
}
