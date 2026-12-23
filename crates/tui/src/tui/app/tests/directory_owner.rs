use super::*;

fn pin(path: &std::path::Path) -> crate::worktrees::WorkspaceDirectory {
    let path = crate::runtime::strip_verbatim_prefix(path.canonicalize().unwrap());
    crate::worktrees::WorkspaceDirectory::open(&path).unwrap()
}

fn relocate(src: &std::path::Path, dest: &std::path::Path) {
    std::fs::rename(src, dest)
        .unwrap_or_else(|err| panic!("rename {} to {}: {err}", src.display(), dest.display()));
}

fn replace_folder(path: &std::path::Path) {
    let former = pin(path);
    relocate(path, &path.with_extension("old"));
    std::fs::create_dir(path).unwrap();
    assert!(!former.is_current());
}

// Windows won't rename an ancestor of an open directory. Park each
// pinned descendant separately, deepest first, then put the original
// children back. Only the directory under test changes identity.
fn replace_ancestor(fixture: &TuiFixture, root: bool) {
    let workspace = &fixture.workspace;
    let source = workspace.join("initial");
    let target = source.join("desired");
    let original_target = pin(&target);
    let original_source = pin(&source);
    let parked_target = workspace.with_extension("target");
    relocate(&target, &parked_target);
    if root {
        let config = fixture.read_workspace_file("opencode.toml");
        let parked_source = workspace.with_extension("source");
        relocate(&source, &parked_source);
        replace_folder(workspace);
        fixture.write_workspace_file("opencode.toml", &config);
        relocate(&parked_source, &source);
    } else {
        replace_folder(&source);
    }
    relocate(&parked_target, &target);
    assert!(original_target.is_current());
    assert_eq!(original_source.is_current(), root);
}

