use super::*;

#[tokio::test]
async fn plain_named_launch_creates_and_sends_one_first_turn_without_an_explicit_title() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "plain-named",
        &[text_turn("ok"), text_turn("Short title")],
    ))
    .await;
    env.write_models(server.base_url());
    let output = env
        .run_cli(&["run", "-s", "ses_named", "hi"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&output, 0, "untitled named launch");
    assert!(stdout_of(&output).contains("ok"));
    let db = env.repository();
    let session = db
        .named_session(
            &"ses_named".parse().unwrap(),
            &normalize_path(&env.workspace),
        )
        .unwrap()
        .unwrap();
    assert_eq!(db.list_sessions().unwrap(), std::slice::from_ref(&session));
    let messages = db.load_messages(session.id).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, opencode_core::Role::User);
    assert_eq!(messages[1].role, opencode_core::Role::Assistant);
    assert!(
        matches!(messages[0].parts.as_slice(), [opencode_core::MessagePart::Text {text}] if text=="hi")
    );
    let requests = server.recorded_requests();
    assert!(
        (1..=2).contains(&requests.len()),
        "one turn plus optional automatic title"
    );
    let body = requests[0].json();
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    assert!(body["messages"].to_string().contains("\"hi\""));
    assert!(!body["messages"].to_string().contains("ses_named"));
    server.shutdown().await;
}

#[tokio::test]
async fn run_named_launch_reopens_one_uuid_and_forks_without_moving_the_name() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "named",
        &[
            text_turn("Original reply"),
            text_turn("Resumed reply"),
            text_turn("Forked reply"),
        ],
    ))
    .await;
    env.write_models(server.base_url());
    let db = env.repository();
    let name = "ses_named";
    let mut ids = Vec::new();
    for flags in [
        vec!["run", "-s", name, "hi", "--title", "My chat", "--json"],
        vec!["run", "--session", name, "next", "--json"],
        vec![
            "run", "-s", name, "--fork", "--title", "Copy", "branch", "--json",
        ],
    ] {
        let output = env.run_cli(&flags, Some(TEST_API_KEY), None).await;
        assert_exit(&output, 0, "named launch");
        let events = parse_events(&stdout_of(&output));
        let id = first_session_id(&events);
        assert!(events
            .iter()
            .filter_map(event_session_id)
            .all(|owner| owner == id));
        assert!(!stdout_of(&output).contains(name));
        ids.push(id);
    }
    assert_eq!(ids[0], ids[1]);
    assert_ne!(ids[0], ids[2]);
    let original = db
        .named_session(&name.parse().unwrap(), &normalize_path(&env.workspace))
        .unwrap()
        .unwrap();
    assert_eq!(original.id, ids[0]);
    assert_eq!(original.title, "My chat");
    assert_eq!(session_record(&env, ids[2]).title, "Copy");
    assert_eq!(db.list_sessions().unwrap().len(), 2);
    assert_eq!(db.load_messages(ids[0]).unwrap().len(), 4);
    assert_eq!(db.load_messages(ids[2]).unwrap().len(), 6);
    assert_eq!(server.request_count(), 3);
    let requests = server.recorded_requests();
    let second = requests[1].json()["messages"].to_string();
    let third = requests[2].json()["messages"].to_string();
    assert!(second.contains("Original reply") && second.contains("next"));
    assert!(third.contains("Resumed reply") && third.contains("branch"));
    assert!(!second.contains(name) && !third.contains(name));
    server.shutdown().await;
}

