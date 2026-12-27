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
