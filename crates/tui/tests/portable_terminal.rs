//! A real terminal on all desktop targets, including ConPTY on Windows.
//! Only the test workspace and its offline session are visible to the CLI.
use opencode_core::{normalize_path, Message, Role};
use opencode_integrations::config::ConfigPaths;
use opencode_storage::repository::{NewSession, SqliteRepository};
use opencode_tui::runtime::{canonicalize_workspace, database_path};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const DUMMY_KEY: &str = "private-test-pty-key";
const TIMEOUT: Duration = Duration::from_secs(20);

fn size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        ..Default::default()
    }
}

struct Terminal {
    child: Box<dyn Child + Send + Sync>,
    input: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    output: mpsc::Receiver<Vec<u8>>,
    parser: vt100::Parser,
    bytes: Vec<u8>,
    done: bool,
}

impl Terminal {
    fn launch(command: CommandBuilder) -> Self {
        let initial = size(30, 116);
        let pair = native_pty_system().openpty(initial).unwrap();
        let mut reader = pair.master.try_clone_reader().unwrap();
        let input = pair.master.take_writer().unwrap();
        // ConPTY can block on a full output pipe during a resize or close.
        // Always drain independently of input, including on test failures.
        let (send, output) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = [0; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if send.send(buf[..n].to_vec()).is_err() {
                            let _ = std::io::copy(&mut reader, &mut std::io::sink());
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        // portable-pty requests cursor inheritance on Windows. As the
        // terminal emulator, answer ConPTY before waiting for the child to
        // paint. The new screen starts at row 1, column 1.
        #[cfg(windows)]
        let input = {
            let mut writer = input;
            writer.write_all(b"\x1b[1;1R").unwrap();
            writer.flush().unwrap();
            writer
        };
        Self {
            child,
            input,
            master: pair.master,
            output,
            bytes: vec![],
            done: false,
            parser: vt100::Parser::new(
                initial.rows.try_into().unwrap(),
                initial.cols.try_into().unwrap(),
                0,
            ),
        }
    }

    fn send(&mut self, data: &[u8]) {
        self.input.write_all(data).unwrap();
        self.input.flush().unwrap();
    }

    fn resize(&mut self, dimensions: PtySize) {
        self.parser.set_size(
            dimensions.rows.try_into().unwrap(),
            dimensions.cols.try_into().unwrap(),
        );
        self.master.resize(dimensions).unwrap();
    }

    fn read(&mut self, timeout: Duration) -> bool {
        let Ok(packet) = self.output.recv_timeout(timeout) else {
            return false;
        };
        self.parser.process(&packet);
        self.bytes.extend_from_slice(&packet);
        assert!(
            self.bytes.len() < 4 * 1024 * 1024,
            "unexpected continuous terminal output"
        );
        true
    }

    #[track_caller]
    fn screen(&mut self, present: &[&str], absent: &[&str]) {
        let until = Instant::now() + TIMEOUT;
        loop {
            let text = self.parser.screen().contents();
            if present.iter().all(|label| text.contains(label))
                && absent.iter().all(|label| !text.contains(label))
            {
                return;
            }
            let wait = until.saturating_duration_since(Instant::now());
            assert!(
                !wait.is_zero() && self.read(wait),
                "expected {present:?} without {absent:?} on the active terminal ({} bytes received, child {:?})\n{text}",
                self.bytes.len(),
                self.child.try_wait()
            );
        }
    }

    fn finish(mut self) {
        self.send(b"/exit\r");
        self.screen(&["Exit TruongCode?"], &[]);
        self.send(b"y");
        let until = Instant::now() + TIMEOUT;
        loop {
            if let Some(code) = self.child.try_wait().unwrap() {
                self.done = true;
                assert!(code.success(), "application failed: {code:?}");
                break;
            }
            assert!(Instant::now() < until, "terminal did not exit");
            if !self.read(Duration::from_millis(40)) {
                thread::yield_now();
            }
        }
        // The pseudoconsole may keep the output pipe open until its
        // master is dropped. Check bytes already queued without waiting for EOF.
        while self.read(Duration::from_millis(20)) {}
        assert!(!String::from_utf8_lossy(&self.bytes).contains(DUMMY_KEY));
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if !self.done && self.child.try_wait().is_ok_and(|status| status.is_none()) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn fixture(root: &Path, mode: &str) -> (CommandBuilder, SqliteRepository, uuid::Uuid) {
    let project = root.join("Project with spaces");
    fs::create_dir(&project).unwrap();
    let project = canonicalize_workspace(&project).unwrap();
    let paths = ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
    fs::write(&paths.project_config, "default_model='fixture'\n").unwrap();
    let catalog = root.join("models.toml");
    fs::write(
        &catalog,
        r#"
[[providers]]
id="anthropic"
kind="anthropic"
base_url="http://127.0.0.1:1"
api_key_env="PORTABLE_PTY_TEST_KEY"
[[models]]
id="fixture"
provider="anthropic"
context_window=200000
max_output=4096
[[models]]
id="granite"
provider="anthropic"
context_window=100000
max_output=2048
"#,
    )
    .unwrap();
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    let session = db
        .create_session(
            &NewSession::new(normalize_path(&project), "fixture").with_title("Terminal test"),
        )
        .unwrap();
    for (offset, role, text) in [
        (0, Role::User, "Offline test"),
        (1, Role::Assistant, "SAVED_RESPONSE"),
    ] {
        db.append_message(&Message::text(
            session.id,
            role,
            text,
            session.created_at + offset,
        ))
        .unwrap();
    }
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_opencode-rs"));
    cmd.env_clear();
    cmd.cwd(&project);
    for key in ["HOME", "USERPROFILE", "TMP", "TEMP", "TMPDIR"] {
        cmd.env(key, root);
    }
    for (var, dir) in [
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_STATE_HOME", "state"),
        ("APPDATA", "config"),
        ("LOCALAPPDATA", "data"),
    ] {
        cmd.env(var, root.join(dir));
    }
    #[cfg(windows)]
    for key in ["SystemRoot", "WINDIR", "PATH", "PATHEXT", "ComSpec"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    #[cfg(unix)]
    cmd.env("PATH", "/usr/bin:/bin");
    cmd.env("TERM", "xterm-256color");
    cmd.env("OPENCODE_RS_MODELS", catalog);
    cmd.env("PORTABLE_PTY_TEST_KEY", DUMMY_KEY);
    cmd.args([mode, "-s", &session.id.to_string()]);
    (cmd, db, session.id)
}

fn exercise(mode: &str) {
    let root = tempfile::tempdir().unwrap();
    let (cmd, db, id) = fixture(root.path(), mode);
    let before = db.load_messages(id).unwrap();
    let mut term = Terminal::launch(cmd);
    term.screen(&["SAVED_RESPONSE"], &[]);
    term.send(b"PARKEDTEXT");
    term.screen(&["PARKEDTEXT"], &[]);
    term.send(b"\x18m");
    term.screen(&["switch model", "fixture", "granite"], &[]);
    term.resize(size(26, 98));
    term.send(b"gran");
    term.screen(&["switch model", "granite", "gran▌"], &["Type to filter"]);
    term.send(b"\x1b");
    term.screen(&["PARKEDTEXT", "SAVED_RESPONSE"], &["switch model"]);
    term.send(b"\x17");
    term.screen(&["SAVED_RESPONSE"], &["PARKEDTEXT"]);
    term.finish();
    assert_eq!(db.load_messages(id).unwrap(), before);
    assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "fixture");
}

#[test]
fn full_terminal_restores_the_prompt_after_picker_resize_on_a_native_pty() {
    exercise("tui");
}

#[test]
fn mini_terminal_restores_the_prompt_after_picker_resize_on_a_native_pty() {
    exercise("mini");
}

// Exercise the real input, permission and rendering loops across ConPTY and
// Unix PTYs. A confirmation must not read the file or send a model prompt.
fn review_file(mode: &str) {
    let root = tempfile::tempdir().unwrap();
    let (cmd, db, id) = fixture(root.path(), mode);
    let before = db.load_messages(id).unwrap();
    let folder = root.path().join("Project with spaces").join("draft notes");
    fs::create_dir(&folder).unwrap();
    const BODY: &str = "APPROVED_EXCERPT";
    const NEIGHBOR: &str = "UNSELECTED_NEIGHBOR";
    fs::write(folder.join("one.txt"), BODY).unwrap();
    fs::write(folder.join("two.txt"), NEIGHBOR).unwrap();
    let command = r#"/context file "draft notes/one.txt""#;
    let mut term = Terminal::launch(cmd);
    term.screen(&["SAVED_RESPONSE"], &[]);
    term.send(command.as_bytes());
    term.screen(&[command], &["Read this file?"]);
    for approve in [false, true] {
        term.send(b"\r");
        term.screen(
            &["Read this file?", "draft notes/one.txt"],
            &["permission required", BODY],
        );
        // Resizing invalidates the painted confirmation. ConPTY can deliver a
        // following key in that same batch, when the app must ignore it.
        // Observe a distinct, unreadable frame first so old screen contents
        // cannot satisfy the wait for the newly painted path and action.
        term.resize(size(28, 36));
        term.screen(&["Enlarge this window"], &["permission required", BODY]);
        term.resize(if approve { size(27, 112) } else { size(29, 96) });
        term.screen(
            &["Read this file?", "draft notes/one.txt", "Nothing is sent."],
            &["Enlarge this window", "permission required", BODY],
        );
        term.send(b"\r");
        term.screen(&["permission required", "one.txt"], &[BODY]);
        assert!(!String::from_utf8_lossy(&term.bytes).contains(BODY));
        if approve {
            term.send(b"y");
            term.screen(
                &["Preview local context", BODY, "Ctrl+Y"],
                &["permission required"],
            );
        } else {
            term.send(b"n");
            term.screen(&["denied"], &[BODY, "permission required"]);
        }
        term.send(b"\x1b");
        term.screen(
            &["SAVED_RESPONSE", command],
            &[BODY, "Preview local context", "denied"],
        );
        assert_eq!(db.load_messages(id).unwrap(), before);
    }
    assert!(!String::from_utf8_lossy(&term.bytes).contains(NEIGHBOR));
    // Ctrl+W crosses each word of the restored command on both platforms.
    term.send(b"\x17\x17\x17\x17");
    term.screen(&["SAVED_RESPONSE"], &["/context", "draft notes", "one.txt"]);
    term.finish();
    assert_eq!(db.load_messages(id).unwrap(), before);
}

#[test]
fn full_terminal_reviews_spaced_file_paths_and_permissions_on_a_native_pty() {
    review_file("tui");
}

#[test]
fn mini_terminal_reviews_spaced_file_paths_and_permissions_on_a_native_pty() {
    review_file("mini");
}
