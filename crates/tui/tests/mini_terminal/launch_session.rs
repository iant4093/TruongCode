use super::*;

fn saved(root: &Path, mode: &str) -> (Command, SqliteRepository, uuid::Uuid) {
    let (cmd, old) =
        Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
    let paths =
        ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    (cmd, db, old)
}

#[test]
fn terminal_continue_opens_the_newest_active_root_chat_without_mutating_a_newer_worker_or_archive()
{
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, old) = saved(dir.path(), mode);
        let base = db.get_session(old).unwrap().unwrap();
        let add = |data: NewSession, answer: &str, time: i64| {
            let session = db.create_session(&data).unwrap();
            db.append_message(&Message::text(session.id, Role::Assistant, answer, time))
                .unwrap();
            session.id
        };
        let next = || NewSession::new(&base.workspace_path, "fixture");
        let stamp = base.updated_at + 100;
        let active = add(next().with_title("Write docs"), "ACTIVE_ROOT_ANSWER", stamp);
        let worker = add(
            next().with_title("private worker").with_parent_id(active),
            "WORKER_ANSWER",
            stamp + 1,
        );
        let archive = add(
            next().with_title("private archive"),
            "ARCHIVED_ANSWER",
            stamp + 2,
        );
        db.set_session_archived(archive, true).unwrap();
        let ids = [old, active, worker, archive];
        let before = ids.map(|id| db.load_messages(id).unwrap());
        cmd.arg("--continue");
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.check(
            &mut term,
            &["ACTIVE_ROOT_ANSWER", "fixture"],
            &["WORKER_ANSWER", "ARCHIVED_ANSWER", "RECENT_REPLY"],
        );
        term.shutdown();
        assert_eq!(db.list_sessions().unwrap().len(), 4);
        assert_eq!(ids.map(|id| db.load_messages(id).unwrap()), before);
        assert_eq!(db.session_archives().unwrap().get(&archive), Some(&true));
        assert!(!Pty::primary(&term.bytes).contains("ACTIVE_ROOT_ANSWER"));
    }
}

#[test]
fn terminal_session_fork_opens_a_copy_and_keeps_both_ids_off_the_primary_screen() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, old) = saved(dir.path(), mode);
        let before = db.load_messages(old).unwrap();
        cmd.args(["--session", &old.to_string(), "--fork"]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(
            &mut term,
            &[
                "RECENT_REPLY",
                "Fork created. This chat has its own history.",
            ],
        );
        term.shutdown();
        let sessions = db.list_sessions().unwrap();
        assert_eq!(sessions.len(), 2);
        let child = sessions.iter().find(|s| s.id != old).unwrap();
        assert_eq!(child.title, "private_title (fork)");
        let cloned = db.load_messages(child.id).unwrap();
        assert_eq!(before.len(), cloned.len());
        for (prior, copied) in before.iter().zip(&cloned) {
            assert_eq!(prior.parts, copied.parts);
            assert_eq!(prior.role, copied.role);
            assert_ne!(prior.id, copied.id);
            assert_eq!(copied.session_id, child.id);
        }
        assert_eq!(db.load_messages(old).unwrap(), before);
        let outside = Pty::primary(&term.bytes);
        for value in [
            "Forked session",
            "Fork created",
            "private_title",
            "RECENT_REPLY",
            &old.to_string(),
            &child.id.to_string(),
        ] {
            assert!(!outside.contains(value));
        }
    }
}

#[test]
fn terminal_missing_saved_model_is_explained_privately_but_an_invalid_explicit_model_stops_at_launch(
) {
    for mode in ["tui", "mini"] {
        for explicit in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (mut cmd, db, old) = saved(dir.path(), mode);
            let missing = "missing-private-model";
            db.update_session_model(old, missing).unwrap();
            let before = db.load_messages(old).unwrap();
            cmd.args(["--session", &old.to_string()]);
            if explicit {
                cmd.args(["--model", missing]);
            }
            let mut term = Pty::attach(cmd, false);
            if explicit {
                wait_for_export_exit(&mut term, 1);
                let text = String::from_utf8_lossy(&term.bytes);
                assert!(!text.contains(ENTER));
                assert!(text.contains("error:") && text.contains(missing), "{text}");
                assert_eq!(db.get_session(old).unwrap().unwrap().model_id, missing);
            } else {
                let mut screen = WorkbenchScreen::new();
                screen.wait(
                    &mut term,
                    &[
                        "RECENT_REPLY",
                        "fixture",
                        "The saved model",
                        "missing-private-model",
                        "no longer available",
                    ],
                );
                term.shutdown();
                assert_eq!(db.get_session(old).unwrap().unwrap().model_id, "fixture");
                assert!(!Pty::primary(&term.bytes).contains(missing));
            }
            assert_eq!(db.list_sessions().unwrap().len(), 1);
            assert_eq!(db.load_messages(old).unwrap(), before);
        }
    }
}

#[test]
fn terminal_missing_saved_model_and_stale_agent_are_private_on_both_screens() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, old) = saved(dir.path(), mode);
        db.update_session_model(old, format!("missing-{KEY}"))
            .unwrap();
        db.set_session_agent(old, Some("STALE_LABEL\u{2028}SECOND_LINE"))
            .unwrap();
        let before = db.load_messages(old).unwrap();
        cmd.args(["--session", &old.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.check(
            &mut term,
            &[
                "RECENT_REPLY",
                "fixture",
                "The saved model [hidden]",
                "no longer loaded",
            ],
            &[KEY, "STALE_LABEL", "SECOND_LINE"],
        );
        term.shutdown();
        let all = String::from_utf8_lossy(&term.bytes);
        for private in [KEY, "STALE_LABEL", "SECOND_LINE", "\u{2028}"] {
            assert!(!all.contains(private));
        }
        assert!(!Pty::primary(&term.bytes).contains("The saved model"));
        assert_eq!(db.get_session(old).unwrap().unwrap().model_id, "fixture");
        assert!(db.get_session_agent(old).unwrap().is_none());
        assert_eq!(db.load_messages(old).unwrap(), before);
        assert_eq!(db.list_sessions().unwrap().len(), 1);
    }
}

#[test]
fn terminal_broken_saved_provider_stops_before_opening_or_forking_the_private_screen() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, id) = saved(dir.path(), mode);
        let path = dir.path().join("models.toml");
        let mut models = fs::read_to_string(&path).unwrap();
        models.push_str("\n[[models]]\nid = 'old-route'\nprovider = 'PRIVATE_PROVIDER'\ncontext_window = 2048\nmax_output = 256\n");
        fs::write(path, models).unwrap();
        db.update_session_model(id, "old-route").unwrap();
        let before = db.list_sessions().unwrap();
        let messages = db.load_messages(id).unwrap();
        cmd.args(["--session", &id.to_string(), "--fork"]);
        let mut term = Pty::attach(cmd, false);
        wait_for_export_exit(&mut term, 1);
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(
            text.contains("saved model") && text.contains("--model"),
            "{text}"
        );
        for private in [ENTER, "PRIVATE_PROVIDER", "RECENT_REPLY", "private_title"] {
            assert!(!text.contains(private));
        }
        assert_eq!(db.list_sessions().unwrap(), before);
        assert_eq!(db.load_messages(id).unwrap(), messages);
    }
}

#[test]
fn terminal_ambiguous_provider_does_not_open_or_fork_saved_history() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, id) = saved(dir.path(), mode);
        let path = dir.path().join("models.toml");
        let mut models = fs::read_to_string(&path).unwrap();
        models.push_str(
            r#"[[providers]]
id="anthropic"
kind="anthropic"
base_url="http://127.0.0.1:1/private-route"
api_key_env="PRIVATE_AUTH"
"#,
        );
        fs::write(path, models).unwrap();
        let before = db.list_sessions().unwrap();
        let messages = db.load_messages(id).unwrap();
        cmd.args(["--session", &id.to_string(), "--fork"]);
        let mut term = Pty::attach(cmd, false);
        wait_for_export_exit(&mut term, 1);
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(text.contains("Ambiguous provider ID"), "{text}");
        for private in [
            ENTER,
            "PRIVATE_AUTH",
            "private-route",
            "RECENT_REPLY",
            "private_title",
        ] {
            assert!(!text.contains(private));
        }
        assert_eq!(db.list_sessions().unwrap(), before);
        assert_eq!(db.load_messages(id).unwrap(), messages);
    }
}