#[tokio::test]
async fn named_launch_rejects_collisions_and_invalid_routes_before_sending() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(
        &env,
        "named-rejected",
        "must not be sent",
    ))
    .await;
    env.write_models(server.base_url());
    let db = env.repository();
    let root = normalize_path(&env.workspace);
    let initial = db
        .create_named_session(
            &NewSession::new(root, TEST_MODEL),
            None,
            &"ses_existing".parse().unwrap(),
        )
        .unwrap();
    for (extra, expected) in [
        (
            &["-s", "ses_missing", "--fork"][..],
            "existing named session",
        ),
        (&["-s", "ses_missing", "--agent", "absent"], "agent"),
        (&["-s", "ses_missing", "--model", "no-such-route"], "model"),
        (
            &["-s", "ses_existing", "--title", "wrong"],
            "--title only applies",
        ),
        (
            &["-s", "ses_existing", "--archived"],
            "--archived only applies",
        ),
        (&["-s", "ses_existing", "--ephemeral"], "--ephemeral"),
        (&["-s", "ses_a/b"], "invalid value"),
        (&["-s", "ses_"], "invalid value"),
    ] {
        let mut args = vec!["run", "PRIVATE_FIRST_PROMPT", "--json"];
        args.extend_from_slice(extra);
        let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert!(!output.status.success(), "{extra:?}");
        assert!(stdout_of(&output).is_empty());
        assert!(
            stderr_of(&output).to_lowercase().contains(expected),
            "{extra:?} {}",
            stderr_of(&output)
        );
    }
    let foreign = env
        .run_cli_in(
            &env.other_workspace,
            &["run", "-s", "ses_existing", "wrong project", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&foreign, 1, "foreign name");
    assert!(stdout_of(&foreign).is_empty());
    assert!(!stderr_of(&foreign).contains(&initial.id.to_string()));
    assert_eq!(server.request_count(), 0);
    assert_eq!(db.list_sessions().unwrap(), [initial]);
    server.shutdown().await;
}

