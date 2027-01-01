use super::*;

#[tokio::test]
async fn read_tool_retries_the_first_unscanned_session_and_pages_its_batch() {
    use crate::runtime::workspace_read::WorkspaceRead;
    use opencode_core::Tool;
    let (db, caller, oldest) = sessions();
    let (ctx, gate) = context(caller, usize::MAX);
    let create = |title| {
        db.create_session(&NewSession::new("w", "m").with_title(title))
            .unwrap()
    };
    let waiting = create("targetword");
    let first = create("recent");
    db.save_message(&Message::text(
        oldest,
        Role::User,
        "targetword private-token",
        1,
    ))
    .unwrap();
    db.save_message(&Message::text(
        waiting.id,
        Role::User,
        format!("targetword {}", "b".repeat(100_000)),
        2,
    ))
    .unwrap();
    db.save_message(&Message::new(
        first.id,
        Role::Assistant,
        vec![MessagePart::text("a".repeat(220_000)); 19],
        3,
    ))
    .unwrap();
    let secrets = StaticEnvSecrets::from_pairs([("SECRET", "private-token")]);
    let tool = WorkspaceRead::new(db, Arc::new(secrets));
    assert_eq!(
        tool.definition().parameters["properties"]["before_session"]["type"],
        "string"
    );
    let read = |value| tool.execute(value, &ctx);
    let path = "history://search";
    let query = "targetword";
    let expected = format!("{}:{}", first.id, first.updated_at);
    assert!(matches!(
        read(json!({"path":"readme","before_session":expected})).await,
        Err(ToolError::InvalidInput(_))
    ));
    assert!(gate.targets.lock().unwrap().is_empty());
    let limited = read(json!({"path":path,"query":query})).await.unwrap();
    assert_eq!(limited.metadata["count"], 0);
    assert_eq!(limited.metadata["scanned_sessions"], 1);
    assert_eq!(limited.metadata["next_before_session"], expected);
    assert!(limited.metadata["partial_anchor"].is_null());
    assert!(limited.content.contains("before the next session"));
    assert!(!limited.content.contains(&waiting.id.to_string()));
    let batch = json!({"path":path,"query":query,"before_session":expected,"limit":1});
    let next = read(batch.clone()).await.unwrap();
    assert_eq!(next.metadata["count"], 2);
    assert_eq!(next.metadata["next_offset"], 2);
    assert!(next.content.contains(&waiting.id.to_string()));
    assert!(!next.content.contains(&oldest.to_string()));
    let mut last = batch;
    last["offset"] = next.metadata["next_offset"].clone();
    let end = read(last).await.unwrap();
    assert!(end.content.contains(&oldest.to_string()));
    assert!(!end.content.contains("private-token"));
    assert!(end.metadata["next_offset"].is_null());
    assert!(end.metadata["next_before_session"].is_null());
    assert_eq!(*gate.targets.lock().unwrap(), [path; 3]);
}

