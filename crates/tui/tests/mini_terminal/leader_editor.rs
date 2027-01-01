use super::*;
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

fn paths(root: &Path) -> ConfigPaths {
    ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"))
}

#[test]
fn external_editor_has_the_terminal_returns_two_private_lines_and_never_submits() {
    for (mode, slash) in [("tui", false), ("mini", false), ("mini", true)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // A local editor outside the workspace, with no terminal output.
        // A successful edit requires three real tty descriptors and an
        // ordinary draft file inside the private working directory.
        let editor = root.join("fake editor.sh");
        fs::write(
            &editor,
            r#"#!/bin/sh
set -eu
test "$#" = 1
test -t 0
test -t 1
test -t 2
test -z "${PTY_TEST_KEY+x}"
test -f "$1"
test ! -L "$1"
test "$1" = "$(pwd -P)/prompt.md"
printf '%s' "$1" > "$HOME/editor-path"
seed=$(cat "$1")
printf 'edited <%s>\nsecond line' "$seed" > "$1"
"#,
        )
        .unwrap();
        fs::set_permissions(&editor, fs::Permissions::from_mode(0o700)).unwrap();
        let mut cmd =
            Pty::fixture_command(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        cmd.env("VISUAL", "").env("EDITOR", &editor);
        let db = SqliteRepository::open(database_path(&paths(root))).unwrap();
        let chats = db.list_sessions().unwrap();
        let before = db.load_messages(chats[0].id).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        let (draft, action, expected) = if slash {
            (
                "/editor from slash",
                b"\r".as_slice(),
                "edited <from slash>",
            )
        } else {
            ("hello", b"\x18e".as_slice(), "edited <hello>")
        };
        term.send(draft.as_bytes());
        screen.wait(&mut term, &[draft]);
        term.send(action);
        term.wait(LEAVE);
        term.wait(ENTER);
        screen.check(
            &mut term,
            &[expected, "second line", "RECENT_REPLY"],
            &["/editor from slash"],
        );
        let previous = PathBuf::from(fs::read_to_string(root.join("editor-path")).unwrap());
        assert!(previous.starts_with(fs::canonicalize(root).unwrap()));
        assert!(!previous.starts_with(fs::canonicalize(root.join("project")).unwrap()));
        assert!(!previous.exists() && !previous.parent().unwrap().exists());
        term.send(b"_RESTORED");
        screen.wait(&mut term, &[expected, "second line_RESTORED"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for hidden in [draft, expected, "second line", "prompt.md", "RECENT_REPLY"] {
            assert!(!primary.contains(hidden), "{mode} released {hidden}");
        }
        assert_eq!(db.list_sessions().unwrap(), chats);
        assert_eq!(db.load_messages(chats[0].id).unwrap(), before);
    }
}

#[test]
fn session_leader_accepts_an_early_suffix_and_types_a_late_suffix_in_both_windows() {
    for (configured, early, late) in [(false, 1000, 2600), (true, 200, 1600)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cmd =
            Pty::fixture_command(root, "http://127.0.0.1:1", &["tui"], None, None, None, None);
        let cfg = paths(root);
        // Use the reference's suffix through the trusted user profile.
        // The native default for Ctrl+X L is Diagnostics.
        let keys = cfg.data_dir.join("tui-keys.json");
        let profile = r#"{"diagnostics.list":"none","session.list":"<leader>l"}"#;
        fs::write(&keys, profile).unwrap();
        if configured {
            fs::write(cfg.data_dir.join("tui-view.json"), r#"{"leader_ms":1000}"#).unwrap();
        }
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"KEEP_DRAFT");
        screen.wait(&mut term, &["KEEP_DRAFT"]);
        for delay in [early, late] {
            term.send(b"\x18");
            screen.wait(&mut term, &["guide", "cancel", "KEEP_DRAFT"]);
            // Start from the leader acknowledgement, never process launch.
            // Continue draining paints until the reference's input delay.
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(delay) {
                term.pump();
            }
            term.send(b"l");
            if delay == early {
                screen.check(
                    &mut term,
                    &["sessions ·", "private_title"],
                    &["KEEP_DRAFTl"],
                );
                term.send(b"\x1b");
                screen.check(
                    &mut term,
                    &["KEEP_DRAFT"],
                    &["sessions ·", "guide", "KEEP_DRAFTl"],
                );
            } else {
                screen.check(&mut term, &["KEEP_DRAFTl"], &["sessions ·", "guide"]);
            }
        }
        term.shutdown();
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("KEEP_DRAFT") && !primary.contains("private_title"));
    }
}

fn run_draft_editor(term: &mut Pty, root: &Path, action: &str) {
    fs::write(root.join("editor-action"), action).unwrap();
    term.send(b"\x18e");
    term.wait(LEAVE);
    term.wait(ENTER);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_editor_retains_picked_worker_and_file_without_reassigning_skills() {
    for layout in ["tui", "mini"] {
        for removed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let cassette = root.join("reply.jsonl");
            let answer = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
                .lines()
                .nth(3)
                .unwrap();
            fs::write(&cassette, format!("{answer}\n")).unwrap();
            let provider = MockCassetteServer::start(cassette).await;
            let mut cmd =
                Pty::fixture_command(root, provider.base_url(), &[layout], None, None, None, None);
            let project = root.join("project");
            fs::write(project.join("@pair-alpha"), "PRIVATE_FILE_BODY").unwrap();
            for id in ["general", "pair-alpha", "manual"] {
                let skill = project.join(".opencode/skills").join(id);
                fs::create_dir_all(&skill).unwrap();
                fs::write(skill.join("SKILL.md"),"---\ndescription: local skill\ndisable-model-invocation: true\n---\nPRIVATE_SKILL_BODY").unwrap();
            }
            let editor = root.join("local editor.sh");
            fs::write(
                &editor,
                r#"#!/bin/sh
set -eu
test -z "${PTY_TEST_KEY+x}"
case "$(cat "$HOME/editor-action")" in
  noop) exit 0 ;;
  cancel) printf 'DISCARDED' > "$1"; exit 9 ;;
  duplicate) printf 'ask @general @general on @pair-alpha using @manual now' > "$1" ;;
  remove) printf 'Removed both picks' > "$1" ;;
  revise) printf '東京 @pair-alpha for @general, using @manual now' > "$1" ;;
  *) exit 10 ;;