#[test]
fn terminal_agent_fallback_is_private_for_explicit_saved_and_forked_overrides() {
    for layout in ["tui", "mini"] {
        for action in ["explicit", "saved", "fork", "build"] {
            let root = tempfile::tempdir().unwrap();
            let (mut cmd, db, id) = saved(root.path(), layout);
            let agents = root.path().join("project/.opencode/agents");
            fs::create_dir_all(&agents).unwrap();
            fs::write(
                agents.join("coach.md"),
                "---\nmode: primary\nmodel: missing-private-target\n---\nPRIVATE PROMPT\n",
            )
            .unwrap();
            let before = db.load_messages(id).unwrap();
            cmd.arg("--continue");
            if action != "explicit" {
                db.set_session_agent(id, Some("coach")).unwrap();
            }
            match action {
                "explicit" => cmd.args(["--agent", "coach"]),
                "fork" => cmd.arg("--fork"),
                "build" => cmd.args(["--agent", "build"]),
                _ => &mut cmd,
            };
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            let warning = "Agent model unavailable";
            if action == "build" {
                screen.check(&mut term, &["RECENT_REPLY", "fixture"], &[warning]);
            } else {
                screen.check(
                    &mut term,
                    &["RECENT_REPLY", warning, "Using the selected chat model."],
                    &["missing-private-target", "PRIVATE PROMPT"],
                );
            }
            term.shutdown();
            let outside = Pty::primary(&term.bytes);
            for text in [warning, "Using the selected chat", "coach", "RECENT_REPLY"] {
                assert!(!outside.contains(text));
            }
            let output = String::from_utf8_lossy(&term.bytes);
            for text in ["missing-private-target", "PRIVATE PROMPT"] {
                assert!(!output.contains(text));
            }
            assert_eq!(db.load_messages(id).unwrap(), before);
            let rows = db.list_sessions().unwrap();
            assert_eq!(rows.len(), if action == "fork" { 2 } else { 1 });
            for row in rows {
                assert_eq!(
                    db.get_session_agent(row.id).unwrap().as_deref(),
                    (action != "build").then_some("coach")
                );
            }
        }
    }
}