#[tokio::test(flavor = "current_thread")]
async fn manual_cd_keeps_the_newer_folder_and_denies_replaced_owners_and_physical_targets() {
    let provider = MockAnthropic::start().await;
    let mut changes = Vec::new();
    for granted in [false, true] {
        for cause in [
            "folder",
            "archive",
            "agent",
            "mode",
            "model",
            "policy",
            "destination",
            "same source",
            "root",
        ] {
            let fixture = TuiFixture::new(&provider.base_url);
            fixture.write_global_config("[permissions]\nread=\"ask\"\n");
            fixture.write_workspace_file("initial/desired/test.txt", "ok");
            fixture.write_workspace_file("newer/test.txt", "keep");
            let mut host = test_host(&fixture).await;
            let id = host.session_id;
            let repo = host.runtime.repository.clone();
            let key = host.runtime.workspace_key.clone();
            assert!(repo.set_manual_directory(id, &key, "initial").unwrap());
            submit_draft(&mut host, "/cd desired").await;
            answer_read_prompt(&mut host, &format!("{key}/initial/desired"), 'x').await;
            if granted {
                // The command task cannot resume on this single-threaded
                // runtime until we yield, even after the UI sends its answer.
                host_key_plain(&mut host, KeyCode::Char('y')).await;
            }
            let expected = if cause == "folder" {
                "newer"
            } else {
                "initial"
            };
            match cause {
                "folder" => assert!(repo.set_manual_directory(id, &key, "newer").unwrap()),
                "archive" => repo.set_session_archived(id, true).unwrap(),
                "agent" => {
                    repo.set_session_agent(id, Some("different")).unwrap();
                }
                "mode" => {
                    repo.update_session_mode(id, AgentMode::Plan).unwrap();
                }
                "model" => {
                    repo.update_session_model(id, "other").unwrap();
                }
                "policy" => fixture.write_global_config("[permissions]\nread=\"deny\"\n"),
                "destination" => replace_folder(&fixture.workspace.join("initial/desired")),
                "same source" => replace_ancestor(&fixture, false),
                "root" => replace_ancestor(&fixture, true),
                _ => unreachable!(),
            }
            if !granted {
                host_key_plain(&mut host, KeyCode::Char('y')).await;
            }
            let notice = finish_local_command(&mut host).await;
            let actual = repo.session_directory(id, &key).unwrap();
            if actual.as_deref() != Some(expected) || notice.contains("Working directory") {
                changes.push((granted, cause, actual));
            }
            assert!(host.state.pending_permission.is_none());
            assert!(repo.load_messages(id).unwrap().is_empty());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
    assert!(
        changes.is_empty(),
        "manual cd overrode changed contexts: {changes:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn manual_cd_will_not_apply_a_preapproved_change_after_replacement_or_cancellation() {
    let provider = MockAnthropic::start().await;
    for cause in [
        "owner",
        "agent",
        "destination",
        "current",
        "cancel",
        "plan",
        "reset",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        f.write_global_config("[permissions]\nread=\"allow\"\n");
        f.write_workspace_file("sub/file", "ok");
        let mut host = test_host(&f).await;
        let id = host.session_id;
        let db = host.runtime.repository.clone();
        let key = host.runtime.workspace_key.clone();
        let reset = cause == "reset";
        if reset || cause == "plan" {
            host_key_plain(&mut host, KeyCode::Tab).await;
            assert_eq!(host.state.mode, AgentMode::Plan);
        }
        if reset {
            assert!(db
                .set_manual_directory(id, &key, "no-longer-there")
                .unwrap());
        }
        submit_draft(&mut host, if reset { "/cd --reset" } else { "/cd sub" }).await;
        assert!(host.active_job.is_some(), "{cause}");
        match cause {
            "owner" => db.set_session_archived(id, true).unwrap(),
            "agent" => {
                db.set_session_agent(id, Some("new")).unwrap();
            }
            "destination" => replace_folder(&f.workspace.join("sub")),
            "current" => assert!(db.set_manual_directory(id, &key, ".").unwrap()),
            "cancel" => host.execute_effect(Effect::CancelTurn).await,
            _ => {}
        }
        let result = finish_local_command(&mut host).await;
        if cause == "cancel" {
            assert!(result.contains("cancelled"), "{result}");
        }
        assert_eq!(
            result.contains("Working directory"),
            reset || cause == "plan",
            "{cause}: {result}"
        );
        let expected = match cause {
            "current" | "reset" => Some("."),
            "plan" => Some("sub"),
            _ => None,
        };
        assert_eq!(
            db.session_directory(id, &key).unwrap().as_deref(),
            expected,
            "{cause}"
        );
        assert!(host.directory_access.is_none() && host.active_job.is_none());
        assert!(db.load_messages(id).unwrap().is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn manual_cd_requires_a_deliberate_verb_and_the_exact_idle_draft() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread=\"allow\"\n");
    f.write_workspace_file("sub/inner/file", "ok");
    for cause in [
        "pasted",
        "prefix",
        "set",
        "history",
        "selection",
        "selected prefix",
        "stale",
        "interleaved",
        "argument",
        "picker suffix",
        "replaced choice",
        "picker prefix",
        "typed path",
        "pasted path",
        "pasted separator",
        "choice",
    ] {
        let mut host = test_host(&f).await;
        let id = host.session_id;
        let db = host.runtime.repository.clone();
        let key = host.runtime.workspace_key.clone();
        let line = "/cd sub";
        match cause {
            "pasted" => host.state.handle_paste(line),
            "prefix" => {
                host.state.handle_paste("/c");
                type_into(&mut host.state, "d sub");
            }
            "set" => host.state.composer.set_text(line),
            "history" => {
                host.state.composer.record_prompt(line);
                assert!(host.state.composer.history_prev());
            }
            "pasted separator" => {
                type_into(&mut host.state, "/cd");
                host.state.handle_paste(" sub");
            }
            "pasted path" => {
                type_into(&mut host.state, "/CD ");
                host.state.handle_paste("'sub'");
            }
            "choice" | "replaced choice" | "picker prefix" | "picker suffix" => {
                let text = match cause {
                    "picker prefix" => "/cd inner @s",
                    "picker suffix" => "/cd @s inner",
                    _ => "/cd @s",
                };
                host.state.composer.set_text(text);
                let start = text.find('@').unwrap();
                while host.state.composer.cursor() > start + 2 {
                    host.state.composer.move_left();
                }
                host.state.insert_workspace_file("s", 0, start, "sub");
                if cause == "replaced choice" {
                    host.state.composer.select_all();
                    host.state.handle_paste(line);
                }
            }
            _ => type_into(&mut host.state, line),
        }
        match cause {
            "selection" => host.state.composer.select_all(),
            "selected prefix" => {
                host.state.composer.select_all();
                host.state.handle_paste(line);
            }
            "stale" => host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1),
            _ => {}
        }
        let repeat =
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
        assert!(
            host.state.handle_key(repeat, Instant::now()).is_empty(),
            "{cause}"
        );
        let effects = press_key(&mut host.state, KeyCode::Enter);
        match cause {
            "interleaved" => host.state.composer.set_text(line),
            "argument" => type_into(&mut host.state, "/inner"),
            _ => {}
        }
        let draft = host.state.composer.text();
        for effect in effects {
            host.execute_effect(effect).await;
        }
        let accepted = matches!(
            cause,
            "typed path" | "pasted path" | "pasted separator" | "choice"
        );
        assert_eq!(host.active_job.is_some(), accepted, "{cause} {draft}");
        if accepted {
            assert!(finish_local_command(&mut host)
                .await
                .contains("Working directory"));
            assert!(host.state.composer.is_empty());
        } else {
            assert_eq!(host.state.composer.text(), draft);
            assert!(host.state.pending_permission.is_none());
        }
        assert_eq!(
            db.session_directory(id, &key).unwrap().as_deref(),
            accepted.then_some("sub"),
            "{cause}"
        );
        assert!(db.load_messages(id).unwrap().is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn replacing_the_displayed_workspace_blocks_navigation_and_shell_before_submission() {
    let provider = MockAnthropic::start().await;
    for line in ["/cd sub", "!echo blocked > private-marker.txt"] {
        let f = TuiFixture::new(&provider.base_url);
        f.write_global_config("[permissions]\nread=\"allow\"\nshell=\"allow\"\n");
        let mut host = test_host(&f).await;
        let config = std::fs::read(f.workspace.join("opencode.toml")).unwrap();
        replace_folder(&f.workspace);
        std::fs::write(f.workspace.join("opencode.toml"), config).unwrap();
        std::fs::create_dir(f.workspace.join("sub")).unwrap();
        submit_draft(&mut host, line).await;
        assert!(host.active_job.is_none());
        assert!(host.state.pending_permission.is_none());
        assert!(!f.workspace.join("private-marker.txt").exists());
        let repo = &host.runtime.repository;
        assert!(repo.load_messages(host.session_id).unwrap().is_empty());
        assert_eq!(
            repo.session_directory(host.session_id, &host.runtime.workspace_key)
                .unwrap(),
            None
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn manual_cd_requires_both_alias_and_physical_read_grants_for_the_same_folder() {
    use std::os::unix::fs::symlink;
    let provider = MockAnthropic::start().await;
    for case in ["unchanged", "retarget", "deny"] {
        let f = TuiFixture::new(&provider.base_url);
        f.write_global_config("[permissions]\nread=\"ask\"\n");
        f.write_workspace_file("target/example", "never read");
        f.write_workspace_file("other/example", "never read");
        let link = f.workspace.join("alias");
        symlink("target", &link).unwrap();
        let mut host = test_host(&f).await;
        let key = host.runtime.workspace_key.clone();
        submit_draft(&mut host, "/cd alias").await;
        answer_read_prompt(&mut host, &format!("{key}/alias"), 'y').await;
        answer_read_prompt(&mut host, &format!("{key}/target"), 'x').await;
        if case == "retarget" {
            std::fs::remove_file(&link).unwrap();
            symlink("other", &link).unwrap();
        }
        host_key_plain(
            &mut host,
            KeyCode::Char(if case == "deny" { 'n' } else { 'y' }),
        )
        .await;
        let notice = finish_local_command(&mut host).await;
        assert!(
            notice.contains(if case == "unchanged" {
                "Working directory"
            } else {
                "denied"
            }),
            "{case} {notice}"
        );
        assert_eq!(
            host.runtime
                .repository
                .session_directory(host.session_id, &key)
                .unwrap()
                .as_deref(),
            (case == "unchanged").then_some("target")
        );
        assert!(host
            .runtime
            .repository
            .list_approvals(&key)
            .unwrap()
            .is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn manual_cd_rechecks_fresh_saved_read_denials_on_parents_through_commit() {
    use opencode_core::{PermissionAction, PermissionEffect};
    let provider = MockAnthropic::start().await;
    let mut failures = Vec::new();
    for granted in [false, true] {
        for case in ["ancestor", "leaf", "unrelated"] {
            let f = TuiFixture::new(&provider.base_url);
            f.write_global_config("[permissions]\nread='ask'\n");
            f.write_workspace_file("parent/child/file", "ok");
            let mut h = test_host(&f).await;
            let key = h.runtime.workspace_key.clone();
            let target = format!("{key}/parent/child");
            submit_draft(&mut h, "/cd parent/child").await;
            answer_read_prompt(&mut h, &target, 'x').await;
            if granted {
                host_key_plain(&mut h, KeyCode::Char('y')).await;
            }
            let deny = match case {
                "ancestor" => format!("{key}/parent"),
                "leaf" => target,
                _ => format!("{key}/other"),
            };
            h.runtime
                .repository
                .upsert_approval(&key, PermissionAction::Read, &deny, PermissionEffect::Deny)
                .unwrap();
            if !granted {
                host_key_plain(&mut h, KeyCode::Char('y')).await;
            }
            let notice = finish_local_command(&mut h).await;
            let changed = h
                .runtime
                .repository
                .session_directory(h.session_id, &key)
                .unwrap();
            if changed.as_deref() != (case == "unrelated").then_some("parent/child")
                || notice.contains("Working directory") != (case == "unrelated")
            {
                failures.push((granted, case, changed));
            }
            assert!(h.directory_access.is_none() && h.state.pending_permission.is_none());
            assert!(h
                .runtime
                .repository
                .load_messages(h.session_id)
                .unwrap()
                .is_empty());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
    assert!(
        failures.is_empty(),
        "unexpected manual cd authorities {failures:?}"
    );
}
