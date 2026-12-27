//! Signals only target the direct, still-unreaped CLI child. The older
//! invocation owns an independent shell in the same physical workspace.
use super::foreground_wait::through_wait;
use super::*;
use tokio::process::Child;

fn signal(child: &mut Child, name: &str) {
    assert!(child.try_wait().unwrap().is_none());
    assert!(std::process::Command::new("kill")
        .args([name, &child.id().unwrap().to_string()])
        .status()
        .unwrap()
        .success());
}

// Selecting -o pins its parent directory immediately before the blocking
// read. Watch that *separate* directory, never the process's cwd. This
// establishes startup without writing a byte, sending EOF, or using a timer
// to guess how far the CLI got.
#[cfg(target_os = "linux")]
async fn pinned(pid: u32, dir: &Path) -> bool {
    let Ok(files) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    files
        .flatten()
        .any(|entry| std::fs::read_link(entry.path()).is_ok_and(|p| p == dir))
}
#[cfg(target_os = "macos")]
async fn pinned(pid: u32, dir: &Path) -> bool {
    TokioCommand::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-p", &pid.to_string()])
        .arg(dir)
        .kill_on_drop(true)
        .output()
        .await
        .unwrap()
        .status
        .success()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn sigterm_on_silent_explicit_stdin_never_starts_a_session_or_an_implicit_log() {
    use std::os::unix::process::ExitStatusExt;

    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "input", "received")).await;
    env.write_models(server.base_url());
    let dest = env.workspace.join("answer");
    std::fs::create_dir(&dest).unwrap();
    let log = env.state_home.join("opencode-rs/debug.log");
    for explicit in [false, true] {
        let mut cmd = env.command_in(
            &env.workspace,
            &["run", "--stdin", "--json", "-o", "answer/out.txt"],
        );
        if explicit {
            cmd.arg("--log-level=debug");
        }
        let mut child = cmd
            .env("ANTHROPIC_API_KEY", TEST_API_KEY)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // wait_with_output closes Child::stdin, so retain the open writer.
        let writer = child.stdin.take().unwrap();
        let deadline = Duration::from_secs(15);
        tokio::time::timeout(deadline, async {
            while !pinned(child.id().unwrap(), &dest).await {
                assert!(child.try_wait().unwrap().is_none());
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("CLI selected the output before waiting for stdin");
        signal(&mut child, "-TERM");
        let out = tokio::time::timeout(deadline, child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        drop(writer);
        assert_eq!(out.status.signal(), Some(libc::SIGTERM), "{out:?}");
        assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
        assert_eq!(server.request_count(), 0);
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
        assert!(!env.data_home.join("opencode-rs").exists());
        assert_eq!(
            log.exists(),
            explicit,
            "debug.log was created before reading any input"
        );
        assert_eq!(env.state_home.join("opencode-rs").exists(), explicit);
    }
    server.shutdown().await;
}

// The supervised shell reaps its own child on termination. The child's
// marker distinguishes real group termination from only stopping the CLI.
fn shell(name: &str) -> String {
    let script = format!(
        r#"
        test -z "$ANTHROPIC_API_KEY" || exit 9
        sh -c '
            trap "echo terminated > {name}.term; exit 0" TERM
            echo $$ > {name}.child
            n=0
            while [ ! -f {name}.release ]; do
                [ -f opencode.toml ] && [ "$n" -lt 900 ] || exit 10
                n=$((n + 1))
                sleep 0.05
            done
            cat {name}.release
        ' &
        leaf=$!
        trap 'wait "$leaf"; exit 143' TERM
        echo $$ > {name}.leader
        wait "$leaf"
    "#
    );
    tool_use_turn(name, "bash", &json!({"command":script,"background":true}))
}

// No signals to recorded PIDs. If a test assertion fails, release both
// gates before the workspace disappears. The CLI uses kill_on_drop and
// the fixture loop also exits independently if the workspace is removed.
struct Gates<'a>(&'a TestEnv);
impl Drop for Gates<'_> {
    fn drop(&mut self) {
        for name in ["older", "newer"] {
            let _ = std::fs::write(self.0.workspace.join(format!("{name}.release")), "done");
        }
    }
}

struct Waiting {
    child: Child,
    prefix: Vec<u8>,
    session: Uuid,
    shell: String,
    leader: i32,
    leaf: i32,
}

fn group(pid: i32) -> Option<i32> {
    assert!(pid > 1);
    // SAFETY: only query a process group. No signal or pointer is passed.
    let pgid = unsafe { libc::getpgid(pid) };
    (pgid > 0).then_some(pgid)
}

impl Waiting {
    async fn start(env: &TestEnv, name: &str, resume: Option<Uuid>) -> Self {
        let route =
            resume.map_or_else(|| format!("--title={name}"), |id| format!("--session={id}"));
        let mut child = env
            .command_in(
                &env.workspace,
                &[
                    "run",
                    "--json",
                    "--yes",
                    "--wait-for-jobs=60",
                    "--max-steps=3",
                    &route,
                    "-o",
                    &format!("{name}.answer"),
                    name,
                ],
            )
            .env("ANTHROPIC_API_KEY", TEST_API_KEY)
            .env("TRUONGCODE_SHELL", "sh")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let prefix = through_wait(child.stdout.as_mut().unwrap(), false).await;
        let events = parse_events(std::str::from_utf8(&prefix).unwrap());
        let session = first_session_id(&events);
        let shell = events
            .iter()
            .find_map(|e| match e {
                AgentEvent::BackgroundWait {
                    session_id,
                    shell_ids,
                    worker_ids,
                } => {
                    assert_eq!(*session_id, session);
                    assert!(worker_ids.is_empty());
                    assert_eq!(shell_ids.len(), 1);
                    Some(shell_ids[0].clone())
                }
                _ => None,
            })
            .unwrap();
        let pid = |role: &str| {
            std::fs::read_to_string(env.workspace.join(format!("{name}.{role}")))
                .ok()?
                .strip_suffix('\n')?
                .parse::<i32>()
                .ok()
        };
        let (leader, leaf) = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let (Some(leader), Some(leaf)) = (pid("leader"), pid("child")) {
                    break (leader, leaf);
                }
                assert!(child.try_wait().unwrap().is_none());
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("shell and descendant live");
        let receipt = format!(
            "Shell ID: {shell}
PID: {leader}
"
        );
        assert!(events.iter().any(|event| matches!(event,
            AgentEvent::ToolCallCompleted { call_id, output, is_error:false, .. }
            if call_id == name && output.contains(&receipt)
        )));
        assert_ne!(leader, leaf);
        assert_eq!(group(leader), Some(leader));
        assert_eq!(group(leaf), Some(leader));
        assert!(!env.workspace.join(format!("{name}.answer")).exists());
        Self {
            child,
            prefix,
            session,
            shell,
            leader,
            leaf,
        }
    }

    async fn finish(self, reason: TurnStopReason, code: i32, steps: u32) -> Vec<AgentEvent> {
        let mut out = tokio::time::timeout(Duration::from_secs(15), self.child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        out.stdout.splice(..0, self.prefix);
        assert_exit(&out, code, "owned shell");
        let events = parse_events(&stdout_of(&out));
        assert!(events
            .iter()
            .filter_map(event_session_id)
            .all(|s| s == self.session));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AgentEvent::BackgroundWait { .. }))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AgentEvent::TurnFinished { .. }))
                .count(),
            1
        );
        assert_eq!(
            events.last(),
            Some(&AgentEvent::TurnFinished {
                session_id: self.session,
                reason,
                steps
            })
        );
        assert_eq!(group(self.leader), None);
        assert_eq!(group(self.leaf), None);
        events
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigint_stops_only_the_newer_shell_group_and_the_older_cli_finishes_its_followup() {
    verify_interruption(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigint_on_a_resumed_session_keeps_the_older_shell_and_followup_alive() {
    verify_interruption(true).await;
}

async fn verify_interruption(resumed: bool) {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let lines = [
        shell("older"),
        text_turn("Older waiting."),
        shell("newer"),
        text_turn("Newer waiting."),
        text_turn("Older complete."),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "scoped", &lines)).await;
    env.write_models(server.base_url());
    let _gates = Gates(&env);
    let mut old = Waiting::start(&env, "older", None).await;
    assert_eq!(server.request_count(), 2);
    let mut new = Waiting::start(&env, "newer", resumed.then_some(old.session)).await;
    assert_eq!(server.request_count(), 4);
    assert_eq!(old.session == new.session, resumed);
    assert_eq!(
        server.recorded_requests()[2].json()["messages"]
            .to_string()
            .contains("Older waiting."),
        resumed
    );
    // The short shell ID is unique within a process. Ownership is
    // established by the CLI and process group even if two IDs collide.
    assert!(old.shell.starts_with("sh_") && new.shell.starts_with("sh_"));
    assert_ne!(old.leader, new.leader);

    signal(&mut new.child, "-INT");
    let events = new.finish(TurnStopReason::Cancelled, 130, 2).await;
    assert!(events
        .iter()
        .all(|e| !matches!(e, AgentEvent::SteerInjected { .. })));
    assert!(env.workspace.join("newer.term").is_file());
    assert!(!env.workspace.join("newer.answer").exists());
    assert_eq!(server.request_count(), 4);
    assert!(old.child.try_wait().unwrap().is_none());
    assert_eq!(group(old.leader), Some(old.leader));
    assert_eq!(group(old.leaf), Some(old.leader));
    assert!(!env.workspace.join("older.term").exists());
    assert!(!env.workspace.join("older.answer").exists());

    let old_shell = old.shell.clone();
    env.write_workspace_file("older.release", "OLDER_SHELL_RESULT");
    let events = old.finish(TurnStopReason::Completed, 0, 3).await;
    let reports: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::SteerInjected { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].contains("OLDER_SHELL_RESULT") && reports[0].contains(&old_shell));
    assert_eq!(env.read_workspace_file("older.answer"), "Older complete.");
    assert!(!env.workspace.join("older.term").exists());
    assert!(!env.workspace.join("newer.answer").exists());
    assert_eq!(server.request_count(), 5);
    let messages = server.recorded_requests()[4].json()["messages"].to_string();
    assert_eq!(messages.matches("OLDER_SHELL_RESULT").count(), 1);
    assert!(!messages.contains("Newer waiting."));
    assert_eq!(
        env.repository().list_sessions().unwrap().len(),
        if resumed { 1 } else { 2 }
    );
    server.shutdown().await;
}