#[tokio::test]
async fn a_session_cursor_cannot_escape_the_approved_scope_or_restart_a_scan() {
    let (db, caller, parent) = sessions();
    let worker = db
        .create_session(&NewSession::new("w", "m").with_parent_id(parent))
        .unwrap();
    let foreign = db
        .create_session(&NewSession::new("other", "m").with_title("private-token"))
        .unwrap();
    let (ctx, gate) = context(caller, usize::MAX);
    let secrets = StaticEnvSecrets::from_pairs([("SECRET", "private-token")]);
    let run = |value| execute(&ctx, value, &db, &secrets);
    let path = "history://search";
    let cursor = format!("{}:{}", worker.id, worker.updated_at);
    for args in [
        json!({"path":path,"before_session":null}),
        json!({"path":path,"before_session":"private-token"}),
        json!({"path":path,"before_session":format!("{}:private-token", worker.id)}),
        json!({"path":path,"before_session":format!("{cursor}:private-token")}),
        json!({"path":path,"before_session":format!("{}:+{}",worker.id,worker.updated_at)}),
        json!({"path":format!("history://{parent}"),"before_session":cursor}),
        json!({"path":path,"before_session":cursor,"direction":"before"}),
    ] {
        let error = run(args).await.unwrap_err();
        assert!(!error.to_string().contains("private-token"));
    }
    assert!(gate.targets.lock().unwrap().is_empty());
    for args in [
        json!({"path":path,"before_session":cursor}),
        json!({"path":path,"subagents":true,"before_session":cursor,"until":"1970-01-02"}),
        json!({"path":path,"subagents":true,"before_session":format!("{}:{}",foreign.id,foreign.updated_at)}),
    ] {
        assert_eq!(
            run(args).await.unwrap_err().to_string(),
            unavailable().to_string()
        );
    }
    let approved = json!({"path":path,"subagents":true,"before_session":cursor});
    let (restricted, denied) = context(caller, 1);
    assert!(matches!(
        execute(&restricted, approved.clone(), &db, &secrets).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert_eq!(
        *denied.targets.lock().unwrap(),
        [path, "history://subagents/search"]
    );
    let page = run(approved.clone()).await.unwrap();
    assert!(page.content.contains(&parent.to_string()));
    assert!(!page.content.contains("private-token"));
    db.update_session_title(worker.id, "changed").unwrap();
    assert_eq!(
        run(approved).await.unwrap_err().to_string(),
        unavailable().to_string()
    );
}

#[tokio::test]
async fn listing_and_empty_search_can_advance_past_256_sessions() {
    let (db, caller, oldest) = sessions();
    let (ctx, gate) = context(caller, usize::MAX);
    let secrets = StaticEnvSecrets::from_pairs([("SECRET", "private-title")]);
    db.save_message(&Message::text(
        oldest,
        Role::User,
        "targetword private-title",
        5,
    ))
    .unwrap();
    let recent = (0..256)
        .map(|i| {
            db.create_session(&NewSession::new("w", "m").with_title(format!("Recent {i}")))
                .unwrap()
        })
        .collect::<Vec<_>>();
    let read = |args| execute(&ctx, args, &db, &secrets);
    let path = "history://search";
    let first = read(json!({"path":path,"limit":2})).await.unwrap();
    assert_eq!(first.metadata["count"], 256);
    assert_eq!(first.metadata["next_offset"], 3);
    assert!(first.metadata["next_before_session"].is_null());
    let last = read(json!({"path":path,"offset":256})).await.unwrap();
    assert!(last.content.contains(&recent[0].id.to_string()));
    let cursor = format!("{}:{}", recent[0].id, recent[0].updated_at);
    assert_eq!(last.metadata["next_before_session"], cursor);
    assert!(last.content.contains(&format!("before_session={cursor}")));
    let query = "targetword";
    let empty = read(json!({"path":path,"query":query})).await.unwrap();
    assert_eq!(empty.metadata["count"], 0);
    assert_eq!(empty.metadata["next_before_session"], cursor);
    assert!(empty.content.contains(&format!("before_session={cursor}")));
    let found = read(json!({"path":path,"query":query,"before_session":cursor}))
        .await
        .unwrap();
    assert_eq!(found.metadata["count"], 1);
    assert!(found.content.contains(&oldest.to_string()));
    assert!(found.content.contains("targetword ***"));
    assert!(!found.content.contains("private-title"));
    assert!(found.metadata["next_before_session"].is_null());
    let end = read(json!({"path":path,"before_session":cursor}))
        .await
        .unwrap();
    assert!(end.content.contains(&oldest.to_string()));
    assert!(!end.content.contains(&recent[0].id.to_string()));
    assert!(end.metadata["next_offset"].is_null());
    assert!(end.metadata["next_before_session"].is_null());
    assert_eq!(*gate.targets.lock().unwrap(), [path; 5]);
}

#[tokio::test]
async fn workspace_history_marks_partial_sessions_and_continues_past_the_byte_budget() {
    let (db, caller, older) = sessions();
    let (ctx, _) = context(caller, usize::MAX);
    let secrets = StaticEnvSecrets::from_pairs([("SECRET", "private-token")]);
    db.save_message(&Message::text(
        older,
        Role::Assistant,
        "older targetword",
        4,
    ))
    .unwrap();
    let newest = db.create_session(&NewSession::new("w", "m")).unwrap().id;
    db.save_message(&Message::text(
        newest,
        Role::User,
        "targetword private-token",
        5,
    ))
    .unwrap();
    for n in 6..26 {
        db.save_message(&Message::text(newest, Role::User, "a".repeat(220_000), n))
            .unwrap();
    }
    let read = |args| execute(&ctx, args, &db, &secrets);
    let path = "history://search";
    let query = "targetword";
    let limited = read(json!({"path":path,"query":query})).await.unwrap();
    assert_eq!(limited.metadata["count"], 0);
    assert_eq!(limited.metadata["partial_session"], newest.to_string());
    assert!(limited.content.contains("4 MiB"));
    assert!(limited.content.contains("direction=before"));
    let at = limited.metadata["partial_anchor"].as_str().unwrap();
    assert!(limited.content.contains(at));
    let scoped = read(json!({"path":format!("history://{newest}"),"query":query,"anchor":at,"direction":"before"}))
        .await
        .unwrap();
    assert_eq!(scoped.metadata["count"], 1);
    assert!(scoped.content.contains("targetword ***"));
    assert!(!scoped.content.contains("private-token"));
    let cursor = limited.metadata["next_before_session"].as_str().unwrap();
    let found = read(json!({"path":path,"query":query,"before_session":cursor}))
        .await
        .unwrap();
    assert!(found.content.contains("older targetword"));
    assert_eq!(found.metadata["count"], 1);
    assert!(found.metadata["next_before_session"].is_null());
    assert!(found.metadata["partial_session"].is_null());
}

#[tokio::test]
async fn workspace_read_recovers_a_long_line_with_fresh_consent_and_directory_guidance() {
    use crate::runtime::workspace_read::WorkspaceRead;
    use opencode_core::{agent::MAX_TOOL_OUTPUT_BYTES, Tool};
    let (db, caller, _) = sessions();
    let (mut ctx, gate) = context(caller, usize::MAX);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    ctx.workspace_root = root.clone();
    ctx.working_dir = root.clone();
    std::fs::create_dir(root.join("nested")).unwrap();
    let rules = root.join("nested/AGENTS.md");
    let path = root.join("nested/packed.js");
    let body = format!(
        "function packed(){{return 'private-token{}';}}",
        "🍎".repeat(25000)
    );
    std::fs::write(path, format!("head\n{body}\nlast\n")).unwrap();
    let provider = StaticEnvSecrets::from_pairs([("TEST", "private-token")]);
    let tool = WorkspaceRead::new(db, Arc::new(provider));
    assert!(tool.definition().description.contains("column to 1"));
    let read = |args| tool.execute(args, &ctx);
    let first = read(json!({"path":"nested/packed.js"})).await.unwrap();
    assert!(first
        .content
        .contains("2: [line too long for one page, omitted]"));
    assert!(first.content.contains("column=1"));
    assert!(!first.content.contains("private-token"));
    std::fs::write(rules, format!("Read me {}", "z".repeat(11500))).unwrap();
    let mut column = 1;
    let mut complete = String::new();
    loop {
        let out = read(json!({"path":"nested/packed.js","offset":2,"column":column}))
            .await
            .unwrap();
        assert_eq!(out.metadata["column"], column);
        assert!(out.content.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert_eq!(out.content.contains("Read me"), column == 1);
        assert!(!out.content.contains("private-token"));
        let fragment = out
            .content
            .lines()
            .find_map(|s| s.strip_prefix("2: "))
            .unwrap();
        assert!(!fragment.is_empty());
        complete.push_str(fragment);
        if !out.truncated {
            assert!(out.content.contains("End of line 2"));
            break;
        }
        column += fragment.chars().count();
        assert!(column <= body.len());
        assert_eq!(out.metadata["next_column"], column);
        assert!(out.content.contains(&format!("offset=2 column={column}")));
    }
    assert_eq!(complete, body.replace("private-token", "***"));
    assert!(
        gate.targets
            .lock()
            .unwrap()
            .iter()
            .filter(|path| path.ends_with("nested/packed.js"))
            .count()
            >= 3
    );
}

#[tokio::test]
async fn deeper_search_finds_hidden_by_age_text_only_after_both_decisions() {
    use crate::runtime::workspace_read::WorkspaceRead;
    use opencode_core::Tool;
    let (db, caller, old) = sessions();
    let child = db
        .create_session(&NewSession::new("w", "m").with_parent_id(old))
        .unwrap()
        .id;
    let foreign = db
        .create_session(&NewSession::new("other", "m"))
        .unwrap()
        .id;
    for id in [child, foreign, caller] {
        db.save_message(&Message::text(
            id,
            Role::User,
            "marigold restricted-check",
            1,
        ))
        .unwrap();
    }
    db.save_message(&Message::text(old, Role::User, "marigold private-token", 1))
        .unwrap();
    db.save_message(&Message::text(
        old,
        Role::User,
        "<background-result id=\"1\">restricted-check",
        2,
    ))
    .unwrap();
    db.save_message(&Message::new(
        old,
        Role::Assistant,
        vec![MessagePart::text("unrelated line"); RECALL_MATCH_LIMIT],
        3,
    ))
    .unwrap();
    let secrets = StaticEnvSecrets::from_pairs([("KEY", "private-token")]);
    let tool = WorkspaceRead::new(db, Arc::new(secrets));
    assert_eq!(
        tool.definition().parameters["properties"]["deep"]["type"],
        "boolean"
    );
    let path = "history://search";
    let query = "marigold";
    let args = json!({"path":path,"query":query,"deep":true});
    let (ctx, gate) = context(caller, usize::MAX);
    let recent = tool
        .execute(json!({"path":path,"query":query}), &ctx)
        .await
        .unwrap();
    assert_eq!(recent.metadata["count"], 0);
    assert_eq!(recent.metadata["limited_sessions"], 1);
    assert!(recent.content.contains("deep=true"));
    assert!(
        !recent.content.contains("private-title") && !recent.content.contains(&old.to_string())
    );
    let (denied, seen) = context(caller, 1);
    assert!(tool.execute(args.clone(), &denied).await.is_err());
    assert_eq!(
        *seen.targets.lock().unwrap(),
        [path, "history://search/deep"]
    );
    let found = tool.execute(args, &ctx).await.unwrap();
    assert_eq!(
        *gate.targets.lock().unwrap(),
        [path, path, "history://search/deep"]
    );
    assert_eq!(found.metadata["count"], 1);
    assert!(found.content.contains("marigold") && found.content.contains(&old.to_string()));
    assert!(!found.content.contains("private-token"));
    assert!(!found.content.contains("restricted-check"));
    for needle in ["private-token", "restricted-check"] {
        let answer = tool
            .execute(json!({"path":path,"query":needle,"deep":true}), &ctx)
            .await
            .unwrap();
        assert_eq!(answer.metadata["count"], 0);
    }
    let (third, permissions) = context(caller, 2);
    let all = json!({"path":path,"query":query,"deep":true,"subagents":true});
    assert!(tool.execute(all.clone(), &third).await.is_err());
    assert_eq!(
        *permissions.targets.lock().unwrap(),
        [path, "history://subagents/search", "history://search/deep"]
    );
    let children = tool.execute(all, &ctx).await.unwrap();
    assert_eq!(children.metadata["count"], 2);
    assert!(children.content.contains(&child.to_string()));
    assert!(
        !children.content.contains(&foreign.to_string())
            && !children.content.contains(&caller.to_string())
    );
}

#[tokio::test]
async fn deep_scan_requires_a_workspace_query_and_cancellation_stops_before_a_read() {
    use crate::runtime::workspace_read::WorkspaceRead;
    use opencode_core::Tool;
    let (db, caller, other) = sessions();
    let (ctx, gate) = context(caller, usize::MAX);
    let tool = WorkspaceRead::new(
        db,
        Arc::new(StaticEnvSecrets::from_pairs([("KEY", "private-token")])),
    );
    for args in [
        json!({"path":"example.txt","deep":true}),
        json!({"path":"history://search","deep":true}),
        json!({"path":"history://search","query":"   ","deep":true}),
        json!({"path":"history://search","query":"needle","deep":true,"calls":true}),
        json!({"path":"history://earlier","query":"needle","deep":true}),
        json!({"path":format!("history://{other}"),"query":"needle","deep":true}),
        json!({"path":"history://search","query":"needle","deep":true,"anchor":other}),
    ] {
        assert!(tool.execute(args, &ctx).await.is_err());
    }
    ctx.cancel.cancel();
    assert!(matches!(
        tool.execute(
            json!({"path":"history://search","query":"needle","deep":true}),
            &ctx
        )
        .await,
        Err(ToolError::Cancelled)
    ));
    assert!(gate.targets.lock().unwrap().is_empty());
}

#[tokio::test]
async fn deeper_search_continues_an_empty_page_in_the_same_chat_and_older_sessions() {
    let (db, caller, older) = sessions();
    let (ctx, _) = context(caller, usize::MAX);
    let secrets = StaticEnvSecrets::from_pairs([("KEY", "private-token")]);
    db.save_message(&Message::text(
        older,
        Role::Assistant,
        "marigold in older session",
        1,
    ))
    .unwrap();
    let latest = db.create_session(&NewSession::new("w", "m")).unwrap().id;
    db.save_message(&Message::text(
        latest,
        Role::Assistant,
        "marigold at start",
        2,
    ))
    .unwrap();
    db.save_message(&Message::new(
        latest,
        Role::Assistant,
        vec![MessagePart::text("filler"); DEEP_MATCH_LIMIT],
        3,
    ))
    .unwrap();
    let read = |args| execute(&ctx, args, &db, &secrets);
    let path = "history://search";
    let query = "marigold";
    let first = read(json!({"path":path,"query":query,"deep":true}))
        .await
        .unwrap();
    assert_eq!(first.metadata["count"], 0);
    assert_eq!(first.metadata["partial_session"], latest.to_string());
    let anchor = first.metadata["partial_anchor"].as_str().unwrap();
    let cursor = first.metadata["next_before_session"].as_str().unwrap();
    assert!(
        first.content.contains(anchor)
            && first.content.contains(cursor)
            && first.content.contains("4096-entry")
    );
    let rest=read(json!({"path":format!("history://{latest}"),"query":query,"anchor":anchor,"direction":"before"})).await.unwrap();
    assert!(rest.content.contains("marigold at start"));
    let next = read(json!({"path":path,"query":query,"deep":true,"before_session":cursor}))
        .await
        .unwrap();
    assert!(next.content.contains("marigold in older session"));
    assert_eq!(next.metadata["count"], 1);
    assert!(next.metadata["next_before_session"].is_null());
}
