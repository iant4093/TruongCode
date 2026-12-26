use super::{
    git_diff::{open, panel, response},
    new_worktree::{git, init},
    *,
};
use opencode_storage::review::ReviewSource;

fn feature(f: &TuiFixture) {
    init(f, &f.read_workspace_file("opencode.toml"));
    git(f, &["checkout", "-qb", "feature"]);
    f.write_workspace_file("tracked.txt", "PUBLISHED_ROW\n");
    git(f, &["add", "tracked.txt"]);
    git(f, &["commit", "-qm", "feature"]);
    f.write_workspace_file("tracked.txt", "LOCAL_STAGED_ROW\n");
    git(f, &["add", "tracked.txt"]);
    f.write_workspace_file("tracked.txt", "LOCAL_UNSTAGED_ROW\n");
    f.write_workspace_file("local-only.txt", "LOCAL_UNTRACKED_ROW\n");
}

fn frame(host: &mut Host) -> String {
    fork_picker::draw(host, 80, 24)
}

#[tokio::test]
async fn automatic_branch_shows_the_verified_base_in_both_pickers_and_preserves_local_edits() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    feature(&f);
    let mut host = test_host(&f).await;
    open(&mut host, "/diff branch").await;
    let shown = frame(&mut host);
    assert!(shown.contains("Automatic · main"), "{shown}");
    assert!(panel(&host)
        .files
        .iter()
        .any(|file| file.path == "local-only.txt"));
    host_key_plain(&mut host, KeyCode::Char('d')).await;
    assert!(frame(&mut host).contains("Automatic · main"));
    host_key_plain(&mut host, KeyCode::Char('B')).await;
    let bases = finish(&mut host).await;
    assert!(bases.contains("Local · main · automatic"), "{bases}");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(frame(&mut host).contains("Change diff source"));
    git(&f, &["branch", "-f", "main", "feature"]);
    host_key_plain(&mut host, KeyCode::Char('B')).await;
    let changed = finish(&mut host).await;
    assert!(
        changed.contains("Local · main") && !changed.contains("· automatic"),
        "{changed}"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn branch_respects_both_refs_and_never_falls_back_to_an_unreviewed_worktree() {
    let provider = MockAnthropic::start().await;
    for denied in ["feature", "main", "remote", "missing"] {
        let f = TuiFixture::new(&provider.base_url);
        feature(&f);
        if denied == "missing" {
            git(&f, &["branch", "-m", "main", "release"]);
        } else if denied == "remote" {
            git(&f, &["remote", "add", "origin", "."]);
            git(&f, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
            git(
                &f,
                &[
                    "symbolic-ref",
                    "refs/remotes/origin/HEAD",
                    "refs/remotes/origin/main",
                ],
            );
            f.write_global_config("[permissions]\nshell = { 'git symbolic-ref --quiet refs/remotes/origin/HEAD' = 'deny' }\n");
        } else {
            f.write_global_config(&format!(
                "[permissions]\nread = {{ '**/.git/refs/heads/{denied}' = 'deny' }}\n"
            ));
        }
        let mut host = test_host(&f).await;
        open(&mut host, "/diff branch").await;
        assert!(panel(&host).failed && panel(&host).files.is_empty());
        let failed = frame(&mut host);
        assert!(
            failed.contains("B Choose base")
                && !failed.contains("LOCAL_")
                && !failed.contains(denied),
            "{denied}: {failed}"
        );
        if denied == "missing" {
            host_key_plain(&mut host, KeyCode::Char('B')).await;
            let pick = finish(&mut host).await;
            assert!(pick.contains("Local · release") && !pick.contains("· automatic"));
            host_key_plain(&mut host, KeyCode::Down).await;
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert!(panel(&host).loading.is_none() && panel(&host).bases.is_some());
            assert!(frame(&mut host).contains("› Local · release"));
            host_key_plain(&mut host, KeyCode::Enter).await;
            let selected = finish(&mut host).await;
            assert!(selected.contains("Base · Local · release"), "{selected}");
            assert_eq!(panel(&host).source, ReviewSource::Branch);
            assert!(panel(&host)
                .files
                .iter()
                .any(|file| file.path == "local-only.txt"));
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn branch_delivery_rechecks_config_and_sensitive_labels_even_when_listing_bases() {
    use opencode_integrations::env_secrets::EnvSecretScope;
    let provider = MockAnthropic::start().await;
    for change in ["config", "reference", "picker"] {
        let f = TuiFixture::new(&provider.base_url);
        feature(&f);
        let mut host = test_host(&f).await;
        if change == "picker" {
            open(&mut host, "/diff branch").await;
            assert!(frame(&mut host).contains("Automatic · main"));
            host_key_plain(&mut host, KeyCode::Char('B')).await;
        } else {
            submit_draft(&mut host, "/diff branch").await;
        }
        let reply = response(&mut host).await;
        if change == "config" {
            f.write_global_config("[permissions]\nshell='deny'\n");
        } else {
            host.secret_store
                .set(
                    &host.runtime.workspace_root,
                    "ROTATED_KEY",
                    "refs/heads/main",
                    EnvSecretScope::Project,
                )
                .unwrap();
        }
        host.handle_background(reply).await;
        let shown = frame(&mut host);
        assert!(
            host.state.overlay.is_none()
                && !shown.contains("Automatic · main")
                && !shown.contains("LOCAL_"),
            "{change}: {shown}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn save_source(f: &TuiFixture, source: &str) {
    std::fs::create_dir_all(&f.paths.data_dir).unwrap();
    std::fs::write(
        f.paths.data_dir.join("tui-view.json"),
        serde_json::json!({"diff_source":source}).to_string(),
    )
    .unwrap();
}

#[tokio::test]
async fn preferred_diff_needs_unchanged_owned_settings_at_the_runtime_root() {
    let provider = MockAnthropic::start().await;
    for changed in ["workspace", "removed", "invalid", "different", "memory"] {
        let mut f = TuiFixture::new(&provider.base_url);
        if changed == "workspace" {
            f.paths.data_dir = f.workspace.join("project-data");
        }
        save_source(&f, "committed");
        let mut host = test_host(&f).await;
        type_into(&mut host.state, "/diff");
        let effects = press_key(&mut host.state, KeyCode::Enter);
        assert!(matches!(effects.as_slice(), [Effect::Diff(_)]));
        assert_eq!(panel(&host).source, ReviewSource::Committed);
        match changed {
            "different" => save_source(&f, "branch"),
            "removed" => std::fs::remove_file(f.paths.data_dir.join("tui-view.json")).unwrap(),
            "invalid" => save_source(&f, "unknown"),
            "memory" => host.state.view.diff_source = ReviewSource::Branch,
            _ => {}
        }
        for effect in effects {
            host.execute_effect(effect).await;
        }
        assert_eq!(panel(&host).source, ReviewSource::Session, "{changed}");
        assert!(panel(&host).loading.is_none() && panel(&host).review_file().is_none());
        assert!(host.bg_rx.try_recv().is_err());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn preferred_diff_does_not_act_on_a_writable_or_linked_preference_file() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let provider = MockAnthropic::start().await;
    for link in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        save_source(&f, "branch");
        let mut host = test_host(&f).await;
        let settings = f.paths.data_dir.join("tui-view.json");
        if link {
            let changed = f.workspace.join("other.json");
            std::fs::rename(&settings, &changed).unwrap();
            symlink(&changed, &settings).unwrap();
        } else {
            std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o660)).unwrap();
        }
        submit_draft(&mut host, "/diff").await;
        assert_eq!(panel(&host).source, ReviewSource::Session);
        assert!(panel(&host).loading.is_none() && host.bg_rx.try_recv().is_err());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn preferred_diff_is_not_an_ambient_git_grant_for_other_inputs_or_commands() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    save_source(&f, "uncommitted");
    let mut host = test_host(&f).await;
    host.submit_initial("/diff").await;
    assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    for source in [
        "paste",
        "abbreviation",
        "recall",
        "palette",
        "stale",
        "repeat",
    ] {
        match source {
            "paste" => host.state.handle_paste("/diff"),
            "abbreviation" => type_into(&mut host.state, "/dif"),
            "recall" => {
                host.state.composer.record_prompt("/diff");
                host.state.composer.set_text("draft");
                assert!(host.state.composer.history_prev());
            }
            "palette" => {
                host.state.composer.set_text("unsent");
                host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
                host.handle_terminal_event(Event::Paste("diff".into()))
                    .await;
                assert!(fork_picker::draw(&mut host, 120, 30).contains("Review live file changes"));
            }
            "stale" => {
                type_into(&mut host.state, "/diff");
                host.state.transcript_epoch += 1;
            }
            _ => {
                type_into(&mut host.state, "/diff");
                let held = KeyEvent::new_with_kind(
                    KeyCode::Enter,
                    KeyModifiers::NONE,
                    KeyEventKind::Repeat,
                );
                assert!(host.state.handle_key(held, Instant::now()).is_empty());
                assert_eq!(host.state.composer.text(), "/diff");
                assert!(host.state.displayed_diff().is_none());
            }
        }
        if source != "repeat" {
            host_key_plain(&mut host, KeyCode::Enter).await;
            if let Some(menu) = host.state.displayed_diff() {
                assert_eq!(menu.source, ReviewSource::Session, "{source}");
            } else {
                assert_eq!(source, "recall");
            }
        }
        assert!(host.bg_rx.try_recv().is_err() && host.active_job.is_none());
        host.state.close_overlay();
        host.state.composer.clear();
    }
    f.write_command("diff", "custom diff");
    let mut custom = test_host(&f).await;
    submit_draft(&mut custom, "/diff").await;
    assert!(custom.state.displayed_diff().is_none());
    assert_eq!(custom.state.composer.text().trim(), "custom diff");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn preferred_diff_respects_denials_and_keeps_occupied_or_hidden_drafts() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nshell = 'deny'\n");
    save_source(&f, "committed");
    for block in ["denied", "worker", "busy", "hidden"] {
        let mut host = test_host(&f).await;
        match block {
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "busy" => host.state.busy = true,
            "hidden" => host.state.view.hide_tool_details = true,
            _ => {}
        }
        submit_draft(&mut host, "/diff").await;
        assert!(host.state.displayed_diff().is_none());
        if block == "denied" {
            assert!(rendered_screen(&host.state).contains("Git review unavailable"));
        } else {
            assert_eq!(host.state.composer.text(), "/diff", "{block}");
        }
        assert_eq!(host.git_reviews.available_permits(), 2);
        assert!(host.bg_rx.try_recv().is_err());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn preferred_diff_uses_only_the_typed_default_and_respects_explicit_sources() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    feature(&f);
    save_source(&f, "committed");
    let mut host = test_host(&f).await;
    assert!(host.state.overlay.is_none() && host.bg_rx.try_recv().is_err());
    open(&mut host, "/DiFf").await;
    let shown = frame(&mut host);
    assert!(
        shown.contains("PUBLISHED_ROW") && !shown.contains("LOCAL_"),
        "{shown}"
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    for command in ["/diff session", "/diff turn"] {
        submit_draft(&mut host, command).await;
        assert_eq!(panel(&host).source, ReviewSource::Session);
        assert_eq!(panel(&host).last_turn, command.ends_with("turn"));
        assert!(host.bg_rx.try_recv().is_err());
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    open(&mut host, "/diff worktree").await;
    assert_eq!(panel(&host).source, ReviewSource::Uncommitted);
    assert!(panel(&host)
        .files
        .iter()
        .any(|file| file.path == "local-only.txt"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    open(&mut host, "/diff branch").await;
    assert_eq!(panel(&host).source, ReviewSource::Branch);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn committed_commands_reject_extra_arguments_and_do_not_rebind_a_review_draft() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    feature(&f);
    let mut host = test_host(&f).await;
    for command in [
        "/diff committed HEAD",
        "/diff committed --stat",
        "/review committed main",
    ] {
        type_into(&mut host.state, command);
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.composer.text(), command);
        assert!(host.state.displayed_diff().is_none());
        host.state.close_overlay();
        host.state.composer.clear();
    }
    host.state.handle_paste("/review committed");
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert_eq!(host.state.composer.text(), "/review committed");
    host.state.close_overlay();
    host.state.composer.clear();
    open(&mut host, "/review committed").await;
    host_key_plain(&mut host, KeyCode::Char('d')).await;
    host_key_plain(&mut host, KeyCode::Up).await;
    assert!(frame(&mut host).contains("› Branch"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    let switched = finish(&mut host).await;
    assert!(switched.contains("Git branch changes"));
    assert!(panel(&host).review_file().is_none());
    host_key_plain(&mut host, KeyCode::Char('m')).await;
    assert!(!fork_picker::draw(&mut host, 110, 30).contains("A Draft review"));
    host_key_plain(&mut host, KeyCode::Char('A')).await;
    assert!(panel(&host).review_confirmation().is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "/review committed");
    assert!(host.active_job.is_none() && provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn finish(host: &mut Host) -> String {
    let reply = response(host).await;
    host.handle_background(reply).await;
    assert!(panel(host).loading.is_none());
    frame(host)
}

#[tokio::test]
async fn missing_default_recovers_through_a_painted_base_without_changing_scope() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    feature(&f);
    git(&f, &["branch", "-m", "main", "release"]);
    let mut host = test_host(&f).await;
    open(&mut host, "/diff committed").await;
    let failed = frame(&mut host);
    assert!(
        failed.contains("Could not load diff")
            && failed.contains("Committed comparison unavailable")
            && failed.contains("B Choose base"),
        "{failed}"
    );
    assert!(panel(&host).files.is_empty() && !failed.contains("LOCAL_"));
    host_key_plain(&mut host, KeyCode::Char('B')).await;
    let pick = finish(&mut host).await;
    for label in ["Compare base", "Committed", "Local · release"] {
        assert!(pick.contains(label), "{pick}");
    }
    host_key_plain(&mut host, KeyCode::Down).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).loading.is_none() && panel(&host).bases.is_some());
    assert!(frame(&mut host).contains("› Local · release"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    let shown = finish(&mut host).await;
    assert!(
        shown.contains("Base · Local · release") && shown.contains("PUBLISHED_ROW"),
        "{shown}"
    );
    assert!(panel(&host).source == ReviewSource::Committed && !shown.contains("LOCAL_"));
    // The same explicit base must be used on switching between the two
    // Git scopes. Local changes belong only to the Branch view.
    for (key, expected) in [
        (KeyCode::Up, ReviewSource::Branch),
        (KeyCode::Down, ReviewSource::Committed),
    ] {
        host_key_plain(&mut host, KeyCode::Char('d')).await;
        host_key_plain(&mut host, key).await;
        let picker = fork_picker::draw(&mut host, 24, 9);
        assert!(
            picker.contains("Esc Back") && picker.contains("Committed"),
            "{picker}"
        );
        host_key_plain(&mut host, KeyCode::Enter).await;
        let body = finish(&mut host).await;
        assert_eq!(panel(&host).source, expected);
        assert!(body.contains("Base · Local · release"), "{body}");
        assert_eq!(
            panel(&host)
                .files
                .iter()
                .any(|file| file.path == "local-only.txt"),
            expected == ReviewSource::Branch
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn committed_choice_and_base_both_require_a_current_frame_and_same_ref() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    feature(&f);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/diff").await;
    host_key_plain(&mut host, KeyCode::Char('d')).await;
    for _ in 0..3 {
        host_key_plain(&mut host, KeyCode::Down).await;
    }
    host_key_plain(&mut host, KeyCode::Char('B')).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).bases.is_none() && panel(&host).loading.is_none());
    assert!(frame(&mut host).contains("› Committed"));
    host_key_plain(&mut host, KeyCode::Char('B')).await;
    let pick = finish(&mut host).await;
    assert!(
        pick.contains("Compare base") && pick.contains("Committed"),
        "{pick}"
    );
    assert_eq!(panel(&host).visible_choice, None);
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(frame(&mut host).contains("› Local · main"));
    git(&f, &["branch", "-f", "main", "feature"]);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let reply = response(&mut host).await;
    host.handle_background(reply).await;
    assert!(host.state.overlay.is_none());
    let screen = frame(&mut host);
    assert!(
        screen.contains("Git review unavailable") && !screen.contains("PUBLISHED_ROW"),
        "{screen}"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn committed_palette_preserves_the_draft_and_yields_to_pending_permissions() {
    use opencode_core::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    feature(&f);
    let mut host = test_host(&f).await;
    host.state.composer.set_text("DRAFT_ONLY");
    host.state.composer.move_left();
    let at = host.state.composer.cursor();
    for interrupt in [false, true] {
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host.handle_terminal_event(Event::Paste("diff committed".into()))
            .await;
        let painted = fork_picker::draw(&mut host, 120, 28);
        assert!(
            painted.contains("Review Git committed changes"),
            "{painted}"
        );
        host_key_plain(&mut host, KeyCode::Enter).await;
        let reply = response(&mut host).await;
        if interrupt {
            host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "waiting".into(),
                description: None,
            });
        }
        host.handle_background(reply).await;
        let body = frame(&mut host);
        if interrupt {
            assert!(host.state.pending_permission.is_some() && !body.contains("PUBLISHED_ROW"));
        } else {
            assert!(body.contains("PUBLISHED_ROW") && !body.contains("LOCAL_"));
            host_key_plain(&mut host, KeyCode::Esc).await;
        }
        assert_eq!(host.state.composer.text(), "DRAFT_ONLY");
        assert_eq!(host.state.composer.cursor(), at);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn committed_comparison_excludes_all_local_edits_and_never_mutates_the_chat() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    feature(&f);
    let before = git(&f, &["status", "--porcelain"]);
    for mini in [false, true] {
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(8);
        let lines = host.state.transcript.len();
        open(&mut host, "/DiFf CoMmItTeD").await;
        let screen = frame(&mut host);
        assert_eq!(panel(&host).source, ReviewSource::Committed);
        assert_eq!(panel(&host).files.len(), 1);
        for label in [
            "Git committed changes",
            "main",
            "PUBLISHED_ROW",
            "tracked.txt",
        ] {
            assert!(screen.contains(label), "{label} missing: {screen}");
        }
        assert!(!screen.contains("LOCAL_") && !screen.contains("local-only"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.transcript.len(), lines);
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    }
    assert_eq!(git(&f, &["status", "--porcelain"]), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn failed_comparison_at_eighty_columns_closes_to_the_same_draft() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.composer.set_text("UNSENT_DRAFT");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let [Effect::Diff(ticket)] = host
        .state
        .request_diff_source(false, ReviewSource::Uncommitted)[..]
    else {
        panic!()
    };
    host.open_diff(ticket);
    let reply = response(&mut host).await;
    host.handle_background(reply).await;
    let failed = frame(&mut host);
    assert!(
        failed.contains("Could not load diff") && failed.contains("Esc Close"),
        "{failed}"
    );
    assert!(!failed.contains("UNSENT_DRAFT") && !failed.contains(&host.runtime.workspace_key));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "UNSENT_DRAFT");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.state.overlay.is_none() && host.active_job.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn committed_requires_both_authorized_refs_and_filters_files_without_raster_reads() {
    let provider = MockAnthropic::start().await;
    for name in ["feature", "main"] {
        let f = TuiFixture::new(&provider.base_url);
        feature(&f);
        f.write_global_config(&format!(
            "[permissions]\nread = {{ '**/.git/refs/heads/{name}' = 'deny' }}\n"
        ));
        let mut host = test_host(&f).await;
        open(&mut host, "/diff committed").await;
        assert!(panel(&host).failed && panel(&host).files.is_empty());
        let failed = frame(&mut host);
        assert!(
            !failed.contains(name) && !failed.contains("PUBLISHED_ROW"),
            "{name}: {failed}"
        );
    }
    let f = TuiFixture::new(&provider.base_url);
    feature(&f);
    f.write_global_config("[permissions]\nread = { '**/tracked.txt' = 'deny' }\n");
    let image = f.workspace.join("picture.png");
    image::RgbaImage::new(3, 3).save(&image).unwrap();
    f.write_workspace_file("allowed.txt", "ALLOWED_ROW\n");
    git(&f, &["add", "picture.png", "allowed.txt"]);
    git(
        &f,
        &[
            "commit",
            "-qm",
            "picture",
            "--",
            "picture.png",
            "allowed.txt",
        ],
    );
    image::RgbaImage::new(8, 8).save(&image).unwrap();
    let mut host = test_host(&f).await;
    open(&mut host, "/diff committed").await;
    assert!(!panel(&host).failed);
    assert!(panel(&host)
        .files
        .iter()
        .all(|file| file.raster.is_none() && file.path != "tracked.txt"));
    let body = frame(&mut host);
    assert!(
        body.contains("ALLOWED_ROW")
            && !body.contains("tracked.txt")
            && !body.contains("PUBLISHED_ROW"),
        "{body}"
    );
    assert!(host.bg_rx.try_recv().is_err() && panel(&host).preview.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn committed_rechecks_live_config_and_both_ref_labels_before_delivery() {
    use opencode_integrations::env_secrets::EnvSecretScope;
    let provider = MockAnthropic::start().await;
    for change in ["config", "reference", "checkout"] {
        let f = TuiFixture::new(&provider.base_url);
        feature(&f);
        let mut host = test_host(&f).await;
        submit_draft(&mut host, "/diff committed").await;
        let reply = response(&mut host).await;
        if change == "config" {
            f.write_global_config("[permissions]\nshell='deny'\n");
        } else {
            host.secret_store
                .set(
                    &host.runtime.workspace_root,
                    "ROTATED_KEY",
                    if change == "reference" {
                        "refs/heads/main"
                    } else {
                        "refs/heads/feature"
                    },
                    EnvSecretScope::Project,
                )
                .unwrap();
        }
        host.handle_background(reply).await;
        let screen = frame(&mut host);
        assert!(
            host.state.overlay.is_none() && !screen.contains("PUBLISHED_ROW"),
            "{change}: {screen}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn reviewed_committed_prompt_is_painted_scope_specific_and_never_submitted() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    feature(&f);
    for change_policy in [false, true] {
        let mut host = test_host(&f).await;
        open(&mut host, "/review committed").await;
        let screen = fork_picker::draw(&mut host, 110, 30);
        assert!(screen.contains("PUBLISHED_ROW") && !screen.contains("LOCAL_"));
        host_key_plain(&mut host, KeyCode::Char('m')).await;
        assert!(fork_picker::draw(&mut host, 110, 30).contains("A Draft review"));
        host_key_plain(&mut host, KeyCode::Char('A')).await;
        host_key_plain(&mut host, KeyCode::Char('D')).await;
        assert_eq!(host.state.composer.text(), "/review committed");
        let confirm = frame(&mut host);
        assert!(
            confirm.contains("Draft a committed review?") && confirm.contains("D Create draft"),
            "{confirm}"
        );
        if change_policy {
            f.write_global_config("[permissions]\nread='deny'\n");
        }
        host_key_plain(&mut host, KeyCode::Char('D')).await;
        let text = host.state.composer.text();
        if change_policy {
            assert_eq!(text, "/review committed");
        } else {
            assert!(
                text.starts_with("Review only the displayed committed diff snapshot"),
                "{text}"
            );
            assert!(text.contains("+PUBLISHED_ROW") && !text.contains("LOCAL_"));
        }
        assert!(host.active_job.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn exact_diff(f: &TuiFixture, source: &str, flags: &str) -> String {
    let mut reference = git(f, &["rev-parse", "main"]);
    if source == "committed" {
        reference.push_str("..");
        reference.push_str(&git(f, &["rev-parse", "HEAD"]));
    }
    format!("git diff --no-color --no-ext-diff --no-textconv --ignore-submodules=all -M -C --find-copies-harder --relative {flags} {reference} -- tracked.txt")
}

fn veto_command(host: &Host, pattern: String) {
    host.runtime
        .permission_engine
        .add_rule(opencode_core::PermissionRule {
            action: opencode_core::PermissionAction::Shell,
            pattern,
            effect: opencode_core::PermissionEffect::Deny,
            scope: opencode_core::PermissionScope::Project,
        })
        .unwrap();
}

#[tokio::test]
async fn exact_batch_denial_stops_both_automatic_and_painted_base_comparisons() {
    let provider = MockAnthropic::start().await;
    for source in ["branch", "committed"] {
        let f = TuiFixture::new(&provider.base_url);
        feature(&f);
        let denied = exact_diff(&f, source, "--numstat -z");
        f.write_global_config(&format!(
            "[permissions]\nshell = {{ '{denied}' = 'deny' }}\n"
        ));
        let mut host = test_host(&f).await;
        open(&mut host, &format!("/diff {source}")).await;
        // /diff consumes its command. Explicit refusal must retain that
        // empty composer and never paste a command, patch or diagnostic.
        assert_eq!(host.state.composer.text(), "");
        let failed = frame(&mut host);
        assert!(
            panel(&host).failed && panel(&host).files.is_empty(),
            "{failed}"
        );
        assert!(!failed.contains("LOCAL_") && !failed.contains("PUBLISHED_ROW"));
        host_key_plain(&mut host, KeyCode::Char('B')).await;
        let picker = finish(&mut host).await;
        assert!(picker.contains("Local · main"), "{picker}");
        host_key_plain(&mut host, KeyCode::Down).await;
        assert!(frame(&mut host).contains("› Local · main"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        // Explicit refusal closes the picker and invalidates any earlier
        // snapshot. It cannot leave the initial retry panel reusable.
        let reply = response(&mut host).await;
        host.handle_background(reply).await;
        let denied = frame(&mut host);
        assert!(
            host.state.overlay.is_none() && host.state.displayed_diff().is_none(),
            "{denied}"
        );
        assert_eq!(host.state.composer.text(), "");
        assert!(host.active_job.is_none());
        assert!(!denied.contains("LOCAL_") && !denied.contains("PUBLISHED_ROW"));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn exact_patch_veto_after_read_blocks_delivery_and_before_draft_blocks_reuse() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    feature(&f);
    let command = exact_diff(
        &f,
        "committed",
        "--unified=3 --src-prefix=a/ --dst-prefix=b/",
    );
    for late in [false, true] {
        let mut host = test_host(&f).await;
        submit_draft(&mut host, "/review committed").await;
        let reply = response(&mut host).await;
        if !late {
            veto_command(&host, command.clone());
        }
        host.handle_background(reply).await;
        let shown = frame(&mut host);
        if late {
            assert!(shown.contains("PUBLISHED_ROW"), "{shown}");
            host_key_plain(&mut host, KeyCode::Char('m')).await;
            assert!(fork_picker::draw(&mut host, 110, 30).contains("A Draft review"));
            host_key_plain(&mut host, KeyCode::Char('A')).await;
            assert!(frame(&mut host).contains("D Create draft"));
            veto_command(&host, command.clone());
            host_key_plain(&mut host, KeyCode::Char('D')).await;
        } else {
            assert!(
                host.state.overlay.is_none() && !shown.contains("PUBLISHED_ROW"),
                "{shown}"
            );
        }
        assert_eq!(host.state.composer.text(), "/review committed");
        assert!(host.active_job.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn base_listing_rechecks_hardened_invocations_and_preserves_explicit_labels() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    feature(&f);
    git(&f, &["branch", "-m", "main", "release"]);
    let mut host = test_host(&f).await;
    open(&mut host, "/diff committed").await;
    assert!(panel(&host).failed);
    frame(&mut host);
    host_key_plain(&mut host, KeyCode::Char('B')).await;
    let reply = response(&mut host).await;
    veto_command(
        &host,
        "git -c core.longpaths=true * for-each-ref --sort=refname *".into(),
    );
    host.handle_background(reply).await;
    let denied = frame(&mut host);
    assert!(
        host.state.overlay.is_none() && !denied.contains("release"),
        "{denied}"
    );
    let mut host = test_host(&f).await;
    open(&mut host, "/diff committed").await;
    frame(&mut host);
    host_key_plain(&mut host, KeyCode::Char('B')).await;
    assert!(finish(&mut host).await.contains("Local · release"));
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(frame(&mut host).contains("› Local · release"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(finish(&mut host).await.contains("Base · Local · release"));
    host_key_plain(&mut host, KeyCode::Char('B')).await;
    let picker = finish(&mut host).await;
    assert!(
        picker.contains("Local · release") && !picker.contains("· automatic"),
        "{picker}"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