esac
"#,
            )
            .unwrap();
            fs::set_permissions(&editor, fs::Permissions::from_mode(0o700)).unwrap();
            cmd.env("VISUAL", "").env("EDITOR", &editor);
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            term.send(b"ask @general");
            screen.check(
                &mut term,
                &["worker  @general", "insert worker name"],
                &["Searching workspace"],
            );
            term.send(b"\t");
            screen.check(&mut term, &["ask @general"], &["insert worker name"]);
            term.send(b"on @pair");
            screen.check(&mut term, &["@pair-alpha"], &["Searching workspace"]);
            term.send(b"\t");
            screen.check(&mut term, &["ask @general on @pair-alpha"], &["F5 skills"]);
            term.send(b"using @manual now");
            let original = "ask @general on @pair-alpha using @manual now";
            screen.wait(&mut term, &[original]);
            run_draft_editor(&mut term, root, "noop");
            screen.check(&mut term, &[original], &["Editor exited", "DISCARDED"]);
            run_draft_editor(&mut term, root, "cancel");
            screen.check(
                &mut term,
                &[original, "Editor exited unsuccessfully"],
                &["DISCARDED"],
            );
            run_draft_editor(&mut term, root, "duplicate");
            screen.check(
                &mut term,
                &[original, "Ambiguous references in the edit"],
                &["@general @general"],
            );
            if removed {
                run_draft_editor(&mut term, root, "remove");
                screen.check(
                    &mut term,
                    &["Removed both picks"],
                    &["@general", "@pair-alpha"],
                );
            }
            run_draft_editor(&mut term, root, "revise");
            let revised = "東京 @pair-alpha for @general, using @manual now";
            screen.check(&mut term, &[revised], &["DISCARDED"]);
            assert_eq!(provider.request_count(), 0);
            term.send(b"\r");
            screen.wait(&mut term, &["All done", "● ready"]);
            term.shutdown();
            assert_eq!(provider.request_count(), 1);
            let body = provider.recorded_requests()[0].json();
            assert!(body["messages"].to_string().contains(revised));
            let description = |name: &str| {
                body["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["name"] == name)
                    .unwrap()["description"]
                    .as_str()
                    .unwrap()
            };
            assert_eq!(
                description("subagent")
                    .contains("Worker references in the initial prompt: @general."),
                !removed
            );
            if removed {
                assert!(description("skill")
                    .ends_with("The current user message mentions pair-alpha, general, manual."));
            } else {
                assert!(description("skill").ends_with("The current user message mentions manual."));
            }
            for hidden in ["PRIVATE_SKILL_BODY", "PRIVATE_FILE_BODY", "DISCARDED"] {
                assert!(!body.to_string().contains(hidden));
                assert!(!String::from_utf8_lossy(&term.bytes).contains(hidden));
            }
            let primary = Pty::primary(&term.bytes);
            assert!(!primary.contains(original) && !primary.contains(revised));
            provider.shutdown().await;
        }
    }
}

