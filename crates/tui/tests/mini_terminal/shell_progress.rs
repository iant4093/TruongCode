use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mono_tool_shell_uses_ascii_progress_status_and_keeps_the_real_output_intact() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("project");
    let paths = ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
    fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
    fs::write(paths.global_config, "[permissions]\nshell=\"allow\"\n").unwrap();
    let command = "printf 'RESULT · ✓ …'; n=0; while [ ! -e release ] && [ $n -lt 300 ]; do sleep 0.05; n=$((n+1)); done; exit 7";
    let cassette = root.join("shell-mono.jsonl");
    fs::write(
        &cassette,
        approval_cassette("bash", serde_json::json!({"command":command})),
    )
    .unwrap();
    let server = MockCassetteServer::start(cassette).await;
    let mut term = Pty::launch_mode(root, server.base_url(), &["mini", "--mono"], None, None);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["RECENT_REPLY"]);
    term.send(b"test the process\r");
    screen.check(
        &mut term,
        &["bash - running", "s - output <1 KiB", "Ctrl+B"],
        &["bash ·", "RESULT"],
    );
    let running = screen.parser.screen().contents();
    assert!(
        running
            .lines()
            .find(|row| row.contains("bash - running"))
            .unwrap()
            .is_ascii(),
        "{running}"
    );
    fs::write(project.join("release"), []).unwrap();
    screen.check(
        &mut term,
        &["All done", "* ready", "> x bash - failed - exit 7"],
        &["output <1 KiB", "bash ·", "RESULT"],
    );
    term.send(b"t");
    screen.wait(&mut term, &["v x bash - failed - exit 7", "RESULT · ✓ …"]);
    term.shutdown();
    assert_eq!(server.request_count(), 2);
    for hidden in ["RESULT", "failed - exit", "output <1 KiB"] {
        assert!(!Pty::primary(&term.bytes).contains(hidden));
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shell_progress_uses_only_coarse_output_of_current_private_launch() {
    for mode in ["tui", "mini"] {
        for handoff in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let project = root.join("project");
            let paths =
                ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
            fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
            fs::write(paths.global_config, "[permissions]\nshell=\"allow\"\n").unwrap();
            // A single owned process, bounded even if its test parent exits.
            // A private initial fragment precedes a larger burst of output.
            let command = "printf x >> runs; printf PRIVATE_SHELL_FRAGMENT; n=0; \
                while [ ! -e advance ] && [ $n -lt 300 ]; do sleep 0.05; n=$((n+1)); done; \
                printf '%02048d' 0; \
                while [ ! -e finish ] && [ $n -lt 600 ]; do sleep 0.05; n=$((n+1)); done";
            let cassette = root.join("shell-activity.jsonl");
            fs::write(
                &cassette,
                approval_cassette("bash", serde_json::json!({"command":command})),
            )
            .unwrap();
            let server = MockCassetteServer::start(cassette).await;
            let mut term = Pty::launch_mode(root, server.base_url(), &[mode], None, None);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            term.send(b"check the process\r");
            screen.check(
                &mut term,
                &["bash · running", "Ctrl+B", "output <1 KiB"],
                &["PRIVATE_SHELL_FRAGMENT", "output 2 KiB"],
            );
            assert_eq!(fs::read(project.join("runs")).unwrap(), b"x");
            fs::write(project.join("advance"), []).unwrap();
            screen.check(
                &mut term,
                &["bash · running", "Ctrl+B", "output 2 KiB"],
                &["PRIVATE_SHELL_FRAGMENT", "output <1 KiB"],
            );
            assert_eq!(server.request_count(), 1);
            if handoff {
                term.send(b"\x02");
                screen.check(
                    &mut term,
                    &["All done", "● ready"],
                    &["output 2 KiB", "bash · running", "Ctrl+B"],
                );
                assert_eq!(server.request_count(), 2);
                let prompt = server.recorded_requests()[1].json().to_string();
                assert!(prompt.contains("background") && !prompt.contains("output 2 KiB"));
            } else {
                term.send(b"\x1b");
                screen.check(
                    &mut term,
                    &["Turn cancelled", " · cancelled"],
                    &["output 2 KiB", "bash · running", "Ctrl+B"],
                );
                assert_eq!(server.request_count(), 1);
                // Cancellation deliberately leaves a 130 exit status. Only
                // an explicit new prompt should advance and finish normally.
                term.send(b"finish now\r");
                screen.check(
                    &mut term,
                    &["All done", "● ready"],
                    &["output 2 KiB", "bash · running", "Ctrl+B"],
                );
                assert_eq!(server.request_count(), 2);
                let next = server.recorded_requests()[1].json().to_string();
                assert!(next.contains("finish now") && !next.contains("output 2 KiB"));
            }
            fs::write(project.join("finish"), []).unwrap();
            assert_eq!(fs::read(project.join("runs")).unwrap(), b"x");
            term.shutdown();
            let public = Pty::primary(&term.bytes);
            for private in ["PRIVATE_SHELL_FRAGMENT", "output <1 KiB", "output 2 KiB"] {
                assert!(!public.contains(private));
            }
            assert!(!String::from_utf8_lossy(&term.bytes).contains("PRIVATE_SHELL_FRAGMENT"));
            server.shutdown().await;
        }
    }
}

