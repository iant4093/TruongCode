use super::*;
use crate::local_context::LocalContext;

async fn start(host: &mut Host, command: &str) {
    host.state.composer.clear();
    host.state.close_overlay();
    submit_draft(host, command).await;
    assert!(matches!(review(host).phase, Phase::Confirm));
    assert_eq!(host.state.composer.text(), command);
    assert!(host.active_excerpt.is_none());
}

async fn read(host: &mut Host) {
    let screen = display(host, 106, 26);
    assert!(
        screen.contains("Read this file?") || screen.contains("List this folder?"),
        "{screen}"
    );
    host_key_plain(host, KeyCode::Enter).await;
}

async fn preview(host: &mut Host, command: &str) {
    start(host, command).await;
    read(host).await;
    finish(host).await;
    let screen = display(host, 108, 29);
    assert!(screen.contains("Preview local context"), "{screen}");
}

#[tokio::test]
async fn whole_file_is_user_reviewed_preserves_unicode_crlf_and_never_sends_on_insert() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nread = \"ask\"\n");
        let body = "hello λ\r\n\t世界\r\n~~~~\r\n# heading\n";
        fixture.write_workspace_file("notes/file one.rs", body);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(0);
        host.state.mini_quiet = mini;
        let command = "/context file \"notes/file one.rs\"";
        start(&mut host, command).await;
        for (width, height) in [(29, 7), (80, 6)] {
            display(&mut host, width, height);
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert!(host.active_excerpt.is_none());
        }
        read(&mut host).await;
        approval(&mut host).await;
        let request = &host.state.pending_permission.as_ref().unwrap().request;
        assert_eq!(request.action, PermissionAction::Read);
        assert!(request.target.ends_with("/notes/file one.rs"));
        assert!(display(&mut host, 105, 25).contains("permission required"));
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        finish(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Preview(_)));
        insert(&mut host).await;
        assert_eq!(host.state.composer.text(), command);
        let screen = display(&mut host, 109, 26);
        for expected in ["Preview local context", "hello λ", "Ctrl+Y"] {
            assert!(screen.contains(expected), "{screen}");
        }
        let repeated = KeyEvent::new_with_kind(
            KeyCode::Char('y'),
            KeyModifiers::CONTROL,
            KeyEventKind::Repeat,
        );
        assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
        assert_eq!(host.state.composer.text(), command);
        insert(&mut host).await;
        assert!(host.state.overlay.is_none());
        let formatted = LocalContext::file("file one.rs", body.into())
            .unwrap()
            .formatted();
        assert_eq!(host.state.composer.text(), format!("{formatted}\n\n"));
        assert!(!host.state.busy && host.state.composer.history().is_empty());
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn directory_context_lists_only_authorized_immediate_names_and_rechecks_the_snapshot() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread = \"allow\"\n");
    f.write_workspace_file("opencode.toml", &(f.read_workspace_file("opencode.toml") + "\n[permissions]\nread = { \"**/private-dir\" = \"deny\", \"**/denied.rs\" = \"deny\" }\nglob = { \"**/skip.txt\" = \"deny\" }\n"));
    for path in [
        "z.rs",
        "folder space/secret-child",
        "private-dir/private-child",
        ".hidden",
        "denied.rs",
        "skip.txt",
        "a.txt",
    ] {
        f.write_workspace_file(&format!("src/{path}"), "NO-FILE-BODIES");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(f._root.path(), f.workspace.join("src/external")).unwrap();
    let mut host = test_host(&f).await;
    let command = "/context dir src";
    preview(&mut host, command).await;
    let screen = display(&mut host, 94, 28);
    for hidden in [
        "NO-FILE-BODIES",
        "private-dir",
        "secret-child",
        "external",
        "denied.rs",
        ".hidden",
        "skip.txt",
    ] {
        assert!(!screen.contains(hidden), "leaked {hidden}");
    }
    f.write_workspace_file("src/new.txt", "never share");
    insert(&mut host).await;
    assert!(matches!(review(&host).phase, Phase::Failed(_)));
    assert_eq!(host.state.composer.text(), command);
    host_key_plain(&mut host, KeyCode::Esc).await;
    preview(&mut host, command).await;
    insert(&mut host).await;
    let expected = LocalContext::directory(
        "src",
        [
            ("z.rs".into(), false),
            ("a.txt".into(), false),
            ("new.txt".into(), false),
            ("folder space".into(), true),
        ],
    )
    .unwrap()
    .formatted();
    assert_eq!(host.state.composer.text(), format!("{expected}\n\n"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn startup_paste_synthetic_commands_invalid_paths_and_model_drafts_cannot_open_context() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("src/demo.rs", "no implicit read");
    f.write_command("context-template", "/context file src/demo.rs");
    let mut host = test_host(&f).await;
    let command = "/context file src/demo.rs";
    host.submit_initial(command).await;
    assert!(host.state.overlay.is_none() && host.active_excerpt.is_none());
    for line in [
        "/context file ../src",
        "/context dir /",
        "/context dir .hidden",
        "/context file a//b",
        "/context file C:/hidden",
        "/context file \"missing quote",
        "/context file .",
        "/context nope src",
        "/context-template",
    ] {
        host.state.composer.clear();
        submit_draft(&mut host, line).await;
        assert!(!matches!(host.state.overlay, Overlay::Excerpt(_)), "{line}");
        assert!(host.active_excerpt.is_none() && !host.state.busy);
    }
    for paste in [true, false] {
        host.state.close_overlay();
        host.state.composer.clear();
        if paste {
            host.state.handle_paste(command);
        } else {
            host.state.composer.set_text(command);
        }
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(!matches!(host.state.overlay, Overlay::Excerpt(_)));
        assert!(host.active_excerpt.is_none() && !host.state.busy);
        assert_eq!(host.state.composer.text(), command);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn changed_owner_file_secret_or_replaced_draft_revokes_a_context_insertion() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread=\"allow\"\n");
    f.write_workspace_file("plain.txt", "first text");
    let mut host = test_host(&f).await;
    let command = "/context file plain.txt";
    for reason in ["same-text", "archive", "mode", "file", "secret"] {
        preview(&mut host, command).await;
        let session = host.session_id;
        let before = host.state.mode;
        match reason {
            "same-text" => host.state.composer.set_text(command),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(session, true)
                .unwrap(),
            "mode" => host.state.mode = AgentMode::Plan,
            "file" => f.write_workspace_file("plain.txt", "changed on disk"),
            "secret" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "LOCAL_TEST",
                        "changed on disk",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            _ => unreachable!(),
        }
        insert(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Failed(_)), "{reason}");
        assert_eq!(host.state.composer.text(), command);
        host.state.mode = before;
        if reason == "archive" {
            host.runtime
                .repository
                .set_session_archived(session, false)
                .unwrap();
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn links_policy_denials_unsafe_or_oversize_contents_and_private_folders_are_never_inserted() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread=\"allow\"\n");
    f.write_workspace_file(
        "opencode.toml",
        &(f.read_workspace_file("opencode.toml") + "\n[permissions.read]\n'**/denied'='deny'\n"),
    );
    f.write_workspace_file("denied/file.txt", "NO_LEAK");
    f.write_workspace_file("secret.txt", "NO_LEAK tui-test-key");
    f.write_workspace_file("unsafe.txt", "NO_LEAK\u{202e}oops");
    f.write_workspace_file("huge.txt", &"x".repeat(65_537));
    f.write_workspace_file("long.txt", &"line\n".repeat(1001));
    f.write_workspace_file("hidden/.only", "NO_LEAK");
    #[cfg(unix)]
    {
        std::fs::write(f._root.path().join("original"), "NO_LEAK").unwrap();
        std::os::unix::fs::symlink(f._root.path(), f.workspace.join("linked")).unwrap();
        std::os::unix::fs::symlink("secret.txt", f.workspace.join("alias")).unwrap();
    }
    let mut host = test_host(&f).await;
    for selection in [
        "dir denied",
        "file denied/file.txt",
        "file secret.txt",
        "file unsafe.txt",
        "file huge.txt",
        "file long.txt",
        "dir hidden",
        "dir linked",
        "file linked/original",
        "file alias",
    ] {
        let command = format!("/context {selection}");
        start(&mut host, &command).await;
        read(&mut host).await;
        finish(&mut host).await;
        assert!(
            matches!(review(&host).phase, Phase::Failed(_)),
            "{selection}"
        );
        assert!(!display(&mut host, 96, 19).contains("NO_LEAK"));
        assert_eq!(host.state.composer.text(), command);
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn directory_context_omits_ignored_children_but_preserves_an_explicit_file_read() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread='allow'\n");
    f.write_workspace_file(".gitignore", "/docs/field notes/private.txt\n*.log\n");
    f.write_workspace_file("docs/.ignore", "scratch/\n");
    f.write_workspace_file("docs/field notes/.gitignore", "!published.log\n");
    for name in [
        "private.txt",
        "published.log",
        "other.log",
        "scratch/note",
        "visible/child",
    ] {
        f.write_workspace_file(&format!("docs/field notes/{name}"), "PRIVATE_FILE_BODY");
    }
    let mut host = test_host(&f).await;
    preview(&mut host, "/context dir \"docs/field notes\"").await;
    let shown = display(&mut host, 114, 30);
    assert!(shown.contains("published.log") && shown.contains("visible/"));
    for hidden in ["private.txt", "other.log", "scratch/", "PRIVATE_FILE_BODY"] {
        assert!(!shown.contains(hidden), "{hidden}");
    }
    insert(&mut host).await;
    let expected = LocalContext::directory(
        "field notes",
        [
            ("published.log".to_owned(), false),
            ("visible".to_owned(), true),
        ],
    )
    .unwrap()
    .formatted();
    assert_eq!(host.state.composer.text(), format!("{expected}\n\n"));
    preview(&mut host, "/context file \"docs/field notes/private.txt\"").await;
    assert!(display(&mut host, 114, 30).contains("PRIVATE_FILE_BODY"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn directory_context_rechecks_included_and_excluded_names_on_insert() {
    let provider = MockAnthropic::start().await;
    for (picked, pattern) in [(false, "hidden.txt\nshown.txt\n"), (true, "")] {
        let f = TuiFixture::new(&provider.base_url);
        f.write_global_config("[permissions]\nread='allow'\n");
        f.write_workspace_file(".ignore", "hidden.txt\n");
        f.write_workspace_file("listing/hidden.txt", "PRIVATE_BODY");
        f.write_workspace_file("listing/shown.txt", "PRIVATE_BODY");
        f.write_workspace_file("listing/kept.txt", "PRIVATE_BODY");
        let mut host = test_host(&f).await;
        if picked {
            context_options(&mut host, "/context dir @listing").await;
            press(&mut host, KeyCode::Enter).await;
            display(&mut host, 110, 27);
            press(&mut host, KeyCode::Enter).await;
            read(&mut host).await;
            finish(&mut host).await;
        } else {
            preview(&mut host, "/context dir listing").await;
        }
        let shown = display(&mut host, 110, 27);
        assert!(shown.contains("shown.txt") && shown.contains("kept.txt"));
        assert!(!shown.contains("hidden.txt"));
        f.write_workspace_file(".ignore", pattern);
        insert(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Failed(_)));
        assert_eq!(host.state.composer.text(), "/context dir listing");
        context_idle(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn directory_context_rejects_filtered_only_and_ignored_folders() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread='allow'\n");
    f.write_workspace_file(".gitignore", "blocked/\nprivate.txt\n");
    f.write_workspace_file("blocked/sub/one.txt", "PRIVATE_BODY");
    f.write_workspace_file("filtered/private.txt", "PRIVATE_BODY");
    let mut host = test_host(&f).await;
    for argument in ["blocked/sub", "filtered"] {
        let command = format!("/context dir {argument}");
        start(&mut host, &command).await;
        read(&mut host).await;
        finish(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Failed(_)));
        let shown = display(&mut host, 110, 27);
        assert!(!shown.contains("one.txt") && !shown.contains("private.txt"));
        assert_eq!(host.state.composer.text(), command);
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn directory_context_rejects_oversized_and_linked_ignore_rules() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread='allow'\n");
    f.write_workspace_file("docs/visible.txt", "PRIVATE_BODY");
    let mut host = test_host(&f).await;
    let command = "/context dir docs";
    start(&mut host, command).await;
    f.write_workspace_file(
        "docs/.ignore",
        &"#".repeat(crate::local_context::MAX_CONTEXT_BYTES + 1),
    );
    read(&mut host).await;
    finish(&mut host).await;
    assert!(matches!(review(&host).phase, Phase::Failed(_)));
    assert_eq!(host.state.composer.text(), command);
    #[cfg(unix)]
    {
        host_key_plain(&mut host, KeyCode::Esc).await;
        std::fs::remove_file(f.workspace.join("docs/.ignore")).unwrap();
        let external = f._root.path().join("external");
        std::fs::write(&external, "kept.txt\n").unwrap();
        std::os::unix::fs::symlink(&external, f.workspace.join(".gitignore")).unwrap();
        start(&mut host, command).await;
        read(&mut host).await;
        finish(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Failed(_)));
        assert_eq!(host.state.composer.text(), command);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn empty_directory_uses_the_shared_placeholder_and_dot_uses_the_workspace_root() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread=\"allow\"\n");
    std::fs::create_dir(f.workspace.join("empty")).unwrap();
    f.write_workspace_file("readme.txt", "NOT-A-LISTING");
    let mut host = test_host(&f).await;
    preview(&mut host, "/context dir empty").await;
    insert(&mut host).await;
    let expected = LocalContext::directory("empty", []).unwrap().formatted();
    assert_eq!(host.state.composer.text(), format!("{expected}\n\n"));
    preview(&mut host, "/context dir .").await;
    insert(&mut host).await;
    let text = host.state.composer.text();
    assert!(text.contains("empty/") && text.contains("readme.txt"));
    assert!(!text.contains("NOT-A-LISTING"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn long_context_preview_remains_navigable_and_allows_deliberate_insert_without_forced_paging()
{
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread=\"allow\"\n");
    let body = format!("first piece\n{}last piece", "body\n".repeat(75));
    f.write_workspace_file("long.md", &body);
    let mut host = test_host(&f).await;
    preview(&mut host, "/context file long.md").await;
    let page = display(&mut host, 76, 17);
    assert!(page.contains("first piece") && !page.contains("last piece"));
    host_key_plain(&mut host, KeyCode::End).await;
    let page = display(&mut host, 76, 17);
    assert!(page.contains("last piece") && !page.contains("first piece"));
    host_key_plain(&mut host, KeyCode::Home).await;
    display(&mut host, 76, 17);
    insert(&mut host).await;
    assert_eq!(
        host.state.composer.text(),
        format!(
            "{}\n\n",
            LocalContext::file("long.md", body).unwrap().formatted()
        )
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

use super::super::{
    file_search::{finish as finish_names, paths, type_query},
    slash_pointer::key as press,
};

async fn context_options(host: &mut Host, command: &str) {
    type_query(host, command).await;
    host.prepare_file_search(true);
    finish_names(host).await;
    display(host, 110, 30);
}

fn context_idle(host: &Host) {
    assert!(
        host.active_job.is_none()
            && host.active_excerpt.is_none()
            && host.state.pending_permission.is_none()
    );
    assert!(!host.state.has_files() && host.state.composer.history().is_empty());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn typed_context_completion_fills_one_operand_and_keeps_both_approvals() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread='ask'\n");
    let body = "private α body\n";
    f.write_workspace_file("guide notes.txt", body);
    for (mini, code) in [(false, KeyCode::Enter), (true, KeyCode::Tab)] {
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(8);
        host.state.mini_quiet = mini;
        context_options(&mut host, "/context file @guide").await;
        assert_eq!(paths(&host), ["guide notes.txt"]);
        assert!(host.state.direct_command_id().is_some());
        press(&mut host, code).await;
        let filled = "/context file \"guide notes.txt\"";
        assert_eq!(host.state.composer.text(), filled);
        assert!(host.state.overlay.is_none() && host.state.context_paint_pending());
        context_idle(&host);
        press(&mut host, KeyCode::Enter).await;
        display(&mut host, 18, 5);
        press(&mut host, KeyCode::Enter).await;
        assert!(host.state.overlay.is_none());
        let prompt = display(&mut host, 110, 26);
        assert!(!host.state.context_paint_pending() && !prompt.contains(body.trim()));
        assert!(prompt.contains(filled));
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(
            review(&host).ticket.label(),
            "Workspace file · guide notes.txt"
        );
        assert!(matches!(review(&host).phase, Phase::Confirm));
        press(&mut host, KeyCode::Enter).await;
        context_idle(&host);
        read(&mut host).await;
        approval(&mut host).await;
        let request = &host.state.pending_permission.as_ref().unwrap().request;
        assert_eq!(request.action, PermissionAction::Read);
        assert!(request.target.ends_with("/guide notes.txt"));
        let shown = display(&mut host, 110, 25);
        assert!(shown.contains("permission required") && !shown.contains(body.trim()));
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        finish(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Preview(_)));
        insert(&mut host).await;
        assert_eq!(host.state.composer.text(), filled);
        assert!(display(&mut host, 110, 26).contains(body.trim()));
        insert(&mut host).await;
        let expected = LocalContext::file("guide notes.txt", body.into())
            .unwrap()
            .formatted();
        assert_eq!(host.state.composer.text(), format!("{expected}\n\n"));
        context_idle(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn typed_context_completion_handles_tab_drill_and_a_directory_without_reading_children() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread='allow'\n");
    f.write_workspace_file("folder/demo.rs", "private child");
    for kind in ["dir", "file"] {
        let mut host = test_host(&f).await;
        type_query(&mut host, "/conte").await;
        press(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "/context ");
        context_options(&mut host, &format!("{kind} @fol")).await;
        assert_eq!(paths(&host)[0], "folder/");
        if kind == "file" {
            press(&mut host, KeyCode::Tab).await;
            assert_eq!(host.state.composer.text(), "/context file @folder/");
            finish_names(&mut host).await;
            display(&mut host, 106, 26);
            assert_eq!(paths(&host), ["folder/demo.rs"]);
        }
        press(&mut host, KeyCode::Enter).await;
        let command = if kind == "dir" {
            "/context dir folder"
        } else {
            "/context file folder/demo.rs"
        };
        assert_eq!(host.state.composer.text(), command);
        assert!(host.state.overlay.is_none());
        context_idle(&host);
        display(&mut host, 110, 26);
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(review(&host).ticket.source.directory(), kind == "dir");
        read(&mut host).await;
        finish(&mut host).await;
        let screen = display(&mut host, 110, 26);
        assert!(screen.contains("Preview local context"), "{screen}");
        assert_eq!(screen.contains("private child"), kind == "file");
        if kind == "dir" {
            assert!(screen.contains("demo.rs"));
        }
        press(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), command);
        context_idle(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn typed_context_directory_ranks_folders_before_the_limit_and_keeps_the_exact_parent() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    for n in 0..24 {
        f.write_workspace_file(&format!("sample-{n:02}.txt"), "PRIVATE_FILE_BODY");
    }
    f.write_workspace_file("sample library/日本/one.txt", "PRIVATE_FILE_BODY");
    f.write_workspace_file("sample library/loose.txt", "PRIVATE_FILE_BODY");
    f.write_workspace_file("sample library/.hidden/one", "PRIVATE_FILE_BODY");
    f.write_workspace_file("sample library/ignored/one", "PRIVATE_FILE_BODY");
    f.write_workspace_file(".gitignore", "ignored/\n");
    f.write_global_config("[permissions]\nread={\"**/sample-blocked\"=\"deny\"}\n");
    std::fs::create_dir(f.workspace.join("sample-blocked")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("sample library", f.workspace.join("sample-link")).unwrap();
    for mini in [false, true] {
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(8);
        host.state.mini_quiet = mini;
        context_options(&mut host, "/context dir @").await;
        assert!(!paths(&host).is_empty());
        assert!(paths(&host).iter().all(|p| p.ends_with('/')));
        context_options(&mut host, "sample").await;
        let expected = ["sample library/", "sample library/日本/"];
        assert_eq!(paths(&host), expected);
        let screen = display(&mut host, 118, 29);
        assert!(screen.contains("choose folder") && screen.contains("browse folder"));
        assert!(!screen.contains("choose lines") && !screen.contains("PRIVATE_FILE_BODY"));
        press(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "/context dir @sample library/");
        finish_names(&mut host).await;
        display(&mut host, 118, 29);
        assert_eq!(paths(&host), expected);
        press(&mut host, KeyCode::Down).await;
        display(&mut host, 118, 29);
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(
            host.state.composer.text(),
            "/context dir \"sample library/日本\""
        );
        assert!(host.state.context_paint_pending());
        context_idle(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn typed_context_directory_with_a_slash_selects_the_folder_and_expires_after_switching() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("library/child/one", "PRIVATE_FILE_BODY");
    f.write_workspace_file("library/other.txt", "PRIVATE_FILE_BODY");
    for stale in [false, true] {
        let mut host = test_host(&f).await;
        context_options(&mut host, "/context dir @library/").await;
        assert_eq!(paths(&host), ["library/", "library/child/"]);
        let effect = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
        let owner = host.state.session_id;
        if stale {
            host.state.session_id = Some(Uuid::new_v4());
        }
        host.execute_effect(effect).await;
        host.state.session_id = owner;
        assert_eq!(host.state.picked_context_stamp().is_none(), stale);
        assert_eq!(
            host.state.composer.text(),
            if stale {
                "/context dir @library/"
            } else {
                "/context dir library"
            }
        );
        context_idle(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn typed_context_completion_cannot_be_minted_by_paste_replay_or_a_mismatched_path() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("guide.txt", "secret body");
    std::fs::create_dir(f.workspace.join("folder")).unwrap();
    for (case, draft) in [
        ("paste", "/context file @guide"),
        ("paste-suffix", "/context file @guide"),
        ("pasted-prefix", "/context file @guide"),
        ("prepared", "/context file @guide"),
        ("kind", "/context dir @guide"),
        ("directory", "/context file @folder"),
        ("range", "/context file @guide#1"),
        ("embedded", "/context file unrelated @guide"),
        ("named", "/reference @guide"),
    ] {
        let mut host = test_host(&f).await;
        match case {
            "paste" => host.state.handle_paste(draft),
            "prepared" => host.state.composer.set_text(draft),
            "pasted-prefix" => {
                host.state.handle_paste("/contex");
                type_query(&mut host, "t file @guide").await;
            }
            "paste-suffix" => {
                type_query(&mut host, "/context file ").await;
                host.state.handle_paste("@guide");
            }
            _ => type_query(&mut host, draft).await,
        }
        host.state.refresh_completion_overlay();
        host.prepare_file_search(true);
        finish_names(&mut host).await;
        display(&mut host, 112, 28);
        if case == "kind" {
            assert!(paths(&host).is_empty());
            let frame = display(&mut host, 112, 28);
            assert!(frame.contains("No matching folders"));
            assert!(!frame.contains("guide.txt") && !frame.contains("choose lines"));
            press(&mut host, KeyCode::Enter).await;
            assert_eq!(host.state.composer.text(), draft);
            context_idle(&host);
            // Even an obsolete file row reaching this folder menu must not
            // mint a receipt for the wrong kind of path.
            let Overlay::Files { matches, .. } = &mut host.state.overlay else {
                panic!("expected folder picker")
            };
            *matches = crate::tui::file_search::rank(&["guide.txt".into()], "guide", None);
        }
        assert!(!paths(&host).is_empty(), "{case}");
        press(
            &mut host,
            if case == "named" {
                KeyCode::Tab
            } else {
                KeyCode::Enter
            },
        )
        .await;
        assert!(host.state.picked_context_stamp().is_none(), "{case}");
        if case == "named" {
            assert_eq!(host.state.composer.text(), "/reference guide.txt ");
            assert!(host.state.direct_command_id().is_none());
        } else {
            assert_eq!(host.state.composer.text(), draft, "{case}");
        }
        assert!(!matches!(host.state.overlay, Overlay::Excerpt(_)));
        context_idle(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn typed_context_completion_rejects_edit_replay_stale_identity_and_superseded_effect() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("guide.txt", "private body");
    let draft = "/context file @guide";
    for case in [
        "effect", "epoch", "session", "root", "agent", "editing", "set", "undo",
    ] {
        let mut host = test_host(&f).await;
        context_options(&mut host, draft).await;
        if case == "effect" {
            let effect = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
            host.state.composer.set_text(draft);
            host.execute_effect(effect).await;
            assert_eq!(host.state.composer.text(), draft);
            assert!(host.state.picked_context_stamp().is_none());
            context_idle(&host);
            continue;
        }
        press(&mut host, KeyCode::Enter).await;
        let filled = "/context file guide.txt";
        assert_eq!(host.state.composer.text(), filled);
        display(&mut host, 104, 28);
        match case {
            "epoch" => host.state.transcript_epoch += 1,
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "root" => host.state.workspace_root = f.workspace.join("other"),
            "agent" => host.state.active_agent = Some("changed".into()),
            "editing" => {
                press(&mut host, KeyCode::Char('x')).await;
                press(&mut host, KeyCode::Backspace).await;
            }
            "set" => host.state.composer.set_text(filled),
            "undo" => {
                host_key(&mut host, KeyCode::Char('_'), KeyModifiers::CONTROL).await;
                assert_eq!(host.state.composer.text(), draft);
                host_key(&mut host, KeyCode::Char('.'), KeyModifiers::CONTROL).await;
            }
            _ => unreachable!(),
        }
        assert_eq!(host.state.composer.text(), filled, "{case}");
        assert!(host.state.direct_command_id().is_none(), "{case}");
        press(&mut host, KeyCode::Enter).await;
        assert!(!matches!(host.state.overlay, Overlay::Excerpt(_)), "{case}");
        context_idle(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn typed_context_completion_pins_path_identity_and_access_before_and_after_permission() {
    let provider = MockAnthropic::start().await;
    for case in [
        "deleted",
        "new-file",
        "new-directory",
        "ignored",
        "config",
        "after-grant",
        "after-preview",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        f.write_global_config("[permissions]\nread='ask'\n");
        let folder = case == "new-directory";
        let entry = if folder { "pick-dir" } else { "pick.txt" };
        if folder {
            f.write_workspace_file("pick-dir/book.txt", "never read");
        } else {
            f.write_workspace_file("pick.txt", "checked text");
        }
        let mut host = test_host(&f).await;
        let kind = if folder { "dir" } else { "file" };
        context_options(&mut host, &format!("/context {kind} @pick")).await;
        press(&mut host, KeyCode::Enter).await;
        let filled = format!("/context {kind} {entry}");
        assert_eq!(host.state.composer.text(), filled);
        display(&mut host, 103, 25);
        press(&mut host, KeyCode::Enter).await;
        let path = f.workspace.join(entry);
        match case {
            "deleted" => std::fs::remove_file(&path).unwrap(),
            "new-file" => {
                std::fs::rename(&path, f.workspace.join("moved")).unwrap();
                std::fs::write(&path, "changed text").unwrap();
            }
            "new-directory" => {
                std::fs::rename(&path, f.workspace.join("moved")).unwrap();
                std::fs::create_dir(&path).unwrap();
            }
            "ignored" => f.write_workspace_file(".gitignore", "pick.txt\n"),
            "config" => f.write_global_config("[permissions]\nread='deny'\n"),
            "after-grant" | "after-preview" => (),
            _ => unreachable!(),
        }
        read(&mut host).await;
        if matches!(case, "after-grant" | "after-preview") {
            approval(&mut host).await;
            assert!(display(&mut host, 106, 26).contains("permission required"));
            if case == "after-grant" {
                f.write_workspace_file(".gitignore", "pick.txt\n");
            }
            host_key_plain(&mut host, KeyCode::Char('y')).await;
        }
        finish(&mut host).await;
        if case == "after-preview" {
            assert!(display(&mut host, 110, 29).contains("checked text"));
            f.write_workspace_file(".gitignore", "pick.txt\n");
            insert(&mut host).await;
        }
        assert!(matches!(review(&host).phase, Phase::Failed(_)), "{case}");
        let message = display(&mut host, 110, 29);
        assert!(!message.contains("checked text") && !message.contains("changed text"));
        assert_eq!(host.state.composer.text(), filled);
        context_idle(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