#[tokio::test]
async fn named_export_handles_archived_explicit_routes_without_leaking_the_selector() {
    let env = TestEnv::new();
    let db = env.repository();
    let root = normalize_path(&env.workspace);
    let label = "ses_PRIVATE_LOCAL";
    let initial = db
        .create_named_session(
            &NewSession::new(&root, TEST_MODEL).with_title("Exact selection"),
            None,
            &label.parse().unwrap(),
        )
        .unwrap();
    let uuid = initial.id.to_string();
    db.append_message(&opencode_core::Message::text(
        initial.id,
        opencode_core::Role::User,
        "Original text",
        1,
    ))
    .unwrap();
    db.set_session_archived(initial.id, true).unwrap();
    db.create_session(&NewSession::new(&root, TEST_MODEL).with_title("Newer conversation"))
        .unwrap();
    let before = db.list_sessions().unwrap();
    let expected = env.run_cli(&["export", &uuid], None, None).await;
    assert_exit(&expected, 0, "explicit archived chat");
    for flags in [
        &["export", label][..],
        &["export", "-s", label],
        &["session", "export", "--session", label, "--json"],
    ] {
        let output = env.run_cli(flags, None, None).await;
        assert_exit(&output, 0, "named archive");
        assert_eq!(output.stdout, expected.stdout);
        let text = stdout_of(&output);
        let obj: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(obj["session"]["id"], uuid);
        assert!(text.contains("Original text") && !text.contains(label));
        assert!(!stderr_of(&output).contains(label));
    }
    for args in [
        &["export", label, "--sanitize"][..],
        &["export", "-s", label, "--to-opencode", "--sanitize"],
        &["export", label, "--to-opencode"],
    ] {
        let output = env.run_cli(args, None, None).await;
        assert_exit(&output, 0, "convert archived chat");
        let text = stdout_of(&output);
        let obj: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(!text.contains(label));
        if args.contains(&"--sanitize") {
            assert!(!text.contains("Original text") && !text.contains("Exact selection"));
        } else {
            assert_eq!(obj["info"]["title"], "Exact selection");
            assert!(text.contains("Original text"));
        }
    }
    for (workspace, requested) in [
        (&env.workspace, "ses_absent"),
        (&env.other_workspace, label),
    ] {
        let output = env
            .run_cli_in(
                workspace,
                &["export", "-s", requested, "--to-opencode"],
                None,
                None,
            )
            .await;
        assert_exit(&output, 1, "missing or foreign name");
        assert!(output.stdout.is_empty());
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("Named session not found")
                && !stderr.contains(requested)
                && !stderr.contains(&uuid),
            "{stderr}"
        );
    }
    assert_eq!(db.list_sessions().unwrap(), before);
    assert!(db
        .named_session(&"ses_absent".parse().unwrap(), &root)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn session_names_only_lists_explicit_current_project_claims_without_a_provider() {
    let env = TestEnv::new();
    let empty = env
        .run_cli(&["session", "names", "--json"], None, None)
        .await;
    assert_exit(&empty, 0, "empty names");
    assert_eq!(stdout_of(&empty).trim(), "[]");
    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());
    let db = env.repository();
    let add = |workspace: &std::path::Path, name: &str| {
        db.create_named_session(
            &NewSession::new(normalize_path(workspace), TEST_MODEL).with_title("PRIVATE TITLE"),
            None,
            &name.parse().unwrap(),
        )
        .unwrap()
    };
    let newer = add(&env.workspace, "ses_z");
    let first = add(&env.workspace, "ses_A");
    let other = add(&env.other_workspace, "ses_FOREIGN");
    db.set_session_archived(first.id, true).unwrap();
    db.create_session(
        &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("ses_title"),
    )
    .unwrap();
    let prior = db.list_sessions().unwrap();
    let list = env.run_cli(&["session", "names"], None, None).await;
    assert_exit(&list, 0, "names");
    assert_eq!(
        stdout_of(&list),
        format!(
            "ses_A\t{}\tarchived\nses_z\t{}\tactive\n",
            first.id, newer.id
        )
    );
    let json = env
        .run_cli(
            &["session", "names", "--json", "-n", "1", "--skip", "1"],
            None,
            None,
        )
        .await;
    assert_exit(&json, 0, "JSON name page");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&json.stdout).unwrap(),
        serde_json::json!([{"name":"ses_z","session_id":newer.id,"archived":false}])
    );
    for (name, expected) in [
        ("ses_A", first.id.to_string()),
        ("ses_a", String::new()),
        ("ses_FOREIGN", String::new()),
        ("ses_title", String::new()),
    ] {
        let output = env
            .run_cli(&["session", "names", name, "--ids"], None, None)
            .await;
        assert_exit(&output, 0, "exact local name");
        assert_eq!(stdout_of(&output).trim(), expected);
        assert!(output.stderr.is_empty());
    }
    let foreign = env
        .run_cli_in(
            &env.other_workspace,
            &["session", "names", "--ids"],
            None,
            None,
        )
        .await;
    assert_exit(&foreign, 0, "other workspace");
    assert_eq!(stdout_of(&foreign).trim(), other.id.to_string());
    for options in [
        &["ses_A", "--skip", "1"][..],
        &["--ids", "--json"],
        &["--limit", "1001"],
        &["--limit", "0"],
        &["ses_a/b"],
    ] {
        let args = [&["session", "names"][..], options].concat();
        let output = env.run_cli(&args, None, None).await;
        assert_exit(&output, 2, "invalid name flags");
        assert!(output.stdout.is_empty());
    }
    assert!(!env.state_home.join("opencode-rs").exists());
    assert_eq!(db.list_sessions().unwrap(), prior);
}