fn mixed_step_cassette(command: &str) -> String {
    use serde_json::json;
    let frames = [
        json!({"type":"message_start","message":{"id":"msg_step","type":"message","role":"assistant","model":"fixture","content":[],"usage":{"input_tokens":8,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"PRIVATE_THOUGHT"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"[Release](https://example.invalid) merged. STREAMED_END"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_mixed","name":"bash","input":{}}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":json!({"command":command}).to_string()}}),
        json!({"type":"content_block_stop","index":2}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":5}}),
        json!({"type":"message_stop"}),
    ].map(|event| format!("event: {}\ndata: {event}\n\n",event["type"].as_str().unwrap()));
    let first = json!({"status":200,"sse_frames":frames});
    let answer = approval_cassette("bash", json!({"command":command}));
    format!("{first}\n{}\n", answer.lines().nth(1).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_step_reply_hint_opens_only_private_mixed_output_until_settlement() {
    const HINT: &str = "F12 to review this step's reply";
    for (footer, quiet, handoff) in [
        ("standard", false, false),
        ("detailed", false, true),
        ("compact", false, false),
        ("standard", true, false),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let project = root.join("project");
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
        fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
        fs::write(&paths.global_config, "[permissions]\nshell=\"allow\"\n").unwrap();
        let cassette = root.join("mixed.jsonl");
        let command="printf PRIVATE_TOOL_BYTES; n=0; while [ ! -e finish ] && [ $n -lt 300 ]; do sleep 0.05; n=$((n+1)); done";
        fs::write(&cassette, mixed_step_cassette(command)).unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let args: &[&str] = if quiet {
            &["mini", "--scrollback", "--quiet"]
        } else {
            &["mini", "--scrollback"]
        };
        let cmd = Pty::fixture_command(root, server.base_url(), args, None, None, None, None);
        fs::write(
            paths.data_dir.join("tui-view.json"),
            serde_json::json!({"mini_footer":footer}).to_string(),
        )
        .unwrap();
        let mut term = Pty::attach(cmd, false);
        term.wait("Type to edit");
        term.send(b"CHECK_THIS_STEP\r");
        term.wait("Running tool");
        let offered = footer != "compact" && !quiet;
        term.wait(if offered { HINT } else { "Esc cancels" });
        let initial = Pty::primary(&term.bytes);
        assert_eq!(initial.contains(HINT), offered);
        assert!(!initial.contains("STREAMED_END"));
        term.send(b"\x1b[24~");
        let mut screen = WorkbenchScreen::new();
        if quiet {
            screen.check(&mut term, &["Ctrl+B"], &["STREAMED_END", "PRIVATE_THOUGHT"]);
        } else {
            screen.check(
                &mut term,
                &["STREAMED_END", "bash · running", "output <1 KiB", "Ctrl+B"],
                &["PRIVATE_TOOL_BYTES", "All done"],
            );
        }
        term.send(b"\x1b[24~");
        term.wait("Running tool");
        term.wait(if offered { HINT } else { "Esc cancels" });
        assert!(!Pty::primary(&term.bytes).contains("STREAMED_END"));
        assert_eq!(server.request_count(), 1);
        if handoff {
            term.send(b"\x02");
        } else {
            fs::write(project.join("finish"), []).unwrap();
        }
        term.wait("All done");
        term.wait("Type to edit");
        assert_eq!(server.request_count(), 2);
        let settled = Pty::primary(&term.bytes);
        assert_eq!(settled.matches("STREAMED_END").count(), usize::from(!quiet));
        assert_eq!(settled.matches("All done").count(), 1);
        assert!(!settled.split_once("All done").unwrap().1.contains(HINT));
        if handoff {
            assert!(server.recorded_requests()[1]
                .json()
                .to_string()
                .contains("background"));
            fs::write(project.join("finish"), []).unwrap();
        }
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for private in [
            "PRIVATE_",
            "output <1 KiB",
            "CHECK_THIS_STEP",
            "bash · running",
            "Ctrl+B",
        ] {
            assert!(!public.contains(private));
        }
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_shell_count_tracks_a_handoff_until_completion_without_another_turn() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("project");
    let paths = ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
    fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
    fs::write(
        &paths.global_config,
        "auto_resume=false\n[permissions]\nshell=\"allow\"\n",
    )
    .unwrap();
    let command = "printf x >> runs; printf PRIVATE_LAUNCH; n=0; \
        while [ ! -e finish ] && [ $n -lt 300 ]; do sleep 0.05; n=$((n+1)); done";
    let cassette = root.join("handoff.jsonl");
    fs::write(
        &cassette,
        approval_cassette("bash", serde_json::json!({"command":command})),
    )
    .unwrap();
    let server = MockCassetteServer::start(cassette).await;
    let mut term = Pty::launch_mode(
        root,
        server.base_url(),
        &["mini", "--scrollback"],
        None,
        None,
    );
    term.wait("Type to edit");
    term.send(b"PRIVATE_HANDOFF_REQUEST\r");
    term.wait("Running tool");
    term.send(b"\x1b[24~");
    let mut screen = WorkbenchScreen::new();
    screen.check(
        &mut term,
        &["bash · running", "Ctrl+B", "output <1 KiB"],
        &["PRIVATE_LAUNCH"],
    );
    term.send(b"\x1b[24~");
    term.wait("Running tool");
    assert!(!Pty::primary(&term.bytes).contains("shell active"));
    term.send(b"\x02");
    term.wait("All done");
    term.wait("Ready  1 shell active");
    term.wait("Type to edit");
    assert_eq!(server.request_count(), 2);
    assert_eq!(fs::read(project.join("runs")).unwrap(), b"x");
    fs::write(project.join("finish"), []).unwrap();
    // No click, resize or further model request should be needed.
    term.wait("Ready   F12 transcript");
    term.wait("1 shell result   /jobs");
    term.wait("Type to edit");
    term.shutdown();
    let public = Pty::primary(&term.bytes);
    let (_, after) = public.split_once("Ready  1 shell active").unwrap();
    let (_, idle) = after.split_once("Ready   F12 transcript").unwrap();
    assert!(!idle.contains("shell active"));
    assert!(idle.contains("1 shell result   /jobs"));
    for private in [
        "PRIVATE_",
        "output <1 KiB",
        "bash · running",
        "Ctrl+B",
        "sleep 0.05",
    ] {
        assert!(!public.contains(private));
    }
    assert_eq!(server.request_count(), 2);
    assert_eq!(fs::read(project.join("runs")).unwrap(), b"x");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handoff_reports_the_exit_code_before_refreshing_final_output_in_both_layouts() {
    for (mode, code) in [("tui", 37), ("mini", 0)] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let project = root.join("project");
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
        fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
        fs::write(
            &paths.global_config,
            "auto_resume=false\n[permissions]\nshell=\"allow\"\n",
        )
        .unwrap();
        let command = format!(
            "n=0; while [ ! -e finish ] && [ $n -lt 300 ]; do \
            sleep 0.05; n=$((n+1)); done; cat finish; exit {code}"
        );
        let cassette = root.join("handoff-result.jsonl");
        fs::write(
            &cassette,
            approval_cassette("bash", serde_json::json!({"command":command})),
        )
        .unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let mut term = Pty::launch_mode(root, server.base_url(), &[mode], None, None);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"inspect the result\r");
        screen.wait(&mut term, &["bash · running", "Ctrl+B"]);
        term.send(b"\x02");
        // A panel opened while the final provider step is still streaming
        // belongs to that turn and is retired when its owner settles.
        screen.wait(&mut term, &["All done", "1 shell", "● ready"]);
        term.send(b"/jobs\r");
        let outcome = format!("exit {code}");
        screen.check(&mut term, &["Shell ID", "› sh_", "running"], &[&outcome]);
        term.send(b"\r");
        screen.check(&mut term, &["End follow", "output snapshot"], &[&outcome]);
        term.send(b"\x1b[F");
        screen.wait(&mut term, &["Following output"]);
        fs::write(project.join("stage"), format!("FINAL_VISIBLE_ROW\n{KEY}\n")).unwrap();
        fs::rename(project.join("stage"), project.join("finish")).unwrap();
        screen.check(
            &mut term,
            &["Follow stopped.", "exited", &outcome],
            &["FINAL_VISIBLE_ROW", KEY],
        );
        term.send(b"\x1b[15~");
        screen.check(
            &mut term,
            &["output snapshot", "FINAL_VISIBLE_ROW", &outcome],
            &[KEY, "Follow stopped."],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["Shell ID", "exited", &outcome],
            &["FINAL_VISIBLE_ROW"],
        );
        term.resize(22, 52);
        screen
            .parser
            .set_size(22.try_into().unwrap(), 52.try_into().unwrap());
        screen.wait(&mut term, &["Shell ID", "Age", &outcome]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["exited", &outcome, "FINAL_VISIBLE_ROW"],
            &[KEY],
        );
        term.send(b"\x1b");
        screen.wait(&mut term, &["Shell ID", &outcome]);
        term.resize(30, 120);
        screen
            .parser
            .set_size(30.try_into().unwrap(), 120.try_into().unwrap());
        screen.wait(&mut term, &["Shell ID", "Elapsed", &outcome]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["ready", "1 shell result"],
            &["Shell ID", "FINAL_VISIBLE_ROW", &outcome],
        );
        term.shutdown();
        assert_eq!(server.request_count(), 2);
        let public = Pty::primary(&term.bytes);
        assert!(!public.contains("FINAL_VISIBLE_ROW") && !public.contains(&outcome));
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shell_completion_does_not_submit_behind_exit_or_on_staying_in_either_layout() {
    use opencode_core::background_shells::BACKGROUND_RESUME_DEBOUNCE;
    for (mode, early) in [
        ("tui", false),
        ("mini", false),
        ("tui", true),
        ("mini", true),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let project = root.join("project");
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
        fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
        fs::write(
            &paths.global_config,
            "auto_resume=true\n[permissions]\nshell=\"allow\"\n",
        )
        .unwrap();
        let command = "n=0; while [ ! -e finish ] && [ $n -lt 300 ]; do \
            sleep 0.05; n=$((n+1)); done; printf x > finished";
        let cassette = root.join("exit-handoff.jsonl");
        fs::write(
            &cassette,
            approval_cassette("bash", serde_json::json!({"command":command})),
        )
        .unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let mut term = Pty::launch_mode(root, server.base_url(), &[mode], None, None);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"check this command\r");
        screen.wait(&mut term, &["bash · running", "Ctrl+B"]);
        term.send(b"\x02");
        screen.wait(&mut term, &["All done", "1 shell", "● ready"]);
        term.send(b"exit\r");
        screen.wait(&mut term, &["Exit TruongCode?", "y Exit"]);
        assert_eq!(server.request_count(), 2);
        fs::write(project.join("finish"), []).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while !project.join("finished").exists() {
            assert!(Instant::now() < deadline);
            term.pump();
        }
        // Dismiss on either side of the debounce. In both cases the
        // original completion must still be waiting after Stay.
        for stay in [false, true] {
            if stay {
                term.send(b"\x1b");
                screen.check(&mut term, &["exit", "● ready"], &["Exit TruongCode?"]);
            }
            let delay = if !stay && early {
                BACKGROUND_RESUME_DEBOUNCE / 3
            } else {
                BACKGROUND_RESUME_DEBOUNCE * 4
            };
            let until = Instant::now() + delay;
            while Instant::now() < until {
                term.pump();
                assert_eq!(
                    server.request_count(),
                    2,
                    "{mode} early={early} stay={stay}"
                );
            }
            if !stay {
                screen.check(
                    &mut term,
                    &["Exit TruongCode?", "y Exit"],
                    &["Exit paused."],
                );
            }
        }
        // The notice remains available for a normal later user turn.
        term.send(b"\r");
        screen.wait(&mut term, &["Exit TruongCode?", "y Exit"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["● ready", "1 shell result"],
            &["Exit TruongCode?", "exit 0"],
        );
        term.shutdown();
        assert_eq!(server.request_count(), 2);
        assert!(!Pty::primary(&term.bytes).contains("Exit TruongCode?"));
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shell_job_pointer_highlights_before_requesting_one_private_snapshot_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let project = root.join("project");
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
        fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
        fs::write(
            &paths.global_config,
            "auto_resume=false\n[permissions]\nshell=\"allow\"\n",
        )
        .unwrap();
        let command = "cat sample; n=0; while [ ! -e finish ] && [ $n -lt 300 ]; do \
            sleep 0.05; n=$((n+1)); done; cat finish";
        let cassette = root.join("pointer.jsonl");
        fs::write(
            &cassette,
            approval_cassette("bash", serde_json::json!({"command":command})),
        )
        .unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let mut term = Pty::launch_mode(root, server.base_url(), &[mode], None, None);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        fs::write(project.join("sample"), "PRIVATE_CLICK_ROW\n").unwrap();
        term.send(b"review this command\r");
        screen.wait(&mut term, &["bash · running", "Ctrl+B", "output <1 KiB"]);
        term.send(b"\x02");
        screen.wait(&mut term, &["All done", "1 shell", "● ready"]);
        term.send(b"/jobs\r");
        screen.check(
            &mut term,
            &["Shell ID", "› sh_", "running"],
            &["PRIVATE_CLICK_ROW", "Click again", "output snapshot"],
        );
        let contents = screen.parser.screen().contents();
        let (x, y) = contents
            .lines()
            .enumerate()
            .find_map(|(i, line)| {
                let (prefix, _) = line.split_once("› sh_")?;
                Some((ratatui::text::Span::raw(prefix).width() + 3, i + 1))
            })
            .unwrap();
        let click = format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m");
        term.send(click.as_bytes());
        screen.check(
            &mut term,
            &["› sh_", "Click again"],
            &["PRIVATE_CLICK_ROW", "output snapshot", "Stop this shell"],
        );
        term.send(click.as_bytes());
        screen.check(
            &mut term,
            &["PRIVATE_CLICK_ROW", "output snapshot"],
            &["Following output", "Stop this shell"],
        );
        fs::write(project.join("finish"), "FINAL_CLICK_ROW\n").unwrap();
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["Shell ID", "› sh_"],
            &["PRIVATE_CLICK_ROW", "FINAL_CLICK_ROW", "Click again"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["● ready", "1 shell result"],
            &["Shell ID", "FINAL_CLICK_ROW"],
        );
        term.shutdown();
        assert_eq!(server.request_count(), 2);
        let public = Pty::primary(&term.bytes);
        for hidden in [
            "PRIVATE_CLICK_ROW",
            "FINAL_CLICK_ROW",
            "Shell ID",
            "Click again",
            "output snapshot",
        ] {
            assert!(!public.contains(hidden));
        }
        server.shutdown().await;
    }
}
