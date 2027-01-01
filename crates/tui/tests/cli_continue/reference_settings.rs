//! Explicit CLI edits use the desktop's trusted global reference writer.
use super::*;
use std::fs;

// Default temporary directories begin with a dot. Named reference
// registration checks every ancestor, including the workspace's parent.
fn visible_workspace() -> TestEnv {
    TestEnv::under(
        tempfile::Builder::new()
            .prefix("tc-refs-")
            .tempdir()
            .unwrap(),
    )
}

#[tokio::test]
async fn reference_settings_refuse_a_visible_leaf_under_a_hidden_parent() {
    let env = TestEnv::under(
        tempfile::Builder::new()
            .prefix(".hidden-refs-")
            .tempdir()
            .unwrap(),
    );
    env.write_models("http://127.0.0.1:1");
    env.write_workspace_file("public/readme", "text");
    let output = env
        .run_cli(
            &["references", "add", "books", "public", "--global"],
            None,
            None,
        )
        .await;
    assert_exit(&output, 1, "hidden ancestor");
    assert!(stderr_of(&output).contains("Choose a visible local folder without links."));
    assert!(!global_path(&env).exists());
    assert!(!env.db_path().exists());
}

fn global_path(env: &TestEnv) -> PathBuf {
    env.config_home.join("opencode-rs/config.toml")
}

#[tokio::test]
async fn reference_settings_register_list_attach_and_forget_without_touching_the_directory() {
    let env = visible_workspace();
    env.write_project_config("allow");
    let path = global_path(&env);
    let original = format!(
        "# keep this comment\n{}\n[references]\n",
        fs::read_to_string(&path).unwrap()
    );
    fs::write(&path, &original).unwrap();
    let project = fs::read(&env.config_path).unwrap();
    let folder = env.other_workspace.join("Useful notes");
    fs::create_dir(&folder).unwrap();
    let file = folder.join("welcome.txt");
    fs::write(&file, "selected sentence\n").unwrap();
    let server = MockCassetteServer::start(one_text_cassette(&env, "alias-global", "Done.")).await;
    env.write_models(server.base_url());
    for args in [
        vec![
            "references",
            "add",
            "shared",
            "../other-workspace/Useful notes",
            "--global",
            "--json",
        ],
        vec!["references", "--json", "list"],
        vec!["references", "--json"],
    ] {
        let out = env.run_cli(&args, None, None).await;
        assert_exit(&out, 0, "reference setting");
        let text = stdout_of(&out);
        assert!(!text.contains("Useful notes") && !text.contains("other-workspace"));
        let receipt: Value = serde_json::from_str(&text).unwrap();
        if args.contains(&"add") {
            assert_eq!(receipt, json!({"action":"added","scope":"global"}));
        } else {
            assert_eq!(
                receipt,
                json!({"references":[{"name":"shared","scope":"global","description":null}],"omitted":0})
            );
        }
        assert!(!env.db_path().exists());
        assert!(stderr_of(&out).is_empty());
        assert_eq!(server.request_count(), 0);
    }
    let added = fs::read_to_string(&path).unwrap();
    assert!(added.starts_with(&original));
    let attach = env
        .run_cli(
            &[
                "run",
                "--json",
                "--reference",
                "shared/welcome.txt",
                "summarize",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&attach, 0, "attach from saved reference");
    let wire = server.recorded_requests()[0].json()["messages"].to_string();
    assert!(wire.contains("selected sentence"));
    assert!(!wire.contains("Useful notes") && !wire.contains("other-workspace"));
    let remove = env
        .run_cli(
            &["references", "--json", "remove", "shared", "--global"],
            None,
            None,
        )
        .await;
    assert_exit(&remove, 0, "forget alias");
    assert_eq!(
        serde_json::from_str::<Value>(&stdout_of(&remove)).unwrap(),
        json!({"action":"removed","scope":"global"})
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(fs::read(&env.config_path).unwrap(), project);
    assert_eq!(fs::read_to_string(&file).unwrap(), "selected sentence\n");
    assert_eq!(server.request_count(), 1);
    server.shutdown().await;
}

#[tokio::test]
async fn reference_settings_reject_ambiguous_or_untrusted_edits_before_opening_a_chat() {
    let env = visible_workspace();
    configured_references(&env);
    env.write_models("http://127.0.0.1:1");
    env.write_workspace_file("public/guide", "demo");
    env.write_workspace_file(".hidden/secret", "private");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&env.other_workspace, env.workspace.join("alias")).unwrap();
    let path = global_path(&env);
    let before = fs::read(&path).unwrap();
    let project = fs::read(&env.config_path).unwrap();
    for args in [
        vec!["add", "guide", "public"],
        vec!["remove", "manual"],
        vec!["add", "guide", ".hidden", "--global"],
        vec!["add", "guide", "alias", "--global"],
        vec!["add", "guide", "public/../public", "--global"],
        vec!["add", "guide", "public/guide", "--global"],
        vec![
            "add",
            "guide",
            "https://example.invalid/private",
            "--global",
        ],
        vec!["add", "HELP", "public", "--global"],
        vec!["add", "api", "public", "--global"],
        vec!["add", "manual", "public", "--global"],
        vec!["add", "remote", "public", "--global"],
        vec!["add", TEST_API_KEY, "public", "--global"],
        vec!["remove", "api", "--global"],
        vec!["remove", "help", "--global"],
        vec!["remove", "manual", "--global"],
        vec!["remove", "remote", "--global"],
        vec!["remove", "missing", "--global"],
    ] {
        let mut full = vec!["references"];
        full.extend(&args);
        let output = env.run_cli(&full, Some(TEST_API_KEY), None).await;
        assert!(!output.status.success(), "{full:?}");
        assert!(stdout_of(&output).is_empty());
        let err = stderr_of(&output);
        for private in [
            TEST_API_KEY,
            ".hidden",
            "example.invalid",
            "other-workspace",
        ] {
            assert!(!err.contains(private), "{err}");
        }
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read(&env.config_path).unwrap(), project);
    }
    for denied in ["read", "glob"] {
        env.write_workspace_file(
            "opencode.toml",
            &format!("[permissions]\n{denied}='deny'\n"),
        );
        let output = env
            .run_cli(
                &["references", "add", "guide", "./public", "--global"],
                None,
                None,
            )
            .await;
        assert_exit(&output, 1, "denied folder");
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    assert!(!env.db_path().exists());
}

#[tokio::test]
async fn reference_settings_remove_only_the_visible_name_even_after_its_folder_disappears() {
    let env = visible_workspace();
    env.write_models("http://127.0.0.1:1");
    let folder = env.workspace.join("public");
    fs::create_dir(&folder).unwrap();
    let add = env
        .run_cli(
            &[
                "references",
                "add",
                "books",
                folder.to_str().unwrap(),
                "--global",
            ],
            None,
            None,
        )
        .await;
    assert_exit(&add, 0, "absolute folder before setup");
    assert!(!stdout_of(&add).contains("public"));
    fs::remove_dir(&folder).unwrap();
    let remove = env
        .run_cli(&["references", "remove", "books", "--global"], None, None)
        .await;
    assert_exit(&remove, 0, "remove absent folder");
    assert!(!fs::read_to_string(global_path(&env))
        .unwrap()
        .contains("books"));
    assert!(!folder.exists());
    assert!(!env.db_path().exists());
}