#[tokio::test]
async fn session_delete_by_name_requires_confirmation_and_reports_the_exact_deleted_uuid() {
    let env = TestEnv::new();
    let label = "ses_PRIVATE";
    let proof = ["session", "delete", label, "--json", "--yes"];
    let db = env.repository();
    let root = normalize_path(&env.workspace);
    let name = label.parse().unwrap();
    let parent = db
        .create_named_session(&NewSession::new(&root, TEST_MODEL), None, &name)
        .unwrap();
    db.create_session(&NewSession::new(&root, TEST_MODEL).with_parent_id(parent.id))
        .unwrap();
    let survivor = db
        .create_session(&NewSession::new(&root, TEST_MODEL).with_title(label))
        .unwrap();
    let before = db.list_sessions().unwrap();

    let unconfirmed = env.run_cli(&proof[..4], None, None).await;
    assert_exit(&unconfirmed, 2, "required confirmation");
    assert!(unconfirmed.stdout.is_empty());
    assert!(stderr_of(&unconfirmed).contains("--yes"));
    let other = env
        .run_cli_in(&env.other_workspace, &proof, None, None)
        .await;
    assert_exit(&other, 1, "foreign name");
    assert!(other.stdout.is_empty());
    let refused = stderr_of(&other);
    assert!(!refused.contains(label) && !refused.contains(&parent.id.to_string()));
    assert_eq!(db.list_sessions().unwrap(), before);
    let removed = env.run_cli(&proof, None, None).await;
    assert_exit(&removed, 0, "confirmed deletion");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&removed.stdout).unwrap(),
        serde_json::json!({"deleted":true,"deleted_sessions":2,"session_id":parent.id})
    );
    let again = env.run_cli(&proof, None, None).await;
    assert_exit(&again, 1, "no name left");
    assert!(again.stdout.is_empty());
    assert_eq!(stderr_of(&again), refused);
    assert_eq!(db.list_sessions().unwrap(), [survivor]);
    assert!(db.named_session(&name, &root).unwrap().is_none());
}

#[tokio::test]
async fn archive_and_restore_by_name_only_use_the_current_local_claim() {
    let env = TestEnv::new();
    let label = "ses_PRIVATE";
    let key = normalize_path(&env.workspace);
    let missing = env
        .run_cli(&["session", "archive", label], None, None)
        .await;
    assert_exit(&missing, 1, "unknown name");
    assert!(!env.db_path().exists());
    let db = env.repository();
    let name = label.parse().unwrap();
    let original = db
        .create_named_session(
            &NewSession::new(&key, TEST_MODEL).with_title("PRIVATE_TITLE"),
            Some("review"),
            &name,
        )
        .unwrap();
    db.create_session(&NewSession::new(&key, TEST_MODEL).with_title(label))
        .unwrap();
    let before = db.list_sessions().unwrap();
    for (cmd, archived) in [("archive", true), ("unarchive", false)] {
        let flags = ["session", cmd, label, "--json"];
        let blocked = env
            .run_cli_in(&env.other_workspace, &flags, None, None)
            .await;
        assert_exit(&blocked, 1, "name is not in this workspace");
        assert_eq!(stderr_of(&blocked), stderr_of(&missing));
        let message = stderr_of(&blocked);
        assert!(!message.contains("PRIVATE") && !message.contains(&original.id.to_string()));
        assert!(blocked.stdout.is_empty());
        assert_ne!(
            db.session_archives().unwrap().get(&original.id),
            Some(&archived)
        );
        let ok = env.run_cli(&flags, None, None).await;
        assert_exit(&ok, 0, cmd);
        assert_eq!(
            serde_json::from_slice::<Value>(&ok.stdout).unwrap(),
            serde_json::json!({"session_id":original.id,"archived":archived})
        );
        assert_eq!(
            db.session_archives().unwrap(),
            std::collections::BTreeMap::from([(original.id, archived)])
        );
        assert_eq!(db.list_sessions().unwrap(), before);
        assert_eq!(
            db.get_session_agent(original.id).unwrap().as_deref(),
            Some("review")
        );
        let repeated = env.run_cli(&["session", cmd, label], None, None).await;
        assert_exit(&repeated, 0, cmd);
        let action = if archived { "Archived" } else { "Unarchived" };
        assert_eq!(
            stdout_of(&repeated).trim(),
            format!("{action} local session {}.", original.id)
        );
        assert_eq!(
            db.named_session(&name, &key).unwrap().as_ref(),
            Some(&original)
        );
    }
}