#[test]
fn terminal_agent_launch_blocks_ambiguous_overrides_before_opening_copying_or_onboarding() {
    for mode in ["tui", "mini"] {
        for action in ["new", "resume", "fork", "build"] {
            let root = tempfile::tempdir().unwrap();
            let (mut cmd, db, id) = saved(root.path(), mode);
            let models = root.path().join("models.toml");
            let mut catalog = fs::read_to_string(&models).unwrap();
            for window in [4096, 8192] {
                catalog.push_str(&format!("\n[[models]]\nid='secondary'\nprovider='anthropic'\ncontext_window={window}\nmax_output=512\n"));
            }
            fs::write(models, catalog).unwrap();
            let agents = root.path().join("project/.opencode/agents");
            fs::create_dir_all(&agents).unwrap();
            let override_id = if action == "fork" {
                "anthropic/secondary"
            } else {
                "secondary"
            };
            fs::write(
                agents.join("coach.md"),
                format!("---\nmode: primary\nmodel: {override_id}\n---\nPRIVATE AGENT BODY\n"),
            )
            .unwrap();
            if action == "new" {
                cmd.env_remove("PTY_TEST_KEY").args(["--agent", "coach"]);
            } else {
                db.set_session_agent(id, Some("coach")).unwrap();
                match action {
                    "resume" => cmd.args(["--continue", "--mode", "plan"]),
                    "fork" => cmd.args(["--session", &id.to_string(), "--fork"]),
                    "build" => cmd.args(["--continue", "--agent", "build"]),
                    _ => unreachable!(),
                };
            }
            let sessions = db.list_sessions().unwrap();
            let before = db.load_messages(id).unwrap();
            let mut term = Pty::attach(cmd, false);
            if action == "build" {
                let mut screen = WorkbenchScreen::new();
                screen.wait(&mut term, &["RECENT_REPLY", "fixture"]);
                term.shutdown();
                assert!(db.get_session_agent(id).unwrap().is_none());
            } else {
                wait_for_export_exit(&mut term, 1);
                let text = String::from_utf8_lossy(&term.bytes);
                assert!(
                    text.contains("Duplicate model or provider IDs"),
                    "{mode} {action}: {text}"
                );
                for hidden in [
                    ENTER,
                    "API key",
                    "private_title",
                    "RECENT_REPLY",
                    "PRIVATE AGENT BODY",
                    KEY,
                ] {
                    assert!(!text.contains(hidden), "{mode} {action}: {text}");
                }
                assert_eq!(db.list_sessions().unwrap(), sessions);
                assert_eq!(
                    db.get_session_agent(id).unwrap().as_deref(),
                    (action != "new").then_some("coach")
                );
                assert!(!root.path().join("state").exists());
            }
            assert_eq!(db.list_sessions().unwrap().len(), 1);
            assert_eq!(db.load_messages(id).unwrap(), before);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_agent_labels_hide_live_and_saved_values_while_preserving_the_selection() {
    for layout in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let bench = completion_choices::Workbench::new(root.path(), layout).await;
        let inactive = "inactive-sample-608";
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        paths
            .auth_store()
            .save_api_key("inactive", inactive)
            .unwrap();
        let active = format!("author-{KEY}");
        for name in [&active, &format!("reader-{inactive}")] {
            bench.write(
                &format!(".opencode/agents/{name}.md"),
                "---\nmode: primary\n---\nPRIVATE_BODY_HIDDEN",
            );
        }
        bench.write(".opencode/agents/guide.md", &format!("---\nmode: primary\ndescription: Notes for {KEY}\ntools: read\n---\nPRIVATE_BODY_GUIDE"));
        bench
            .db
            .set_session_agent(bench.session, Some(&active))
            .unwrap();
        let (mut term, mut screen) = bench.launch();
        let hidden = [KEY, inactive, "author-", "reader-", "Notes for"];
        screen.check(&mut term, &["agent: (hidden)"], &hidden);
        term.send(b"/agent missing\r");
        screen.check(
            &mut term,
            &["/agent missing", "available primary agents: build, guide"],
            &hidden,
        );
        assert_eq!(
            bench.db.get_session_agent(bench.session).unwrap().as_ref(),
            Some(&active)
        );
        term.send(&[0x7f; b"/agent missing".len()]);
        term.send(b"/agent\r");
        screen.check(
            &mut term,
            &[
                "agent · current (hidden)",
                "Search agents",
                "guide",
                "(hidden)  ·  tools: Only: read",
            ],
            &hidden,
        );
        term.send(b"author");
        screen.check(&mut term, &["No matching primary agents"], &hidden);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["agent: (hidden)"],
            &["No matching primary agents"],
        );
        bench.idle();
        term.send(b"\x1b[Z");
        screen.check(&mut term, &["Switched to the default Build agent"], &hidden);
        assert!(bench.db.get_session_agent(bench.session).unwrap().is_none());
        term.send(b"\x1b[Z");
        screen.check(
            &mut term,
            &["Agent switched to `guide`", "agent: guide"],
            &hidden,
        );
        assert_eq!(
            bench
                .db
                .get_session_agent(bench.session)
                .unwrap()
                .as_deref(),
            Some("guide")
        );
        let frames = String::from_utf8_lossy(&term.bytes);
        assert!(hidden.iter().all(|value| !frames.contains(value)));
        term.send(b"VISIBLE_GUIDE");
        screen.wait(&mut term, &["VISIBLE_GUIDE"]);
        let body = bench.send(term, screen, "VISIBLE_GUIDE", &hidden).await;
        assert!(body["system"].to_string().contains("PRIVATE_BODY_GUIDE"));
        assert!(!body["system"].to_string().contains("PRIVATE_BODY_HIDDEN"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_named_agent_keeps_its_hidden_model_on_the_wire_only() {
    for layout in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let bench = completion_choices::Workbench::new(root.path(), layout).await;
        let model = format!("model-{KEY}");
        let path = root.path().join("models.toml");
        let catalog = fs::read_to_string(&path).unwrap();
        fs::write(path, format!("{catalog}\n[[models]]\nid='{model}'\nprovider='anthropic'\ncontext_window=8192\nmax_output=1024\n")).unwrap();
        bench.write(
            ".opencode/agents/guide.md",
            &format!("---\nmode: primary\nmodel: {model}\n---\nPRIVATE_BODY_ROUTE"),
        );
        bench.write(
            ".opencode/agents/observer.md",
            &format!(
                "---\nmode: primary\n---\n###\n  ## PRIVATE_BODY_CLIPPED{}\nsecond line",
                "界".repeat(250)
            ),
        );
        let (mut term, mut screen) = bench.launch();
        term.send(b"/agent guide\r");
        screen.check(
            &mut term,
            &["Agent switched to `guide` (model (hidden))", "agent: guide"],
            &[KEY],
        );
        term.send(b"/agent\r");
        screen.check(
            &mut term,
            &[
                "agent · current guide",
                "model: (hidden)",
                "observer",
                "Custom agent",
            ],
            &[KEY, "PRIVATE_BODY_ROUTE", "PRIVATE_BODY_CLIPPED"],
        );
        // The redacted route is never a pointer target, including when it
        // belongs to the current agent. The search must still own typing.
        for _ in 0..2 {
            super::assistant_palette::click_profile(&mut term, &screen, "model: (hidden)", false);
        }
        term.send(b"observer");
        screen.check(
            &mut term,
            &["› observer▌", "agent · current guide", "Custom agent"],
            &[KEY, "PRIVATE_BODY_ROUTE", "PRIVATE_BODY_CLIPPED"],
        );
        // The header already names guide and the placeholder disappears
        // while typing. Neither means Escape has been consumed. Wait for
        // the filtered picker to close before sending another key group.
        let filtered = screen.parsed;
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["agent: guide", "RECENT_REPLY"],
            &[
                "Search agents",
                "agent · current guide",
                "› observer▌",
                "Custom agent",
                KEY,
            ],
        );
        assert!(screen.parsed > filtered);
        bench.idle();
        assert!(!String::from_utf8_lossy(&term.bytes).contains(KEY));
        term.send(b"KEEP_PROFILE");
        screen.wait(&mut term, &["KEEP_PROFILE"]);
        let body = bench.send(term, screen, "KEEP_PROFILE", &[KEY]).await;
        assert_eq!(body["model"], model);
        assert!(body["system"].to_string().contains("PRIVATE_BODY_ROUTE"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_agent_switch_rejects_ambiguity_and_keeps_the_prior_agent_on_the_wire() {
    for layout in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let bench = completion_choices::Workbench::new(root.path(), layout).await;
        let models = root.path().join("models.toml");
        let mut catalog = fs::read_to_string(&models).unwrap();
        for window in [4096, 8192] {
            catalog.push_str(&format!("\n[[models]]\nid='private-conflict'\nprovider='anthropic'\ncontext_window={window}\nmax_output=512\n"));
        }
        fs::write(&models, catalog).unwrap();
        bench.write(
            ".opencode/agents/guide.md",
            "---\nmode: primary\nmodel: fixture\ntools: read\n---\nPRIVATE_BODY_GUIDE",
        );
        bench.write(
            ".opencode/agents/coach.md",
            "---\nmode: primary\nmodel: anthropic/private-conflict\n---\nPRIVATE_BODY_COACH",
        );
        bench
            .db
            .set_session_agent(bench.session, Some("guide"))
            .unwrap();
        let (mut term, mut screen) = bench.launch();
        let before = bench.db.get_session(bench.session).unwrap();
        term.send(b"/agent coach");
        screen.wait(&mut term, &["/agent coach"]);
        term.send(b"\r");
        let warning = "Duplicate model or provider IDs";
        screen.check(
            &mut term,
            &[warning],
            &["Agent switched to", "private-conflict"],
        );
        assert_eq!(bench.db.get_session(bench.session).unwrap(), before);
        assert_eq!(
            bench
                .db
                .get_session_agent(bench.session)
                .unwrap()
                .as_deref(),
            Some("guide")
        );
        let prompt = "KEEP_PRIOR_TURN";
        term.send(prompt.as_bytes());
        screen.wait(&mut term, &[prompt]);
        let body = bench
            .send(
                term,
                screen,
                prompt,
                &[warning, "private-conflict", "/agent coach"],
            )
            .await;
        assert_eq!(body["model"], "fixture");
        let system = body["system"].to_string();
        assert!(system.contains("PRIVATE_BODY_GUIDE"));
        assert!(!system.contains("PRIVATE_BODY_COACH"));
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "read");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_command_agent_keeps_the_failed_draft_and_honors_a_model_override() {
    for layout in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let bench = completion_choices::Workbench::new(root.path(), layout).await;
        let models = root.path().join("models.toml");
        let mut catalog = fs::read_to_string(&models).unwrap();
        for window in [4096, 8192] {
            catalog.push_str(&format!("\n[[models]]\nid='private-ambiguous'\nprovider='anthropic'\ncontext_window={window}\nmax_output=512\n"));
        }
        fs::write(&models, catalog).unwrap();
        bench.write(
            ".opencode/agents/coach.md",
            "---\nmode: all\nmodel: private-ambiguous\ntools: read\n---\nPRIVATE_BODY_COACH",
        );
        bench.write(
            ".opencode/commands/coachchild.md",
            "---\nagent: coach\nsubtask: true\n---\nReview $ARGUMENTS",
        );
        bench.write(
            ".opencode/commands/coachmain.md",
            "---\nagent: coach\nmodel: fixture\n---\nCheck $ARGUMENTS",
        );
        let (mut term, mut screen) = bench.launch();
        let before = bench.db.get_session(bench.session).unwrap();
        term.send(b"/coachchild unsent");
        screen.wait(&mut term, &["/coachchild unsent"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["Duplicate model", "/coachchild unsent"],
            &["private-ambiguous", "Review unsent"],
        );
        bench.idle();
        assert_eq!(bench.db.get_session(bench.session).unwrap(), before);
        // Ctrl+U is workspace undo in the full terminal. Replace the
        // rejected draft using the normal editor in either layout.
        term.send(&[0x7f; b"/coachchild unsent".len()]);
        term.send(b"/coachmain proceed");
        screen.wait(&mut term, &["/coachmain proceed"]);
        let body = bench
            .send(
                term,
                screen,
                "Check proceed",
                &["/coachchild", "private-ambiguous", "Check proceed"],
            )
            .await;
        assert_eq!(body["model"], "fixture");
        assert!(body["system"].to_string().contains("PRIVATE_BODY_COACH"));
    }
}

#[test]
fn terminal_agent_preflight_precedes_onboarding_and_mcp_but_preserves_session_and_model_errors() {
    let missing = uuid::Uuid::new_v4().to_string();
    for (args, key, reason) in [
        (&["--agent", "absent"][..], false, "unknown agent"),
        (&["tui", "--agent", "helper"], true, "is a subagent"),
        (
            &["mini", "--continue", "--agent", "absent"],
            true,
            "unknown agent",
        ),
        (
            &["tui", "--agent", "absent", "--model", "missing-model"],
            false,
            "missing-model",
        ),
        (
            &["mini", "--agent", "absent", "--session", &missing],
            false,
            "was not found",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let catalog = root.path().join("catalog.toml");
        fs::write(
            &catalog,
            r#"[[providers]]
id="anthropic"
kind="anthropic"
base_url="http://127.0.0.1:1"
api_key_env="FAKE_PTY_KEY"
[[models]]
id="fixture"
provider="anthropic"
context_window=200000
max_output=16384
"#,
        )
        .unwrap();
        let marker = root.path().join("mcp-started");
        fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
        fs::write(
            &paths.global_config,
            format!(
                r#"default_model = "fixture"
[mcp.servers.sentinel]
transport = "stdio"
command = "/bin/sh"
args = ["-c", 'printf started > "$1"', "probe", {}]
"#,
                serde_json::to_string(&marker).unwrap()
            ),
        )
        .unwrap();
        let agents = paths.workspace_root.join(".opencode/agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(
            agents.join("helper.md"),
            "---\ndescription: Worker\nmode: subagent\n---\nWORKER ONLY\n",
        )
        .unwrap();
        let mut cmd = export_command(root.path(), &paths.workspace_root, args);
        cmd.env("OPENCODE_RS_MODELS", catalog);
        if key {
            cmd.env("FAKE_PTY_KEY", "synthetic-key");
        }
        let mut term = Pty::attach(cmd, false);
        wait_for_export_exit(&mut term, 1);
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(text.contains(reason), "{args:?}: {text}");
        assert!(
            !text.contains(ENTER) && !text.contains("API key") && !text.contains("synthetic-key")
        );
        assert!(!marker.exists());
        assert!(!paths.data_dir.exists());
        assert!(!root.path().join("state").exists());
    }
}

#[test]
fn terminal_invalid_agent_suggests_only_public_names_before_forking() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, old) = saved(dir.path(), mode);
        let before = db.load_messages(old).unwrap();
        let agents = dir.path().join("project/.opencode/agents");
        fs::create_dir_all(&agents).unwrap();
        let worker = format!("helper-{KEY}");
        for (name, kind) in [
            (format!("coach-{KEY}"), "primary"),
            ("guide".to_owned(), "primary"),
            (worker.clone(), "subagent"),
        ] {
            fs::write(
                agents.join(format!("{name}.md")),
                format!("---\nmode: {kind}\n---\nPRIVATE_INSTRUCTIONS"),
            )
            .unwrap();
        }
        cmd.args(["--session", &old.to_string(), "--fork", "--agent", &worker]);
        let mut term = Pty::attach(cmd, false);
        wait_for_export_exit(&mut term, 1);
        let text = String::from_utf8_lossy(&term.bytes);
        for private in [KEY, "PRIVATE_INSTRUCTIONS", ENTER, "RECENT_REPLY"] {
            assert!(!text.contains(private));
        }
        assert!(text.contains("agent `[hidden]` is a subagent"), "{text}");
        assert!(
            text.contains("(available primary agents: build, guide)"),
            "{text}"
        );
        assert_eq!(db.list_sessions().unwrap().len(), 1);
        assert_eq!(db.load_messages(old).unwrap(), before);
        assert!(db.get_session_agent(old).unwrap().is_none());
    }
}

#[test]
fn terminal_unreadable_assistant_content_is_private_during_open_and_fork() {
    for mode in ["tui", "mini"] {
        for fork in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let (mut cmd, db, old) = saved(root, mode);
            let sessions = db.list_sessions().unwrap();
            let before = db.load_messages(old).unwrap();
            let last = before.last().unwrap();
            assert_eq!(last.role, Role::Assistant);
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            let conn = rusqlite::Connection::open(database_path(&paths)).unwrap();
            assert_eq!(
                conn.execute(
                    "UPDATE messages SET role='PRIVATE_ROLE' WHERE id=?1",
                    [last.id.to_string()]
                )
                .unwrap(),
                1
            );
            if mode == "mini" {
                cmd.arg("--replay");
            }
            if fork {
                cmd.args(["-s", &old.to_string(), "--fork"]);
            } else {
                cmd.arg("--continue");
            }
            let mut term = Pty::attach(cmd, false);
            wait_for_export_exit(&mut term, 1);
            let output = String::from_utf8_lossy(&term.bytes);
            assert!(
                Pty::primary(&term.bytes).contains("Cannot open local session history"),
                "{output}"
            );
            for private in [
                "PRIVATE_ROLE",
                "messages.role",
                "private_question",
                "private_title",
                "RECENT_REPLY",
                &old.to_string(),
                &*root.to_string_lossy(),
            ] {
                assert!(!output.contains(private), "{output}");
            }
            assert_eq!(db.list_sessions().unwrap(), sessions);
            assert_eq!(
                conn.execute(
                    "UPDATE messages SET role='assistant' WHERE role='PRIVATE_ROLE'",
                    []
                )
                .unwrap(),
                1
            );
            assert_eq!(db.load_messages(old).unwrap(), before);
        }
    }
}

#[test]
fn terminal_default_agent_applies_only_at_a_fresh_direct_launch_in_both_layouts() {
    use opencode_core::AgentMode::{Build, Plan};
    for layout in ["tui", "mini"] {
        for (preferred, flags, mode, agent) in [
            ("plan", &[][..], Plan, None),
            ("guide", &[], Build, Some("guide")),
            ("guide", &["--mode", "plan"], Plan, None),
            ("plan", &["--agent", "build"], Build, None),
            ("guide", &["--continue", "--fork"], Build, None),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (mut cmd, db, old) = saved(dir.path(), layout);
            let before = db.get_session(old).unwrap();
            let global = dir.path().join("config/opencode-rs");
            fs::create_dir_all(global.join("agents")).unwrap();
            fs::write(
                global.join("config.toml"),
                format!("default_agent = '{preferred}'\n"),
            )
            .unwrap();
            fs::write(
                global.join("agents/guide.md"),
                "---\nmode: primary\n---\nGUIDE_BODY\n",
            )
            .unwrap();
            let project = dir.path().join("project/.opencode/agents");
            fs::create_dir_all(&project).unwrap();
            fs::write(
                project.join("plan.md"),
                "---\nmode: primary\n---\nPROJECT_PLAN_BODY\n",
            )
            .unwrap();
            cmd.args(flags);
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            let shown = if agent.is_some() {
                "agent: guide"
            } else {
                "fixture"
            };
            screen.check(
                &mut term,
                &[shown],
                &["GUIDE_BODY", "PROJECT_PLAN_BODY", KEY],
            );
            let rows = db.list_sessions().unwrap();
            assert_eq!(rows.len(), 2);
            let fresh = rows.iter().find(|row| row.id != old).unwrap();
            assert_eq!(fresh.mode, mode, "{layout} {preferred} {flags:?}");
            assert_eq!(db.get_session_agent(fresh.id).unwrap().as_deref(), agent);
            assert_eq!(db.get_session(old).unwrap(), before);
            term.shutdown();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_default_agent_does_not_attach_to_an_empty_continue_draft() {
    for layout in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, server, titles) = continue_fixture(dir.path(), true).await;
        let global = dir.path().join("config/opencode-rs");
        fs::create_dir_all(global.join("agents")).unwrap();
        fs::write(
            global.join("config.toml"),
            "default_agent='guide'\ntitle_model='title-fixture'\n",
        )
        .unwrap();
        fs::write(
            global.join("agents/guide.md"),
            "---\nmode: primary\n---\nGUIDE_BODY\n",
        )
        .unwrap();
        cmd.args([layout, "--continue", "--prompt", "REVIEW_DRAFT"]);
        let mut term = Pty::attach(cmd, false);
        term.wait_for_draft_frame("REVIEW_DRAFT");
        assert!(db.list_sessions().unwrap().is_empty());
        assert_eq!(server.request_count(), 0);
        assert_eq!(titles.request_count(), 0);
        term.send(b"\r");
        let completed = if layout == "mini" {
            "Done ·"
        } else {
            "Turn complete"
        };
        WorkbenchScreen::new().wait(&mut term, &["All done", "● ready", completed]);
        term.shutdown();
        let rows = db.list_sessions().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(db.get_session_agent(rows[0].id).unwrap().is_none());
        assert_eq!(rows[0].mode, opencode_core::AgentMode::Build);
        assert_eq!(server.request_count(), 1);
        assert!(!server.recorded_requests()[0].json()["system"]
            .to_string()
            .contains("GUIDE_BODY"));
        server.shutdown().await;
        titles.shutdown().await;
    }
}

#[test]
fn terminal_default_agent_checks_private_labels_before_setup_and_keeps_explicit_build() {
    for layout in ["tui", "mini"] {
        for (name, model, explicit) in [
            (KEY, "fixture", false),
            ("guide", KEY, false),
            (KEY, "fixture", true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (mut cmd, db, _) = saved(dir.path(), layout);
            let before = db.list_sessions().unwrap();
            let global = dir.path().join("config/opencode-rs");
            fs::create_dir_all(global.join("agents")).unwrap();
            fs::write(
                global.join("config.toml"),
                format!("default_agent = '{name}'\n"),
            )
            .unwrap();
            fs::write(
                global.join(format!("agents/{name}.md")),
                format!("---\nmode: primary\nmodel: {model}\n---\nPRIVATE_BODY\n"),
            )
            .unwrap();
            if explicit {
                cmd.args(["--agent", "build"]);
            }
            let mut term = Pty::attach(cmd, false);
            if explicit {
                WorkbenchScreen::new().wait(&mut term, &["fixture"]);
                term.shutdown();
            } else {
                wait_for_export_exit(&mut term, 1);
                let text = String::from_utf8_lossy(&term.bytes);
                assert!(text.contains("Cannot verify the default agent"));
                assert!(!text.contains(ENTER) && !text.contains("API key"));
                assert!(!dir.path().join("state").exists());
                assert_eq!(db.list_sessions().unwrap(), before);
            }
            let text = String::from_utf8_lossy(&term.bytes);
            assert!(!text.contains(KEY) && !text.contains("PRIVATE_BODY"));
        }
    }
}

#[test]
fn terminal_plan_agent_reopens_in_read_only_mode_without_creating_another_chat() {
    for layout in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, old) = saved(dir.path(), layout);
        let before = db.load_messages(old).unwrap();
        cmd.args(["--continue", "--agent", "plan"]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY", "fixture"]);
        term.shutdown();
        assert_eq!(
            db.get_session(old).unwrap().unwrap().mode,
            opencode_core::AgentMode::Plan
        );
        assert!(db.get_session_agent(old).unwrap().is_none());
        assert_eq!(db.list_sessions().unwrap().len(), 1);
        assert_eq!(db.load_messages(old).unwrap(), before);
        assert!(!Pty::primary(&term.bytes).contains("RECENT_REPLY"));
    }
}

#[test]
fn terminal_fresh_unknown_model_waits_for_a_private_choice_or_cancel_in_both_layouts() {
    for mode in ["tui", "mini"] {
        for start in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (mut cmd, db, old) = saved(temp.path(), mode);
            let before = db.load_messages(old).unwrap();
            let input = format!("unknown-{KEY}");
            cmd.args(["--model", &input]);
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.check(
                &mut term,
                &[
                    "Requested model unavailable",
                    "Model · fixture",
                    "Enter Start chat",
                    "Esc Cancel",
                ],
                &[
                    KEY,
                    "private_title",
                    "RECENT_REPLY",
                    "Remember as global default",
                ],
            );
            assert_eq!(db.list_sessions().unwrap().len(), 1);
            if start {
                term.send(b"\r");
                screen.check(
                    &mut term,
                    &["● ready", "fixture"],
                    &["Requested model unavailable", "RECENT_REPLY", KEY],
                );
                term.shutdown();
            } else {
                term.send(b"\x1b");
                wait_for_export_exit(&mut term, 130);
                assert_eq!(db.list_sessions().unwrap().len(), 1);
            }
            assert_eq!(db.load_messages(old).unwrap(), before);
            assert!(!String::from_utf8_lossy(&term.bytes).contains(KEY));
            assert!(!Pty::primary(&term.bytes).contains("Requested model unavailable"));
            assert!(!term.bytes.windows(4).any(|bytes| bytes == b"\x1b[6n"));
            assert!(!temp
                .path()
                .join("config/opencode-rs/opencode.toml")
                .exists());
        }
    }
}

#[test]
fn terminal_missing_model_never_redirects_startup_input_or_unsupported_variants() {
    for mode in ["tui", "mini"] {
        for flags in [
            &["--model", "no-such-model", "--prompt", "never dispatch"][..],
            &["--model", "fixture#missing-variant"],
            &["--model", "absent#default"],
        ] {
            let temp = tempfile::tempdir().unwrap();
            let (mut cmd, db, old) = saved(temp.path(), mode);
            let before = db.load_messages(old).unwrap();
            cmd.args(flags);
            let mut term = Pty::attach(cmd, false);
            wait_for_export_exit(&mut term, 1);
            let text = String::from_utf8_lossy(&term.bytes);
            assert!(text.contains("error:") && !text.contains(ENTER), "{text}");
            assert!(!text.contains("never dispatch"));
            assert_eq!(db.list_sessions().unwrap().len(), 1);
            assert_eq!(db.load_messages(old).unwrap(), before);
        }
    }
}

#[test]
fn terminal_environment_only_launch_checks_both_private_layouts_without_falling_back() {
    for mode in ["tui", "mini"] {
        for present in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let (mut cmd, db, old) = saved(root, mode);
            let before = db.load_messages(old).unwrap();
            let catalog = root.join("models.toml");
            let source = fs::read_to_string(&catalog)
                .unwrap()
                .replace("[[providers]]", "[[providers]]\nenv_only=true");
            fs::write(catalog, source).unwrap();
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            paths
                .auth_store()
                .save_api_key("anthropic", "former-credential")
                .unwrap();
            let original = fs::read(&paths.auth_file).unwrap();
            cmd.args(["--model", "fixture"]);
            if !present {
                cmd.env_remove("PTY_TEST_KEY");
            }
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            if present {
                screen.check(
                    &mut term,
                    &["● ready", "fixture"],
                    &["Environment only", "RECENT_REPLY"],
                );
                term.shutdown();
            } else {
                screen.check(
                    &mut term,
                    &["Environment only", "env only · missing"],
                    &["Enter Continue", "RECENT_REPLY"],
                );
                term.send(b"\r\x1b[200~synthetic-ignored\x1b[201~\r");
                term.send(b"\x1b");
                wait_for_export_exit(&mut term, 130);
                assert_eq!(db.list_sessions().unwrap().len(), 1);
            }
            for private in [
                KEY,
                "former-credential",
                "synthetic-ignored",
                "Enter Save and start",
            ] {
                assert!(!String::from_utf8_lossy(&term.bytes).contains(private));
            }
            assert_eq!(db.load_messages(old).unwrap(), before);
            assert_eq!(fs::read(&paths.auth_file).unwrap(), original);
            assert!(!Pty::primary(&term.bytes).contains("Environment only"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_fork_prompt_cancel_preserves_history_and_never_connects() {
    for layout in ["tui", "mini"] {
        for empty in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let (mut cmd, db, turns, titles) = continue_fixture(temp.path(), empty).await;
            if let Some(row) = db.list_sessions().unwrap().pop() {
                db.set_session_archived(row.id, true).unwrap();
                db.create_session(
                    &NewSession::new(&row.workspace_path, "fixture").with_parent_id(row.id),
                )
                .unwrap();
                db.create_session(&NewSession::new("foreign-workspace", "fixture"))
                    .unwrap();
            }
            let before = db.list_sessions().unwrap();
            let archived = db.session_archives().unwrap();
            // A trusted global MCP connection would hit this local server
            // immediately if runtime services started before confirmation.
            let config = temp.path().join("config/opencode-rs/config.toml");
            fs::write(config, format!("title_model='title-fixture'\n[mcp.servers.probe]\ntransport='streamable_http'\nurl='{}/mcp'\n",titles.base_url())).unwrap();
            cmd.arg(layout);
            if layout == "mini" {
                cmd.arg("--scrollback");
            }
            cmd.args(["--continue", "--fork", "--prompt", "PRIVATE_FORK_DRAFT"]);
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.check(
                &mut term,
                &[
                    "No active chat to fork",
                    "Enter sends in a new chat",
                    "PRIVATE_FORK_DRAFT",
                ],
                &["RECENT_REPLY", "Fork created."],
            );
            term.send(b"\x1b[200~_PASTE\x1b[201~\r");
            screen.wait(
                &mut term,
                &["PRIVATE_FORK_DRAFT_PASTE", "Enter sends in a new chat"],
            );
            assert_eq!(db.list_sessions().unwrap(), before);
            term.shutdown();
            assert_eq!(db.list_sessions().unwrap(), before);
            assert_eq!(db.session_archives().unwrap(), archived);
            assert_eq!(turns.request_count(), 0);
            assert_eq!(titles.request_count(), 0);
            assert!(!Pty::primary(&term.bytes).contains("PRIVATE_FORK_DRAFT"));
            turns.shutdown().await;
            titles.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_fork_prompt_waits_for_an_explicit_fresh_plain_text_submission() {
    for layout in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let (mut cmd, db, turns, titles) = continue_fixture(temp.path(), true).await;
        cmd.args([layout, "-c", "--fork", "-p", "/new", "--mode", "plan"]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["No active chat to fork", "/new"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Enter plain text", "/new"]);
        assert!(db.list_sessions().unwrap().is_empty());
        assert_eq!(turns.request_count(), 0);
        assert_eq!(titles.request_count(), 0);
        term.send(b"\x7f\x7f\x7f\x7fREVIEWED_FORK_TEXT");
        screen.wait(
            &mut term,
            &["REVIEWED_FORK_TEXT", "Enter sends in a new chat"],
        );
        term.set_geometry(4, 24);
        term.send(b"\r");
        // Clear cells can be emitted as cursor moves. Check the visible screen.
        screen.check(&mut term, &["Resize to review"], &["REVIEWED_FORK_TEXT"]);
        assert!(db.list_sessions().unwrap().is_empty());
        assert_eq!(turns.request_count(), 0);
        term.resize(30, 120);
        screen.wait(
            &mut term,
            &["REVIEWED_FORK_TEXT", "Enter sends in a new chat"],
        );
        term.send(b"\r");
        screen.wait(&mut term, &["All done", "● ready"]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while titles.request_count() == 0 {
            term.pump();
            assert!(Instant::now() < deadline && term.child.try_wait().unwrap().is_none());
        }
        term.shutdown();
        let rows = db.list_sessions().unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert!(row.parent_id.is_none());
        assert_eq!(row.mode, opencode_core::AgentMode::Plan);
        let messages = db.load_messages(row.id).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(
            messages[0].parts,
            [opencode_core::MessagePart::text("REVIEWED_FORK_TEXT")]
        );
        assert_eq!(turns.request_count(), 1);
        assert_eq!(titles.request_count(), 1);
        assert!(!Pty::primary(&term.bytes).contains("REVIEWED_FORK_TEXT"));
        turns.shutdown().await;
        titles.shutdown().await;
    }
}

#[test]
fn empty_fork_prompt_never_masks_storage_or_explicit_source_failures() {
    for layout in ["tui", "mini"] {
        for source in ["missing", "corrupt", "no prompt"] {
            let temp = tempfile::tempdir().unwrap();
            let (mut cmd, db, id) = saved(temp.path(), layout);
            let error = match source {
                "missing" => {
                    cmd.args(["-s", &uuid::Uuid::new_v4().to_string()]);
                    "was not found"
                }
                "corrupt" => {
                    let paths = ConfigPaths::from_roots(
                        temp.path().join("config"),
                        temp.path().join("data"),
                        temp.path().join("project"),
                    );
                    let conn = rusqlite::Connection::open(database_path(&paths)).unwrap();
                    assert_eq!(
                        conn.execute("UPDATE sessions SET mode='PRIVATE_MODE'", [])
                            .unwrap(),
                        1
                    );
                    cmd.arg("-c");
                    "Cannot open local session history"
                }
                _ => {
                    db.set_session_archived(id, true).unwrap();
                    cmd.arg("-c");
                    "no sessions to continue"
                }
            };
            cmd.arg("--fork");
            if source != "no prompt" {
                cmd.args(["--prompt", "PRIVATE_FORK_DRAFT"]);
            }
            let mut term = Pty::attach(cmd, false);
            wait_for_export_exit(&mut term, 1);
            let output = String::from_utf8_lossy(&term.bytes);
            assert!(output.contains(error), "{output}");
            for private in [ENTER, "PRIVATE_FORK_DRAFT", "PRIVATE_MODE", "Unsent draft"] {
                assert!(!output.contains(private));
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_fork_prompt_rechecks_the_workspace_before_starting_a_chat() {
    for layout in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let (mut cmd, _, turns, titles) = continue_fixture(temp.path(), true).await;
        let project = temp.path().join("project");
        let data = temp.path().join("unused-data");
        cmd.env("XDG_DATA_HOME", &data).args([
            layout,
            "--continue",
            "--fork",
            "--prompt",
            "PRIVATE_FORK_DRAFT",
        ]);
        let mut term = Pty::attach(cmd, false);
        term.wait_for_draft_frame("PRIVATE_FORK_DRAFT");
        assert!(!data.exists());
        fs::rename(&project, temp.path().join("moved")).unwrap();
        fs::create_dir(&project).unwrap();
        term.send(b"\r");
        wait_for_export_exit(&mut term, 1);
        let public = Pty::primary(&term.bytes);
        assert!(public.contains("The workspace changed"), "{public}");
        assert!(!public.contains("PRIVATE_FORK_DRAFT") && !data.exists());
        assert_eq!(turns.request_count(), 0);
        assert_eq!(titles.request_count(), 0);
        turns.shutdown().await;
        titles.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_fork_prompt_does_not_change_redirected_mini_or_ordinary_forks() {
    for redirected in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let (mut cmd, db, turns, titles) = continue_fixture(temp.path(), redirected).await;
        cmd.args([
            "mini",
            "--continue",
            "--fork",
            "--prompt",
            "PRIVATE_FORK_TEXT",
        ]);
        if redirected {
            let mut term = Pty::attach_input(cmd, false, geometry(30, 120), true);
            term.child
                .stdin
                .take()
                .unwrap()
                .write_all(b"PRIVATE_PIPE")
                .unwrap();
            wait_for_export_exit(&mut term, 1);
            let output = String::from_utf8_lossy(&term.bytes);
            assert!(output.contains("no sessions to continue"), "{output}");
            for token in [ENTER, "PRIVATE_PIPE", "PRIVATE_FORK_TEXT"] {
                assert!(!output.contains(token));
            }
            assert!(db.list_sessions().unwrap().is_empty());
            assert_eq!(turns.request_count(), 0);
            assert_eq!(titles.request_count(), 0);
        } else {
            let original = db.list_sessions().unwrap().pop().unwrap();
            let history = db.load_messages(original.id).unwrap();
            let mut term = Pty::attach(cmd, false);
            WorkbenchScreen::new().check(
                &mut term,
                &["All done", "Done ·", "● ready"],
                &["No active chat to fork"],
            );
            term.shutdown();
            let rows = db.list_sessions().unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(db.load_messages(original.id).unwrap(), history);
            let copy = rows.iter().find(|row| row.id != original.id).unwrap();
            let messages = db.load_messages(copy.id).unwrap();
            assert_eq!(messages.len(), history.len() + 2);
            assert_eq!(
                messages[history.len()].parts,
                [opencode_core::MessagePart::text("PRIVATE_FORK_TEXT")]
            );
            assert_eq!(turns.request_count(), 1);
        }
        turns.shutdown().await;
        titles.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_fork_prompt_hides_protected_model_names_without_changing_the_route() {
    for layout in ["tui", "mini"] {
        for args in [
            &[][..],
            &["--continue", "--prompt", "REVIEW_LABEL"],
            &["--continue", "--fork", "--prompt", "REVIEW_LABEL"],
        ] {
            let temp = tempfile::tempdir().unwrap();
            let (mut cmd, db, turns, titles) = continue_fixture(temp.path(), true).await;
            let model = format!("model-{KEY}");
            let path = temp.path().join("models.toml");
            let catalog = fs::read_to_string(&path).unwrap();
            fs::write(path, format!("{catalog}\n[[models]]\nid='{model}'\nprovider='anthropic'\ncontext_window=8192\nmax_output=1024\n")).unwrap();
            cmd.arg(layout).args(args).args(["--model", &model]);
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.check(&mut term, &["(hidden)"], &[KEY]);
            assert_eq!(turns.request_count(), 0);
            assert_eq!(titles.request_count(), 0);
            if !args.is_empty() {
                screen.check(&mut term, &["REVIEW_LABEL", "(hidden)"], &[KEY]);
                assert!(db.list_sessions().unwrap().is_empty());
                term.send(b"\r");
                screen.check(&mut term, &["All done", "● ready"], &[KEY]);
                assert_eq!(turns.request_count(), 1);
                assert_eq!(turns.recorded_requests()[0].json()["model"], model);
            }
            term.shutdown();
            turns.shutdown().await;
            titles.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_continue_exit_signals_preempt_paste_and_pending_submit_before_services() {
    for layout in ["tui", "mini"] {
        for fork in [false, true] {
            for (signal, ignore) in [
                (libc::SIGHUP, false),
                (libc::SIGTERM, false),
                (libc::SIGTERM, true),
            ] {
                let temp = tempfile::tempdir().unwrap();
                let (mut cmd, db, turns, titles) = continue_fixture(temp.path(), true).await;
                let config = temp.path().join("config/opencode-rs/config.toml");
                fs::write(config, format!("title_model='title-fixture'\n[mcp.servers.probe]\ntransport='streamable_http'\nurl='{}/mcp'\n",titles.base_url())).unwrap();
                cmd.arg(layout).arg("--continue");
                if layout == "mini" {
                    cmd.arg("--scrollback");
                }
                if fork {
                    cmd.arg("--fork");
                }
                cmd.args(["--prompt", "PRIVATE_BEFORE_EXIT"]);
                reset_draft_signals(&mut cmd, ignore);
                let mut term = Pty::attach(cmd, false);
                term.wait_for_draft_frame("PRIVATE_BEFORE_EXIT");
                assert_ne!(flags(&term.slave), term.initial);
                if ignore {
                    signal_owned_terminal(&mut term, libc::SIGHUP);
                    term.send(b"_STILL_EDITING");
                    WorkbenchScreen::new().wait(&mut term, &["PRIVATE_BEFORE_EXIT_STILL_EDITING"]);
                } else if signal == libc::SIGHUP {
                    term.send(b"\x1b[200~PRIVATE_PARTIAL");
                    term.resize(33, 110);
                    term.wait_for_draft_frame("PRIVATE_BEFORE_EXIT");
                }
                signal_owned_terminal(&mut term, signal);
                if signal == libc::SIGTERM && !ignore {
                    // A key already ready when the reader next wakes can't
                    // override an exit, even during the signal poll interval.
                    term.send(b"\r");
                }
                wait_for_export_exit(&mut term, 128 + signal);
                let raw = String::from_utf8_lossy(&term.bytes);
                assert_eq!(raw.matches(ENTER).count(), 1);
                assert_eq!(raw.matches(LEAVE).count(), 1);
                assert!(!raw.contains("PRIVATE_PARTIAL") && !raw.contains(KEY));
                assert!(!Pty::primary(&term.bytes).contains("PRIVATE_BEFORE_EXIT"));
                assert!(db.list_sessions().unwrap().is_empty());
                assert_eq!(turns.request_count(), 0);
                assert_eq!(titles.request_count(), 0);
                turns.shutdown().await;
                titles.shutdown().await;
            }
        }
    }
}

fn reset_draft_signals(cmd: &mut Command, ignore: bool) {
    // SAFETY: signal is async-signal-safe. Reset dispositions in the
    // isolated child only, leaving the test process untouched.
    unsafe {
        cmd.pre_exec(move || {
            let hangup = if ignore { libc::SIG_IGN } else { libc::SIG_DFL };
            if libc::signal(libc::SIGHUP, hangup) == libc::SIG_ERR
                || libc::signal(libc::SIGTERM, libc::SIG_DFL) == libc::SIG_ERR
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_continue_exit_signals_cover_approved_service_startup_before_sending() {
    for layout in ["tui", "mini"] {
        for fork in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (mut cmd, db, turns, titles) = continue_fixture(temp.path(), true).await;
            let cassette = temp.path().join("held.jsonl");
            fs::write(&cassette, "{\"status\":400}\n").unwrap();
            let (arrived, ready) = tokio::sync::oneshot::channel();
            let (release, block) = tokio::sync::oneshot::channel();
            let service =
                MockCassetteServer::start_with_gate(cassette, Some((arrived, block))).await;
            let config = temp.path().join("config/opencode-rs/config.toml");
            fs::write(config,format!("title_model='title-fixture'\n[mcp.servers.probe]\ntransport='streamable_http'\nurl='{}/mcp'\n",service.base_url())).unwrap();
            cmd.args([layout, "--continue", "--prompt", "PRIVATE_APPROVED"]);
            if fork {
                cmd.arg("--fork");
            }
            reset_draft_signals(&mut cmd, false);
            let mut term = Pty::attach(cmd, false);
            term.wait_for_draft_frame("PRIVATE_APPROVED");
            assert_eq!(service.request_count(), 0);
            term.send(b"\r");
            tokio::time::timeout(Duration::from_secs(6), ready)
                .await
                .unwrap()
                .unwrap();
            assert!(service.recorded_requests()[0].body.contains("initialize"));
            signal_owned_terminal(&mut term, libc::SIGTERM);
            wait_for_export_exit(&mut term, 128 + libc::SIGTERM);
            let _ = release.send(());
            service.shutdown().await;
            assert!(!Pty::primary(&term.bytes).contains("PRIVATE_APPROVED"));
            assert!(db.list_sessions().unwrap().is_empty());
            assert_eq!(turns.request_count(), 0);
            assert_eq!(titles.request_count(), 0);
            turns.shutdown().await;
            titles.shutdown().await;
        }
    }
}

const SETUP_VALUE: &str = "setup-example";

fn launch_guided(
    mut cmd: Command,
    layout: &str,
    extra: &[&str],
    ignore_hup: bool,
) -> (Pty, WorkbenchScreen) {
    cmd.env_remove("PTY_TEST_KEY")
        .arg(layout)
        .args(extra)
        .args(["--prompt", "PRIVATE_ONBOARDING"]);
    reset_draft_signals(&mut cmd, ignore_hup);
    let mut term = Pty::attach(cmd, false);
    let mut screen = WorkbenchScreen::new();
    screen.check(
        &mut term,
        &["Set up TruongCode", "Model · fixture", "Enter Continue"],
        &[KEY, "PRIVATE_ONBOARDING"],
    );
    term.send(b"\r");
    screen.check(
        &mut term,
        &["Type or paste a masked value", "Enter Save and start"],
        &[KEY, "PRIVATE_ONBOARDING"],
    );
    (term, screen)
}

fn setup_paths(root: &Path) -> ConfigPaths {
    ConfigPaths::from_roots(
        root.join("config"),
        root.join("empty-data"),
        root.join("project"),
    )
}

fn assert_setup_cancelled(
    term: &Pty,
    paths: &ConfigPaths,
    db: &SqliteRepository,
    turns: &MockCassetteServer,
    titles: &MockCassetteServer,
) {
    assert!(!paths.auth_file.exists());
    assert_eq!(
        fs::read_to_string(&paths.global_config).unwrap(),
        "title_model='title-fixture'\n"
    );
    assert!(db.list_sessions().unwrap().is_empty());
    assert_eq!(turns.request_count(), 0);
    assert_eq!(titles.request_count(), 0);
    let raw = String::from_utf8_lossy(&term.bytes);
    assert_eq!(raw.matches(ENTER).count(), 1);
    assert_eq!(raw.matches(LEAVE).count(), 1);
    for private in [KEY, SETUP_VALUE, "PRIVATE_ONBOARDING"] {
        assert!(!raw.contains(private));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guided_setup_interruption_restores_private_screen_without_saving_or_starting() {
    for layout in ["tui", "mini"] {
        for args in [&[][..], &["--continue"], &["--continue", "--fork"]] {
            let temp = tempfile::tempdir().unwrap();
            let (cmd, db, turns, titles) = continue_fixture(temp.path(), true).await;
            let paths = setup_paths(temp.path());
            let (mut term, mut screen) = launch_guided(cmd, layout, args, args.len() == 1);
            assert_ne!(flags(&term.slave), term.initial);
            let signal = if args.is_empty() {
                term.send(format!("\x1b[200~{SETUP_VALUE}").as_bytes());
                term.resize(32, 118);
                term.wait("\x1b[2J");
                libc::SIGHUP
            } else {
                if args.len() == 1 {
                    signal_owned_terminal(&mut term, libc::SIGHUP);
                }
                term.send(format!("\x1b[200~{SETUP_VALUE}\x1b[201~").as_bytes());
                screen.check(&mut term, &["••••", "Enter Save and start"], &[SETUP_VALUE]);
                libc::SIGTERM
            };
            signal_owned_terminal(&mut term, signal);
            if args.len() == 2 {
                term.send(b"\r");
            }
            wait_for_export_exit(&mut term, 128 + signal);
            assert_setup_cancelled(&term, &paths, &db, &turns, &titles);
            turns.shutdown().await;
            titles.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guided_setup_requires_a_fresh_focused_confirmation_in_the_painted_size() {
    for layout in ["tui", "mini"] {
        for scenario in ["paste", "blur", "resize", "tail"] {
            let temp = tempfile::tempdir().unwrap();
            let (cmd, db, turns, titles) = continue_fixture(temp.path(), true).await;
            let paths = setup_paths(temp.path());
            let (mut term, mut screen) = launch_guided(cmd, layout, &[], false);
            let payload = format!("\x1b[200~{SETUP_VALUE}\x1b[201~");
            if scenario == "paste" {
                term.send(format!("{payload}\r").as_bytes());
            } else {
                term.send(payload.as_bytes());
                screen.check(&mut term, &["••••", "Enter Save and start"], &[SETUP_VALUE]);
                if scenario == "tail" {
                    // Bytes after the confirmation are still part of this
                    // private edit burst. They cannot become a chat prompt.
                    term.send(b"\rx");
                    screen.check(
                        &mut term,
                        &[
                            &format!("{}▏", "•".repeat(SETUP_VALUE.len() + 1)),
                            "Enter Save and start",
                        ],
                        &[SETUP_VALUE],
                    );
                } else if scenario == "resize" {
                    term.set_geometry(5, 36);
                    term.send(b"\r");
                    screen.check(
                        &mut term,
                        &["Enlarge window"],
                        &[SETUP_VALUE, "Enter Save and start"],
                    );
                    term.resize(30, 120);
                } else {
                    term.send(b"\x1b[O\r");
                }
            }
            // Cancellation also works while the terminal has lost focus.
            if scenario != "blur" {
                screen.check(&mut term, &["••••", "Enter Save and start"], &[SETUP_VALUE]);
            }
            term.send(b"\x1b");
            wait_for_export_exit(&mut term, 130);
            assert_setup_cancelled(&term, &paths, &db, &turns, &titles);
            turns.shutdown().await;
            titles.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guided_setup_preserves_masked_edits_and_hands_off_to_the_correct_start_screen() {
    for layout in ["tui", "mini"] {
        for args in [&[][..], &["--continue"], &["--continue", "--fork"]] {
            let temp = tempfile::tempdir().unwrap();
            let (mut cmd, db, turns, titles) = continue_fixture(temp.path(), true).await;
            // Keep title generation on its own fixture when onboarding
            // removes the main provider's synthetic environment key.
            let path = temp.path().join("models.toml");
            let catalog = fs::read_to_string(&path).unwrap();
            let (main, title) = catalog.split_once("id=\"titles\"").unwrap();
            let title = title.replace("PTY_TEST_KEY", "PTY_TITLE_KEY");
            fs::write(path, format!("{main}id=\"titles\"{title}")).unwrap();
            cmd.env("PTY_TITLE_KEY", KEY);
            let paths = setup_paths(temp.path());
            let (mut term, mut screen) = launch_guided(cmd, layout, args, false);
            term.send(format!("\x1b[200~{SETUP_VALUE}\x1b[201~\r").as_bytes());
            let mask = "•".repeat(SETUP_VALUE.len());
            screen.check(&mut term, &[&mask, "Enter Save and start"], &[SETUP_VALUE]);
            // A key or paste while blurred must neither change the value
            // nor confirm it. The next focused edit remains available.
            term.send(b"\x1b[O\x1b[200~IGNORED\x1b[201~\r\x1b[Ix");
            screen.check(
                &mut term,
                &[&format!("{mask}•▏"), "Enter Save and start"],
                &[SETUP_VALUE, "IGNORED"],
            );
            assert!(!paths.auth_file.exists());
            assert!(db.list_sessions().unwrap().is_empty());
            assert_eq!(turns.request_count(), 0);
            assert_eq!(titles.request_count(), 0);
            term.send(b"\r");
            if args.is_empty() {
                screen.check(
                    &mut term,
                    &["All done", "● ready"],
                    &[SETUP_VALUE, "Set up TruongCode"],
                );
                assert_eq!(turns.request_count(), 1);
                assert_eq!(db.list_sessions().unwrap().len(), 1);
            } else {
                let notice = if args.len() == 1 {
                    "No active chat to continue"
                } else {
                    "No active chat to fork"
                };
                screen.check(
                    &mut term,
                    &[notice, "PRIVATE_ONBOARDING"],
                    &[SETUP_VALUE, "Set up TruongCode"],
                );
                assert_eq!(turns.request_count(), 0);
                assert_eq!(titles.request_count(), 0);
                assert!(db.list_sessions().unwrap().is_empty());
            }
            if args.is_empty() {
                let deadline = Instant::now() + Duration::from_secs(10);
                while titles.request_count() == 0 {
                    term.pump();
                    assert!(Instant::now() < deadline && term.child.try_wait().unwrap().is_none());
                }
                assert_eq!(titles.request_count(), 1);
            }
            term.shutdown();
            let stored = paths
                .auth_store()
                .stored_api_key("anthropic")
                .unwrap()
                .unwrap();
            assert!(stored == format!("{SETUP_VALUE}x"));
            let raw = String::from_utf8_lossy(&term.bytes);
            assert!(!raw.contains(SETUP_VALUE) && !raw.contains("IGNORED"));
            assert_eq!(raw.matches(ENTER).count(), 1);
            assert_eq!(raw.matches(LEAVE).count(), 1);
            assert!(!Pty::primary(&term.bytes).contains("PRIVATE_ONBOARDING"));
            turns.shutdown().await;
            titles.shutdown().await;
        }
    }
}

#[test]
fn guided_setup_omits_private_model_choices_and_stops_without_a_public_route() {
    for layout in ["tui", "mini"] {
        for alternative in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (mut cmd, db, original) = saved(temp.path(), layout);
            let before = db.load_messages(original).unwrap();
            let path = temp.path().join("models.toml");
            let private = format!("route-{KEY}");
            let catalog = fs::read_to_string(&path)
                .unwrap()
                .replace("id=\"fixture\"", &format!("id=\"{private}\""));
            let public = if alternative {
                "\n[[models]]\nid='visible-route'\nprovider='anthropic'\ncontext_window=8192\nmax_output=1024\n"
            } else {
                ""
            };
            fs::write(path, format!("{catalog}{public}")).unwrap();
            fs::write(
                temp.path().join("project/opencode.toml"),
                format!("default_model='{private}'\n"),
            )
            .unwrap();
            cmd.args(["--model", "unknown-route"]);
            let mut term = Pty::attach(cmd, false);
            if alternative {
                let mut screen = WorkbenchScreen::new();
                screen.check(
                    &mut term,
                    &[
                        "Requested model unavailable",
                        "Model · visible-route",
                        "Enter Start chat",
                    ],
                    &[KEY, "← → Model"],
                );
                term.send(b"\x1b");
                wait_for_export_exit(&mut term, 130);
            } else {
                wait_for_export_exit(&mut term, 1);
                let text = String::from_utf8_lossy(&term.bytes);
                assert!(text.contains("no trusted provider") && !text.contains(ENTER));
            }
            assert!(!String::from_utf8_lossy(&term.bytes).contains(KEY));
            assert_eq!(db.load_messages(original).unwrap(), before);
            assert_eq!(db.list_sessions().unwrap().len(), 1);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guided_setup_holds_signals_through_service_startup_before_direct_or_saved_prompts() {
    for layout in ["tui", "mini"] {
        for args in [&[][..], &["--continue"], &["--continue", "--fork"]] {
            let temp = tempfile::tempdir().unwrap();
            let (cmd, db, turns, titles) = continue_fixture(temp.path(), false).await;
            let paths = ConfigPaths::from_roots(
                temp.path().join("config"),
                temp.path().join("data"),
                temp.path().join("project"),
            );
            let before = db.list_sessions().unwrap();
            let messages = db.load_messages(before[0].id).unwrap();
            let cassette = temp.path().join("held-after-setup.jsonl");
            fs::write(&cassette, "{\"status\":400}\n").unwrap();
            let (arrived, ready) = tokio::sync::oneshot::channel();
            let (release, block) = tokio::sync::oneshot::channel();
            let service =
                MockCassetteServer::start_with_gate(cassette, Some((arrived, block))).await;
            fs::write(
                &paths.global_config,
                format!(
                    "[mcp.servers.probe]\ntransport='streamable_http'\nurl='{}/mcp'\n",
                    service.base_url()
                ),
            )
            .unwrap();
            let (mut term, mut screen) = launch_guided(cmd, layout, args, false);
            term.send(format!("\x1b[200~{SETUP_VALUE}\x1b[201~").as_bytes());
            screen.check(&mut term, &["••••", "Enter Save and start"], &[SETUP_VALUE]);
            assert_eq!(service.request_count(), 0);
            term.send(b"\r");
            tokio::time::timeout(Duration::from_secs(6), ready)
                .await
                .unwrap()
                .unwrap();
            assert!(service.recorded_requests()[0].body.contains("initialize"));
            // This one local write was deliberately approved before the
            // service was contacted. No chat has been created or resumed.
            assert!(
                paths
                    .auth_store()
                    .stored_api_key("anthropic")
                    .unwrap()
                    .as_deref()
                    == Some(SETUP_VALUE)
            );
            signal_owned_terminal(&mut term, libc::SIGTERM);
            wait_for_export_exit(&mut term, 128 + libc::SIGTERM);
            let _ = release.send(());
            service.shutdown().await;
            let raw = String::from_utf8_lossy(&term.bytes);
            assert!(!raw.contains(SETUP_VALUE) && !raw.contains("PRIVATE_ONBOARDING"));
            assert_eq!(raw.matches(ENTER).count(), 1);
            assert_eq!(raw.matches(LEAVE).count(), 1);
            assert_eq!(db.list_sessions().unwrap(), before);
            assert_eq!(db.load_messages(before[0].id).unwrap(), messages);
            assert_eq!(turns.request_count(), 0);
            assert_eq!(titles.request_count(), 0);
            turns.shutdown().await;
            titles.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn emoji_measurement_sigterm_restores_the_screen_before_starting_or_sending() {
    for layout in ["tui", "mini"] {
        for prompt in [true, false] {
            for waiting in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let (mut cmd, db, turns, titles) = continue_fixture(temp.path(), true).await;
                let cassette = temp.path().join("measure-held.jsonl");
                fs::write(&cassette, "{\"status\":400}\n").unwrap();
                let (arrived, ready) = tokio::sync::oneshot::channel();
                let (release, block) = tokio::sync::oneshot::channel();
                let service =
                    MockCassetteServer::start_with_gate(cassette, Some((arrived, block))).await;
                let paths = setup_paths(temp.path());
                fs::write(&paths.global_config,format!("title_model='title-fixture'\n[mcp.servers.probe]\ntransport='streamable_http'\nurl='{}/mcp'\n",service.base_url())).unwrap();
                cmd.args([layout, "--detect-emoji-width"]);
                if prompt {
                    cmd.args(["--prompt", "PRIVATE_BEFORE_MEASUREMENT"]);
                }
                reset_draft_signals(&mut cmd, false);
                let mut term = Pty::attach(cmd, false);
                term.wait("👍🏽");
                term.wait("\x1b[6n");
                assert_ne!(flags(&term.slave), term.initial);
                assert_eq!(service.request_count(), 0);
                if waiting {
                    term.send(b"\x1b[3;10R");
                    tokio::time::timeout(Duration::from_secs(6), ready)
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(service.recorded_requests()[0].body.contains("initialize"));
                    if !prompt {
                        WorkbenchScreen::new().wait(&mut term, &["Connecting MCP", "Type now"]);
                    }
                    signal_owned_terminal(&mut term, libc::SIGTERM);
                } else {
                    // The signal arrives before the outstanding terminal
                    // response. The response can't authorize startup.
                    signal_owned_terminal(&mut term, libc::SIGTERM);
                    term.send(b"\x1b[3;10R");
                }
                wait_for_export_exit(&mut term, 128 + libc::SIGTERM);
                let _ = release.send(());
                assert_eq!(service.request_count(), usize::from(waiting));
                service.shutdown().await;
                let raw = String::from_utf8_lossy(&term.bytes);
                assert_eq!(raw.matches(ENTER).count(), 1);
                assert_eq!(raw.matches(LEAVE).count(), 1);
                assert_eq!(raw.matches("\x1b[6n").count(), 1);
                assert!(!raw.contains(KEY) && !raw.contains("PRIVATE_BEFORE_MEASUREMENT"));
                assert!(!Pty::primary(&term.bytes).contains("👍🏽"));
                assert!(db.list_sessions().unwrap().is_empty());
                assert_eq!(turns.request_count(), 0);
                assert_eq!(titles.request_count(), 0);
                turns.shutdown().await;
                titles.shutdown().await;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn emoji_measurement_hands_off_to_the_live_host_without_replaying_a_launch_prompt() {
    for layout in ["tui", "mini"] {
        for prompt in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (mut cmd, db, turns, titles) = continue_fixture(temp.path(), true).await;
            cmd.args([layout, "--detect-emoji-width"]);
            if prompt {
                cmd.args(["--prompt", "MEASURED_LAUNCH"]);
            }
            reset_draft_signals(&mut cmd, true);
            let mut term = Pty::attach(cmd, false);
            term.wait("👍🏽");
            term.wait("\x1b[6n");
            assert!(db.list_sessions().unwrap().is_empty());
            assert_eq!(turns.request_count(), 0);
            assert_eq!(titles.request_count(), 0);
            signal_owned_terminal(&mut term, libc::SIGHUP);
            term.send(b"\x1b[3;10R");
            let mut screen = WorkbenchScreen::new();
            if prompt {
                screen.wait(&mut term, &["All done", "● ready"]);
            } else {
                screen.wait(&mut term, &["fixture", "● ready"]);
            }
            term.send(b"\x1b[200~NEXT_EDIT\x1b[201~");
            screen.wait(&mut term, &["NEXT_EDIT"]);
            let deadline = Instant::now() + Duration::from_secs(10);
            while prompt && titles.request_count() == 0 {
                term.pump();
                assert!(Instant::now() < deadline && term.child.try_wait().unwrap().is_none());
            }
            term.shutdown_after_width_measurement();
            let sessions = db.list_sessions().unwrap();
            assert_eq!(sessions.len(), 1);
            let messages = db.load_messages(sessions[0].id).unwrap();
            assert_eq!(messages.len(), 2 * usize::from(prompt));
            if prompt {
                assert_eq!(
                    messages[0].parts,
                    [opencode_core::MessagePart::text("MEASURED_LAUNCH")]
                );
            }
            assert_eq!(turns.request_count(), usize::from(prompt));
            assert_eq!(titles.request_count(), usize::from(prompt));
            let primary = Pty::primary(&term.bytes);
            assert!(!primary.contains("NEXT_EDIT") && !primary.contains("MEASURED_LAUNCH"));
            turns.shutdown().await;
            titles.shutdown().await;
        }
    }
}

#[test]
fn emoji_measurement_stays_off_for_mini_scrollback_and_redirected_input() {
    for redirected in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (mut cmd, db, id) = saved(temp.path(), "mini");
        let before = db.load_messages(id).unwrap();
        cmd.args(["--detect-emoji-width", "--session", &id.to_string()]);
        if !redirected {
            cmd.arg("--scrollback");
        }
        let mut term = Pty::attach_input(cmd, false, geometry(30, 120), redirected);
        if redirected {
            drop(term.child.stdin.take().unwrap());
        }
        term.wait("RECENT_REPLY");
        term.shutdown();
        assert!(!String::from_utf8_lossy(&term.bytes).contains("👍🏽"));
        assert_eq!(db.load_messages(id).unwrap(), before);
    }
}