#[test]
fn foreground_editor_return_rechecks_title_consent_before_the_next_draw() {
    use opencode_integrations::env_secrets::{EnvSecretScope, EnvSecretStore};

    const CHILD: &str = "\x1b]2;Fixture editor\x07";
    const NAMED: &str = "\x1b]2;TruongCode - Parsing imports\x07";
    const GENERIC: &str = "\x1b]2;TruongCode\x07";
    for mode in ["tui", "mini"] {
        for case in [
            "named",
            "generic",
            "disabled",
            "renamed",
            "changed",
            "protected",
            "switched",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            // Change the fixture only while the editor owns the terminal.
            // Its blocking read keeps the test independent of timing.
            let editor = root.join("title-editor");
            fs::write(
                &editor,
                r#"#!/bin/sh
set -eu
test -t 0
test -t 1
printf '\033]2;Fixture editor\007'
IFS= read -r answer
printf 'RETURNED_DRAFT' > "$1"
"#,
            )
            .unwrap();
            fs::set_permissions(&editor, fs::Permissions::from_mode(0o700)).unwrap();
            let mut flags = vec![mode];
            if case != "generic" {
                flags.push("--show-chat-title");
            }
            let (mut cmd, id) =
                Pty::session_fixture(root, "http://127.0.0.1:1", &flags, None, None, None, None);
            cmd.args(["-s", &id.to_string()])
                .env("VISUAL", "")
                .env("EDITOR", &editor);
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                canonicalize_workspace(&root.join("project")).unwrap(),
            );
            let enabled = case != "disabled";
            fs::write(
                paths.data_dir.join("tui-view.json"),
                format!(r#"{{"terminal_title":{enabled}}}"#),
            )
            .unwrap();
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            db.update_session_title(id, "Parsing imports").unwrap();
            let before = db.load_messages(id).unwrap();
            let other = if case == "switched" {
                let row = db.get_session(id).unwrap().unwrap();
                let target = db
                    .create_session(
                        &NewSession::new(&row.workspace_path, "fixture")
                            .with_title("Line wrapping"),
                    )
                    .unwrap();
                for (role, text, n) in [
                    (Role::User, "Question", 1),
                    (Role::Assistant, "SWITCHED_REPLY", 2),
                ] {
                    db.append_message(&Message::text(target.id, role, text, target.created_at + n))
                        .unwrap();
                }
                Some((target.id, db.load_messages(target.id).unwrap()))
            } else {
                None
            };
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            if enabled {
                term.wait(if case == "generic" { GENERIC } else { NAMED });
            }
            screen.wait(&mut term, &["RECENT_REPLY"]);
            if case == "renamed" {
                term.send(b"/rename\r");
                screen.wait(&mut term, &["Rename › Parsing imports"]);
                term.send(b"\x15Parsing comments");
                screen.wait(&mut term, &["Rename › Parsing comments"]);
                term.send(b"\r");
                screen.wait(&mut term, &["Tab renamed"]);
            } else if case == "switched" {
                term.send(if mode == "mini" { b"\x12" } else { b"\x0c" });
                screen.wait(&mut term, &["sessions · newest first", "Line wrapping"]);
                term.send(b"Line wrapping");
                screen.wait(
                    &mut term,
                    &["sessions · 1 of 2 match", "Line wrapping · fixture"],
                );
                term.send(b"\r");
                screen.check(
                    &mut term,
                    &["SWITCHED_REPLY"],
                    &["RECENT_REPLY", "sessions ·"],
                );
            }
            term.send(b"ORIGINAL_DRAFT");
            screen.wait(&mut term, &["ORIGINAL_DRAFT"]);
            term.send(b"\x18e");
            term.wait(LEAVE);
            term.wait(CHILD);
            let start = term.mark;
            if case == "protected" {
                EnvSecretStore::from_paths(&paths)
                    .set(
                        &paths.workspace_root,
                        "SYNTHETIC_LABEL",
                        "Parsing imports",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            } else if case == "changed" {
                db.update_session_title(id, "Other process").unwrap();
            }
            term.send(b"\n");
            term.wait(ENTER);
            screen.check(&mut term, &["RETURNED_DRAFT"], &["ORIGINAL_DRAFT"]);
            let resumed = String::from_utf8_lossy(&term.bytes[start..]);
            let expected = match case {
                "disabled" => "",
                "named" => NAMED,
                "renamed" => "\x1b]2;TruongCode - Parsing comments\x07",
                _ => GENERIC,
            };
            // Before another key, the next draw must update the title
            // exactly once, including when its visible text is unchanged.
            assert_eq!(
                resumed.matches("\x1b]2;").count(),
                usize::from(enabled),
                "{mode} {case}"
            );
            assert!(resumed.contains(expected), "{mode} {case}");
            term.shutdown();
            let output = String::from_utf8_lossy(&term.bytes);
            let cycles = if enabled { 2 } else { 0 };
            assert_eq!(
                output.matches("\x1b[22;2t").count(),
                cycles,
                "{mode} {case}"
            );
            assert_eq!(
                output.matches("\x1b]2;\x07\x1b[23;2t").count(),
                cycles,
                "{mode} {case}"
            );
            assert_eq!(output.matches(CHILD).count(), 1);
            assert!(!output.contains("\x1b]2;TruongCode - Other process"));
            assert!(!output.contains("\x1b]2;TruongCode - Line wrapping"));
            let primary = Pty::primary(&term.bytes);
            assert!(!primary.contains("ORIGINAL_DRAFT") && !primary.contains("RETURNED_DRAFT"));
            assert_eq!(db.load_messages(id).unwrap(), before);
            if let Some((target, history)) = other {
                assert_eq!(db.load_messages(target).unwrap(), history);
            }
        }
    }
}