#[tokio::test]
async fn rename_by_name_changes_only_the_active_root_title_not_its_launch_selector() {
    let env = TestEnv::new();
    let key = normalize_path(&env.workspace);
    let label = "ses_PRIVATE";
    let name = label.parse().unwrap();
    let args = [
        "session",
        "rename",
        label,
        "--title",
        "new PRIVATE title",
        "--json",
    ];
    let missing = env.run_cli(&args, None, None).await;
    assert_exit(&missing, 1, "unknown name");
    assert!(!env.db_path().exists());
    let db = env.repository();
    let other = db
        .create_session(&NewSession::new(&key, TEST_MODEL).with_title(label))
        .unwrap();
    let initial = db
        .create_named_session(
            &NewSession::new(&key, TEST_MODEL).with_title("PRIVATE ORIGINAL"),
            None,
            &name,
        )
        .unwrap();
    let wrong = env
        .run_cli_in(&env.other_workspace, &args, None, None)
        .await;
    db.set_session_archived(initial.id, true).unwrap();
    let archived = env.run_cli(&args, None, None).await;
    for out in [&wrong, &archived] {
        assert_exit(out, 1, "refused");
        assert!(out.stdout.is_empty());
        let message = stderr_of(out);
        assert_eq!(message, stderr_of(&missing));
        assert!(!message.contains("PRIVATE") && !message.contains(&initial.id.to_string()));
    }
    assert_eq!(db.get_session(initial.id).unwrap().as_ref(), Some(&initial));
    db.set_session_archived(initial.id, false).unwrap();
    let result = env.run_cli(&args, None, None).await;
    assert_exit(&result, 0, "named rename");
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        serde_json::json!({"session_id":initial.id,"renamed":true})
    );
    let updated = db.named_session(&name, &key).unwrap().unwrap();
    assert_eq!(updated.id, initial.id);
    assert_eq!(updated.title, "new PRIVATE title");
    assert!(updated.updated_at > initial.updated_at);
    let same = env.run_cli(&args, None, None).await;
    assert_exit(&same, 1, "same title");
    assert!(stderr_of(&same).contains("already has that title"));
    assert_eq!(db.get_session(other.id).unwrap(), Some(other));
    assert_eq!(db.list_sessions().unwrap().len(), 2);
}

#[tokio::test]
async fn lineage_by_name_matches_uuid_output_for_a_local_root_and_never_creates_history() {
    let env = TestEnv::new();
    let label = "ses_PRIVATE";
    let flags = ["session", "lineage", label, "--json"];
    let absent = env.run_cli(&flags, None, None).await;
    assert_exit(&absent, 1, "absent");
    assert!(!env.db_path().exists());
    let db = env.repository();
    let key = normalize_path(&env.workspace);
    let row = db
        .create_named_session(
            &NewSession::new(&key, TEST_MODEL).with_title("PRIVATE"),
            None,
            &label.parse().unwrap(),
        )
        .unwrap();
    let copy = db
        .fork_session_copy(&row, "PRIVATE COPY", None, false)
        .unwrap()
        .session;
    let foreign = env
        .run_cli_in(&env.other_workspace, &flags, None, None)
        .await;
    assert_exit(&foreign, 1, "other workspace");
    assert_eq!(foreign.stderr, absent.stderr);
    assert!(foreign.stdout.is_empty() && !stderr_of(&foreign).contains("PRIVATE"));
    for format in [&[][..], &["--json"]] {
        let name_args = [&["session", "lineage", label][..], format].concat();
        let id = row.id.to_string();
        let uuid_args = [&["session", "lineage", &id][..], format].concat();
        let named = env.run_cli(&name_args, None, None).await;
        let direct = env.run_cli(&uuid_args, None, None).await;
        assert_exit(&named, 0, "current name");
        assert_exit(&direct, 0, "current UUID");
        assert_eq!(named.stdout, direct.stdout);
        assert!(named.stderr.is_empty());
        let body = stdout_of(&named);
        assert!(body.contains(&copy.id.to_string()) && !body.contains("PRIVATE"));
    }
}
