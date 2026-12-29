use super::*;
use opencode_integrations::config::{catalog_for, AuthStore};
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

const PASS: &str = "synthetic-local-transfer";
const BEGIN: &str = "New backup passphrase (at least 12 characters): ";
const AGAIN: &str = "Repeat passphrase: ";
const RESTORE: &str = "Backup passphrase: ";
const CATALOG: &str = r#"
[[providers]]
id="alpha"
kind="anthropic"
base_url="http://127.0.0.1:9"
api_key_env="TEST_ACCOUNT_PRIMARY"

[[providers]]
id="beta"
kind="openai_compat"
base_url="http://127.0.0.1:9/v1"
api_key_env="TEST_ACCOUNT_SECOND"
"#;

struct Lab {
    root: tempfile::TempDir,
    paths: ConfigPaths,
    catalog: PathBuf,
}

impl Lab {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let catalog = root.path().join("models.toml");
        fs::write(&catalog, CATALOG).unwrap();
        let mut paths = export_workspace(root.path());
        paths.model_catalog = Some(catalog.clone());
        Self {
            root,
            paths,
            catalog,
        }
    }

    fn store(&self) -> AuthStore {
        self.paths.auth_store()
    }

    fn seed(&self) {
        let store = self.store();
        store.save_profile("alpha", "home", KEY).unwrap();
        store
            .save_profile("alpha", "work", "synthetic-work")
            .unwrap();
        store.save_api_key("beta", "synthetic-other").unwrap();
    }

    fn path(&self) -> PathBuf {
        self.root.path().join("Local profiles — copy.bin")
    }

    fn fixture(&self) -> PathBuf {
        let catalog = catalog_for(&self.paths).unwrap();
        let path = self.path();
        let bytes = self
            .store()
            .encrypted_backup(&catalog, Some("alpha"), PASS)
            .unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    fn start(&self, args: &[&str], path: &Path) -> Pty {
        let mut cmd = export_command(self.root.path(), &self.paths.workspace_root, args);
        cmd.env("OPENCODE_RS_MODELS", &self.catalog).arg(path);
        Pty::attach(cmd, true)
    }

    fn export(&self, name: &str) -> Pty {
        self.start(&["auth", "export", name, "--output"], &self.path())
    }

    fn import(&self, path: &Path) -> Pty {
        self.start(&["auth", "import"], path)
    }
}

fn enter(term: &mut Pty) {
    term.send(format!("{PASS}\r").as_bytes());
}

fn finish(mut term: Pty, expected: i32) -> String {
    let stdout = finish_export(&mut term, expected);
    assert!(stdout.is_empty());
    let text = String::from_utf8(term.bytes.clone()).unwrap();
    for hidden in ["synthetic-", PASS, KEY, "127.0.0.1", "TEST_ACCOUNT_"] {
        assert!(!text.contains(hidden));
    }
    text
}

#[test]
fn backup_cli_unknown_provider_missing_input_and_existing_destination_have_no_side_effects() {
    let lab = Lab::new();
    lab.seed();
    let before = fs::read(&lab.paths.auth_file).unwrap();
    let path = lab.path();
    let missing = finish(lab.import(&path), 1);
    assert!(!missing.contains(RESTORE));
    let unknown = finish(lab.export("unknown"), 1);
    assert!(unknown.contains("No saved profiles for that selection"));
    assert!(!unknown.contains(BEGIN) && !unknown.contains(AGAIN));
    assert!(!path.exists());

    fs::write(&path, b"prior contents").unwrap();
    let existing = finish(lab.export("alpha"), 1);
    assert!(existing.contains("destination already exists") && !existing.contains(BEGIN));
    assert_eq!(fs::read(&path).unwrap(), b"prior contents");

    let output = lab.root.path().join("absent at first");
    let mut raced = lab.start(&["auth", "export", "--all", "-o"], &output);
    raced.wait(BEGIN);
    enter(&mut raced);
    raced.wait(AGAIN);
    fs::write(&output, b"newer file").unwrap();
    enter(&mut raced);
    finish(raced, 1);
    assert_eq!(fs::read(&output).unwrap(), b"newer file");
    assert!(fs::read(&lab.paths.auth_file).unwrap() == before);
}

#[test]
fn backup_cli_cancellation_during_any_private_prompt_keeps_store_and_destination_unchanged() {
    let lab = Lab::new();
    lab.seed();
    let before = fs::read(&lab.paths.auth_file).unwrap();
    for prompt in [BEGIN, AGAIN] {
        let mut term = lab.export("alpha");
        term.wait(BEGIN);
        if prompt == AGAIN {
            enter(&mut term);
            term.wait(AGAIN);
        }
        term.send(b"synthetic-partial\x03");
        let text = finish(term, 1);
        assert!(!text.contains("Encrypted backup saved"));
        assert!(!lab.path().exists());
        assert!(fs::read(&lab.paths.auth_file).unwrap() == before);
    }
    let other = Lab::new();
    let path = lab.fixture();
    let bytes = fs::read(&path).unwrap();
    let mut term = other.import(&path);
    term.wait(RESTORE);
    term.send(b"synthetic-partial");
    term.send(b"\x1b");
    assert!(!finish(term, 1).contains("Restored"));
    assert!(!other.paths.auth_file.exists());
    assert!(fs::read(&path).unwrap() == bytes);
}

#[test]
fn backup_cli_selects_one_provider_and_restores_without_changing_existing_accounts() {
    let source = Lab::new();
    source.seed();
    let original = source.store().load().unwrap();
    let mut export = source.export("alpha");
    export.wait(BEGIN);
    enter(&mut export);
    export.wait(AGAIN);
    assert!(!source.path().exists());
    enter(&mut export);
    assert!(finish(export, 0).contains("Encrypted backup saved"));
    let path = source.path();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    assert_eq!(source.store().load().unwrap(), original);
    let output = fs::read(&path).unwrap();
    assert!(!String::from_utf8_lossy(&output).contains("synthetic-"));
    for target in ["fresh", "partial", "known"] {
        let to = Lab::new();
        let store = to.store();
        if target != "fresh" {
            store
                .save_profile("alpha", "work", "synthetic-preferred")
                .unwrap();
            if target == "known" {
                store
                    .save_profile("alpha", "home", "synthetic-local")
                    .unwrap();
            }
            store
                .save_profile("alpha", "existing", "synthetic-active")
                .unwrap();
            store.save_api_key("beta", "synthetic-unrelated").unwrap();
        }
        let before = fs::read(&to.paths.auth_file).ok();
        let mut import = to.import(&path);
        import.wait(RESTORE);
        assert!(fs::read(&to.paths.auth_file).ok() == before);
        enter(&mut import);
        let text = finish(import, 0);
        let saved = store.load().unwrap();
        let alpha = &saved.providers["alpha"];
        match target {
            "fresh" => {
                assert!(text.contains("Restored 2 profiles. Kept 0 existing profiles."));
                assert_eq!(saved.providers.len(), 1);
                assert_eq!(alpha, &original.providers["alpha"]);
            }
            "partial" => {
                assert!(text.contains("Restored 1 profiles. Kept 1 existing profiles."));
                assert_eq!(alpha.active_profile(), "existing");
                assert!(alpha.api_key == "synthetic-active");
                assert!(saved.providers["beta"].api_key == "synthetic-unrelated");
                store.switch_profile("alpha", "work").unwrap();
                assert!(
                    store.stored_api_key("alpha").unwrap().as_deref()
                        == Some("synthetic-preferred")
                );
                store.switch_profile("alpha", "home").unwrap();
                assert!(store.stored_api_key("alpha").unwrap().as_deref() == Some(KEY));
            }
            _ => {
                assert!(text.contains("Restored 0 profiles. Kept 2 existing profiles."));
                assert!(fs::read(&to.paths.auth_file).ok() == before);
            }
        }
        assert!(fs::read(&path).unwrap() == output);
    }
}

#[test]
fn backup_cli_rechecks_the_selected_route_after_the_prompt_without_blocking_unrelated_changes() {
    let source = Lab::new();
    source.seed();
    let backup = source.fixture();
    for id in ["PRIMARY", "SECOND"] {
        let target = Lab::new();
        let mut term = target.import(&backup);
        term.wait(RESTORE);
        fs::write(
            &target.catalog,
            CATALOG.replace(&format!("TEST_ACCOUNT_{id}"), "TEST_ACCOUNT_CHANGED"),
        )
        .unwrap();
        enter(&mut term);
        if id == "PRIMARY" {
            assert!(finish(term, 1).contains("changed"));
            assert!(!target.paths.auth_file.exists());
        } else {
            assert!(finish(term, 0).contains("Restored 2 profiles"));
            assert_eq!(target.store().load().unwrap().providers.len(), 1);
        }
        let exporter = Lab::new();
        exporter.seed();
        let mut term = exporter.export("alpha");
        term.wait(BEGIN);
        enter(&mut term);
        term.wait(AGAIN);
        fs::write(
            &exporter.catalog,
            CATALOG.replace(&format!("TEST_ACCOUNT_{id}"), "TEST_ACCOUNT_CHANGED"),
        )
        .unwrap();
        enter(&mut term);
        if id == "PRIMARY" {
            assert!(finish(term, 1).contains("changed"));
            assert!(!exporter.path().exists());
        } else {
            assert!(finish(term, 0).contains("Encrypted backup saved"));
            assert!(exporter.path().is_file());
        }
    }
}

#[test]
fn backup_cli_rejects_a_replaced_destination_directory_but_preserves_unrelated_activity() {
    let source = Lab::new();
    source.seed();
    let backup = source.fixture();
    for importing in [false, true] {
        for replace in [false, true] {
            let target = Lab::new();
            target.seed();
            let output_dir = target.root.path().join("output");
            fs::create_dir(&output_dir).unwrap();
            let file = output_dir.join("save.bin");
            let dir = if importing {
                target.paths.auth_file.parent().unwrap()
            } else {
                &output_dir
            };
            let mut term = if importing {
                target.import(&backup)
            } else {
                target.start(&["auth", "export", "alpha", "--output"], &file)
            };
            if importing {
                term.wait(RESTORE);
            } else {
                term.wait(BEGIN);
                enter(&mut term);
                term.wait(AGAIN);
            }
            if replace {
                fs::rename(dir, target.root.path().join("original")).unwrap();
                fs::create_dir(dir).unwrap();
            }
            let marker = dir.join("unrelated file");
            fs::write(&marker, b"unrelated activity").unwrap();
            enter(&mut term);
            let text = finish(term, i32::from(replace));
            assert_eq!(fs::read(&marker).unwrap(), b"unrelated activity");
            if replace {
                assert!(text.contains("changed"));
            }
            if importing {
                assert_eq!(target.paths.auth_file.exists(), !replace);
            } else {
                assert_eq!(file.exists(), !replace);
            }
        }
    }
}

#[test]
fn backup_cli_keeps_later_account_changes_and_refuses_a_replaced_input_file() {
    let source = Lab::new();
    source.seed();
    let backup = source.fixture();
    for case in ["newer", "unrelated", "input"] {
        let target = Lab::new();
        let mut term = target.import(&backup);
        term.wait(RESTORE);
        match case {
            "newer" => target
                .store()
                .save_api_key("alpha", "synthetic-later")
                .unwrap(),
            "unrelated" => target
                .store()
                .save_api_key("beta", "synthetic-later")
                .unwrap(),
            _ => {
                let bytes = fs::read(&backup).unwrap();
                fs::rename(&backup, source.root.path().join("moved")).unwrap();
                fs::write(&backup, bytes).unwrap();
            }
        }
        let before = fs::read(&target.paths.auth_file).ok();
        enter(&mut term);
        if case == "unrelated" {
            assert!(finish(term, 0).contains("Restored 2 profiles."));
            let accounts = target.store().load().unwrap();
            assert!(accounts.providers["beta"].api_key == "synthetic-later");
            assert_eq!(accounts.providers["alpha"].active_profile(), "work");
        } else {
            assert!(finish(term, 1).contains("changed"));
            assert!(fs::read(&target.paths.auth_file).ok() == before);
        }
    }
}

#[test]
fn backup_cli_unknown_export_target_never_falls_back_to_a_saved_provider_or_all() {
    let lab = Lab::new();
    lab.seed();
    let before = fs::read(&lab.paths.auth_file).unwrap();
    let text = finish(lab.export("synthetic-unknown"), 1);
    assert!(!text.contains(BEGIN) && !text.contains(AGAIN));
    assert!(text.contains(
        "No saved profiles for that selection. Use auth list to see available profiles."
    ));
    assert!(!text.contains("Encrypted backup saved") && !text.contains(RESTORE));
    assert!(!lab.path().exists());
    assert!(fs::read(&lab.paths.auth_file).unwrap() == before);
    assert_eq!(fs::read_to_string(&lab.catalog).unwrap(), CATALOG);
}

#[test]
fn backup_cli_missing_import_fails_privately_before_reading_password_or_account_catalog() {
    let lab = Lab::new();
    lab.seed();
    let before = fs::read(&lab.paths.auth_file).unwrap();
    fs::write(&lab.catalog, "synthetic-invalid-catalog [").unwrap();
    let absent = lab.root.path().join("synthetic-secret-path.bin");
    let text = finish(lab.import(&absent), 1);
    let missing = fs::symlink_metadata(&absent).unwrap_err();
    assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(text.trim(), format!("error: i/o error: {missing}"));
    assert!(!text.contains(RESTORE) && !text.contains(BEGIN) && !text.contains(AGAIN));
    assert!(fs::read(&lab.paths.auth_file).unwrap() == before);
    assert_eq!(
        fs::read_to_string(&lab.catalog).unwrap(),
        "synthetic-invalid-catalog ["
    );
}

#[test]
fn backup_cli_empty_selection_skips_both_prompts_but_valid_all_still_requires_confirmation() {
    let lab = Lab::new();
    let output = lab.path();
    let all = || lab.start(&["auth", "export", "--all", "-o"], &output);
    let empty = |term| {
        let text = finish(term, 1);
        assert!(text.contains("No saved profiles for that selection. Use auth list"));
        assert!(!text.contains(BEGIN) && !text.contains(AGAIN));
        assert!(!output.exists());
    };
    empty(all());
    empty(lab.export("alpha"));
    assert!(!lab.paths.auth_file.exists());

    lab.store().save_api_key("beta", "synthetic-beta").unwrap();
    let before = fs::read(&lab.paths.auth_file).unwrap();
    empty(lab.export("alpha"));
    assert!(fs::read(&lab.paths.auth_file).unwrap() == before);
    let mut valid = all();
    valid.wait(BEGIN);
    enter(&mut valid);
    valid.wait(AGAIN);
    assert!(!output.exists());
    enter(&mut valid);
    assert!(finish(valid, 0).contains("Encrypted backup saved"));
    assert!(output.is_file());
    assert!(fs::read(&lab.paths.auth_file).unwrap() == before);
}

fn pipe_import(lab: &Lab) -> Pty {
    let mut command = export_command(
        lab.root.path(),
        &lab.paths.workspace_root,
        &["auth", "import"],
    );
    command.env("OPENCODE_RS_MODELS", &lab.catalog);
    Pty::attach_input(command, false, geometry(24, 100), true)
}

fn finish_pipe(mut term: Pty, expected: i32) -> String {
    wait_for_export_exit(&mut term, expected);
    let text = String::from_utf8(term.bytes.clone()).unwrap();
    for hidden in [
        "synthetic-",
        PASS,
        KEY,
        "127.0.0.1",
        "TEST_ACCOUNT_",
        "TruongCode profiles",
    ] {
        assert!(!text.contains(hidden));
    }
    assert!(!text.contains(BEGIN) && !text.contains(AGAIN));
    text
}

#[test]
fn backup_cli_redirected_ciphertext_uses_a_private_keyboard_and_preserves_local_choices() {
    let lab = Lab::new();
    lab.seed();
    let bytes = fs::read(lab.fixture()).unwrap();
    let target = Lab::new();
    let store = target.store();
    store
        .save_profile("alpha", "home", "synthetic-local")
        .unwrap();
    store.save_api_key("beta", "synthetic-existing").unwrap();
    let before = fs::read(&target.paths.auth_file).unwrap();
    let mut term = pipe_import(&target);
    let mut pipe = term.child.stdin.take().unwrap();
    pipe.write_all(&bytes[..4]).unwrap();
    pipe.write_all(&bytes[4..]).unwrap();
    drop(pipe);
    term.wait(RESTORE);
    assert_ne!(flags(&term.slave), term.initial);
    assert_eq!(flags(&term.slave) & libc::ECHO, 0);
    assert!(fs::read(&target.paths.auth_file).unwrap() == before);
    enter(&mut term);
    let text = finish_pipe(term, 0);
    assert!(text.contains("Restored 1 profiles. Kept 1 existing profiles."));
    let saved = store.load().unwrap();
    let alpha = &saved.providers["alpha"];
    assert_eq!(alpha.active_profile(), "home");
    assert_eq!(alpha.profile_names(), ["home", "work"]);
    assert!(alpha.api_key == "synthetic-local");
    assert!(saved.providers["beta"].api_key == "synthetic-existing");
}

#[test]
fn backup_cli_redirected_cancel_or_changed_route_and_account_cannot_commit() {
    let source = Lab::new();
    source.seed();
    let bytes = fs::read(source.fixture()).unwrap();
    for action in [
        "cancel",
        "wrong",
        "replace",
        "route",
        "malformed",
        "appended",
    ] {
        let target = Lab::new();
        target
            .store()
            .save_profile("alpha", "work", "synthetic-first")
            .unwrap();
        let mut term = pipe_import(&target);
        let mut pipe = term.child.stdin.take().unwrap();
        if action == "malformed" {
            pipe.write_all(b"synthetic-input\0\xff").unwrap();
        } else {
            pipe.write_all(&bytes).unwrap();
            if action == "appended" {
                writeln!(pipe, "{PASS}").unwrap();
            }
        }
        drop(pipe);
        term.wait(RESTORE);
        assert_ne!(flags(&term.slave), term.initial);
        assert_eq!(flags(&term.slave) & libc::ECHO, 0);
        if action == "route" {
            fs::write(&target.catalog, CATALOG.replace(":9", ":8")).unwrap();
        } else if action == "replace" {
            target
                .store()
                .save_profile("alpha", "work", "synthetic-newer")
                .unwrap();
        }
        let before = fs::read(&target.paths.auth_file).unwrap();
        match action {
            "cancel" => term.send(b"synthetic-partial\x1b"),
            "wrong" => term.send(b"synthetic-wrong\r"),
            _ => enter(&mut term),
        }
        let error = finish_pipe(term, 1);
        let reason = match action {
            "cancel" => "cancelled",
            "replace" | "route" => "changed",
            _ => "Cannot open profile backup",
        };
        assert!(error.contains(reason), "{action}");
        assert!(!error.contains("Restored"));
        assert!(fs::read(&target.paths.auth_file).unwrap() == before);
    }
}

#[test]
fn backup_cli_redirected_stream_requires_eof_and_enforces_its_exact_size_boundary() {
    for action in ["empty", "held", "excess", "limit"] {
        let lab = Lab::new();
        let mut term = pipe_import(&lab);
        let mut writer = term.child.stdin.take().unwrap();
        let length = match action {
            "empty" => 0,
            "held" => 12,
            "excess" => AuthStore::BACKUP_MAX_BYTES + 1,
            _ => AuthStore::BACKUP_MAX_BYTES,
        };
        let send = std::thread::spawn(move || {
            writer.write_all(&vec![0xff; length]).unwrap();
            (action == "held").then_some(writer)
        });
        if action == "limit" {
            term.wait(RESTORE);
            term.send(b"\x1b");
        }
        let output = finish_pipe(term, 1);
        drop(send.join().unwrap());
        let message = match action {
            "empty" => "No encrypted backup received",
            "held" => "Timed out waiting",
            "excess" => "Backup exceeds 1 MiB",
            _ => "cancelled",
        };
        assert!(output.contains(message), "{action}");
        assert_eq!(output.contains(RESTORE), action == "limit");
        assert!(!lab.paths.auth_file.exists());
    }
}

#[test]
fn backup_cli_redirected_import_requires_data_and_a_shared_prompt_terminal() {
    for piped in [false, true] {
        let lab = Lab::new();
        let mut command = export_command(
            lab.root.path(),
            &lab.paths.workspace_root,
            &["auth", "import"],
        );
        command.env("OPENCODE_RS_MODELS", &lab.catalog);
        let mut term = Pty::attach_input(command, piped, geometry(24, 100), piped);
        let held = term.child.stdin.take();
        let text = if piped {
            finish(term, 1)
        } else {
            finish_pipe(term, 1)
        };
        drop(held);
        assert!(text.contains("same interactive terminal"));
        assert!(!text.contains(RESTORE));
        assert!(!lab.paths.auth_file.exists());
    }
}

#[test]
fn backup_cli_redirected_regular_file_restores_without_modifying_the_source() {
    let origin = Lab::new();
    origin.seed();
    let file = origin.fixture();
    let bytes = fs::read(&file).unwrap();
    let source = File::open(&file).unwrap();
    let lab = Lab::new();
    let mut command = export_command(
        lab.root.path(),
        &lab.paths.workspace_root,
        &["auth", "import"],
    );
    command.env("OPENCODE_RS_MODELS", &lab.catalog);
    // SAFETY: reproduce shell input redirection after the PTY fixture sets
    // the standard handles. The owned file survives this async-safe dup2.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(source.as_raw_fd(), libc::STDIN_FILENO) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut term = Pty::attach(command, false);
    term.wait(RESTORE);
    assert!(!lab.paths.auth_file.exists());
    enter(&mut term);
    assert!(finish_pipe(term, 0).contains("Restored 2 profiles."));
    let saved = lab.store().load().unwrap();
    assert_eq!(saved.providers.len(), 1);
    assert_eq!(saved.providers["alpha"].active_profile(), "work");
    assert!(fs::read(file).unwrap() == bytes);
}

#[test]
fn backup_cli_mismatched_terminals_are_rejected_before_consuming_redirected_bytes() {
    use std::io::Seek;

    let lab = Lab::new();
    let command = |args: &[&str]| {
        let mut command = export_command(lab.root.path(), &lab.paths.workspace_root, args);
        command.env("OPENCODE_RS_MODELS", &lab.catalog);
        command
    };
    // Keep a second open terminal with no other reader after --help exits.
    let mut other = Pty::attach(command(&["auth", "import", "--help"]), false);
    wait_for_export_exit(&mut other, 0);
    let keyboard = other.slave.try_clone().unwrap();
    fs::write(lab.path(), b"synthetic-unread").unwrap();
    let source = File::open(lab.path()).unwrap();
    let mut observed = source.try_clone().unwrap();
    let mut command = command(&["auth", "import"]);
    // SAFETY: both owned descriptors remain open for these async-safe dup2
    // calls. The child gets stdin from the file and stdout on the other PTY.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(source.as_raw_fd(), libc::STDIN_FILENO) < 0
                || libc::dup2(keyboard.as_raw_fd(), libc::STDOUT_FILENO) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let error = finish_pipe(Pty::attach(command, false), 1);
    assert!(error.contains("same interactive terminal") && !error.contains(RESTORE));
    assert_eq!(observed.stream_position().unwrap(), 0);
    assert!(!lab.paths.auth_file.exists());
    assert_eq!(flags(&other.slave), other.initial);
}

#[test]
fn new_backup_checks_unicode_minimum_and_byte_ceiling_before_requesting_a_repeat() {
    let lab = Lab::new();
    lab.seed();
    let before = fs::read(&lab.paths.auth_file).unwrap();
    for invalid in [format!("  {} ", "🌔".repeat(11)), "🌔".repeat(1025)] {
        let mut term = lab.export("alpha");
        term.wait(BEGIN);
        term.send(invalid.as_bytes());
        term.send(b"\r");
        let text = finish(term, 1);
        assert!(text.contains("at least 12 characters and at most 4096 bytes"));
        assert!(!text.contains(AGAIN) && !text.contains(['🌔', '*', '\x1b']));
        assert!(!lab.path().exists());
        assert!(fs::read(&lab.paths.auth_file).unwrap() == before);
    }
    let valid = "🌔".repeat(1024);
    let mut term = lab.export("alpha");
    term.wait(BEGIN);
    term.send(valid.as_bytes());
    term.send(b"\r");
    term.wait(AGAIN);
    term.send(valid.as_bytes());
    term.send(b"\r");
    let text = finish(term, 0);
    assert!(text.contains("Encrypted backup saved"));
    assert!(!text.contains(['🌔', '*', '\x1b']));
    assert!(fs::read(&lab.paths.auth_file).unwrap() == before);
}

#[test]
fn backup_passphrase_cursor_edits_preserve_the_exact_original_value() {
    let lab = Lab::new();
    lab.seed();
    let mut term = lab.export("alpha");
    term.wait(BEGIN);
    term.send(b"discard\x15local-transfer\x01synthetic-\x05bad\x02\x02\x02\x0b\r");
    term.wait(AGAIN);
    enter(&mut term);
    let text = finish(term, 0);
    assert!(text.contains("Encrypted backup saved"));
    assert!(!text.contains(['*', '\x1b']));
    let target = Lab::new();
    let mut restore = target.import(&lab.path());
    restore.wait(RESTORE);
    restore.send("synthetic-local-transf🦀er\x1b[D\x1b[D\x7f\r".as_bytes());
    let text = finish(restore, 0);
    assert!(text.contains("Restored") && !text.contains(['🦀', '*', '\x1b']));
    assert!(target.store().load().unwrap().providers["alpha"].api_key == "synthetic-work");
}

#[test]
fn backup_export_keeps_the_reviewed_selection_during_passphrase_confirmation() {
    for change in [
        "switch",
        "inactive",
        "unrelated",
        "all-added",
        "all-removed",
    ] {
        let lab = Lab::new();
        lab.seed();
        let store = lab.store();
        if change == "all-added" {
            assert!(store.remove_api_key("beta").unwrap());
        }
        let mut term = if change.starts_with("all-") {
            lab.start(&["auth", "export", "--all", "-o"], &lab.path())
        } else {
            lab.export("alpha")
        };
        term.wait(BEGIN);
        enter(&mut term);
        term.wait(AGAIN);
        match change {
            "switch" => store.switch_profile("alpha", "home").unwrap(),
            "inactive" => {
                store
                    .save_profile("alpha", "home", "synthetic-new-home")
                    .unwrap();
                store.switch_profile("alpha", "work").unwrap();
            }
            "all-removed" => assert!(store.remove_api_key("beta").unwrap()),
            _ => store.save_api_key("beta", "synthetic-later").unwrap(),
        }
        let before = fs::read(&lab.paths.auth_file).unwrap();
        enter(&mut term);
        let allowed = change == "unrelated";
        let text = finish(term, i32::from(!allowed));
        assert_eq!(text.contains("Encrypted backup saved"), allowed);
        assert!(fs::read(&lab.paths.auth_file).unwrap() == before);
        if allowed {
            let target = Lab::new();
            let mut restore = target.import(&lab.path());
            restore.wait(RESTORE);
            enter(&mut restore);
            assert!(finish(restore, 0).contains("Restored 2 profiles"));
            let imported = target.store().load().unwrap();
            assert_eq!(imported.providers.len(), 1);
            assert_eq!(
                imported.providers["alpha"],
                store.load().unwrap().providers["alpha"]
            );
        } else {
            assert!(text.contains("changed"));
            assert!(!lab.path().exists());
        }
    }
}

#[test]
fn backup_file_and_stdin_restore_refuse_a_changed_second_provider_without_partial_writes() {
    let source = Lab::new();
    source.seed();
    let catalog = catalog_for(&source.paths).unwrap();
    let bytes = source
        .store()
        .encrypted_backup(&catalog, None, PASS)
        .unwrap();
    fs::write(source.path(), &bytes).unwrap();
    for piped in [false, true] {
        for change in ["added", "removed", "rotated"] {
            let target = Lab::new();
            let store = target.store();
            if change != "added" {
                store.save_api_key("beta", "synthetic-old").unwrap();
            }
            let mut term = if piped {
                let mut input = pipe_import(&target);
                input.child.stdin.take().unwrap().write_all(&bytes).unwrap();
                input
            } else {
                target.import(&source.path())
            };
            term.wait(RESTORE);
            if change == "removed" {
                assert!(store.remove_api_key("beta").unwrap());
            } else {
                store.save_api_key("beta", "synthetic-later").unwrap();
            }
            let before = fs::read(&target.paths.auth_file).ok();
            enter(&mut term);
            let text = if piped {
                finish_pipe(term, 1)
            } else {
                finish(term, 1)
            };
            assert!(text.contains("changed") && !text.contains("Restored"));
            assert!(fs::read(&target.paths.auth_file).ok() == before);
            assert!(!store.load().unwrap().providers.contains_key("alpha"));
            assert!(fs::read(source.path()).unwrap() == bytes);
        }
    }
}

#[test]
fn backup_import_preview_confirms_privately_and_keeps_existing_accounts_and_files_unchanged() {
    let source = Lab::new();
    source.seed();
    let path = source.fixture();
    let bytes = fs::read(&path).unwrap();
    let target = Lab::new();
    target
        .store()
        .save_profile("alpha", "work", "synthetic-mine")
        .unwrap();
    let before = fs::read(&target.paths.auth_file).unwrap();
    for attempt in ["preview", "cancel", "replace"] {
        let mut term = target.start(&["auth", "import", "--dry-run"], &path);
        term.wait(RESTORE);
        if attempt == "replace" {
            fs::rename(&path, source.root.path().join("former.bin")).unwrap();
            fs::write(&path, &bytes).unwrap();
        }
        if attempt == "cancel" {
            term.send(b"\x1b");
        } else {
            enter(&mut term);
        }
        let text = finish(term, if attempt == "preview" { 0 } else { 1 });
        match attempt {
            "preview" => assert!(text.contains(
                "Would add 1 saved profile and keep 1 matching profile. No profiles changed."
            )),
            "cancel" => assert!(text.contains("cancelled")),
            _ => assert!(text.contains("changed")),
        }
        assert!(!text.contains("Restored") && !text.contains("alpha") && !text.contains("work"));
        assert!(fs::read(&target.paths.auth_file).unwrap() == before);
        assert!(fs::read(&path).unwrap() == bytes);
    }
    let mut real = target.import(&path);
    real.wait(RESTORE);
    enter(&mut real);
    assert!(finish(real, 0).contains("Restored 1 profiles. Kept 1 existing profiles."));
}

#[test]
fn redirected_backup_preview_requires_the_private_keyboard_and_leaves_no_accounts() {
    let source = Lab::new();
    source.seed();
    let bytes = fs::read(source.fixture()).unwrap();
    let target = Lab::new();
    let mut cmd = export_command(
        target.root.path(),
        &target.paths.workspace_root,
        &["auth", "import", "--dry-run"],
    );
    cmd.env("OPENCODE_RS_MODELS", &target.catalog);
    let mut term = Pty::attach_input(cmd, false, geometry(24, 100), true);
    term.child.stdin.take().unwrap().write_all(&bytes).unwrap();
    term.wait(RESTORE);
    assert_eq!(flags(&term.slave) & libc::ECHO, 0);
    enter(&mut term);
    let text = finish_pipe(term, 0);
    assert!(text.contains("Would add 2 saved profiles and keep 0 matching profiles."));
    assert!(!target.paths.auth_file.exists());
}

const MIGRATION: &str = r#"[
  {"id":"cred_work","integrationID":"openai","active":true,"label":"synthetic-private","value":{"type":"key","key":"synthetic-key","metadata":{"org":"synthetic-private"}}},
  {"id":"cred_second","integrationID":"anthropic","active":true,"label":"synthetic-other","value":{"type":"key","key":"synthetic-other"}},
  {"id":"cred_third","integrationID":"openai","active":false,"label":"synthetic-test","value":{"type":"oauth","access":"synthetic-session","refresh":"synthetic-token"}}
]"#;

fn opencode_import(lab: &Lab, pipe: bool, preview: bool) -> Pty {
    let mut cmd = export_command(
        lab.root.path(),
        &lab.paths.workspace_root,
        &["auth", "import", "--opencode", "openai"],
    );
    if preview {
        cmd.arg("--dry-run");
    }
    if !pipe {
        cmd.arg(lab.path());
    }
    Pty::attach_input(cmd, false, geometry(24, 120), pipe)
}

fn written_import(lab: &Lab, pipe: bool, preview: bool) -> Pty {
    fs::write(lab.path(), MIGRATION).unwrap();
    let mut term = opencode_import(lab, pipe, preview);
    if pipe {
        term.child
            .stdin
            .take()
            .unwrap()
            .write_all(MIGRATION.as_bytes())
            .unwrap();
    }
    term
}

#[test]
fn opencode_file_and_stdin_review_require_an_independent_confirmation_before_saving() {
    for pipe in [false, true] {
        let lab = Lab::new();
        let preview = finish_pipe(written_import(&lab, pipe, true), 0);
        assert!(
            preview.contains("Would add 1 profile, keep 0 existing and ignore 2 other entries.")
        );
        assert!(preview.contains("No profiles changed."));
        assert!(!preview.contains("Save these API keys") && !preview.contains("cred_work"));
        assert!(!lab.paths.auth_file.exists());
        for input in [b"\r".as_slice(), b"\x1b[200~y\r\x1b[201~".as_slice()] {
            let mut declined = written_import(&lab, pipe, false);
            declined.wait("Choice: No");
            declined.send(input);
            assert!(finish_pipe(declined, 1).contains("Cancelled."));
            assert!(!lab.paths.auth_file.exists());
        }
        let mut approved = written_import(&lab, pipe, false);
        approved.wait("Choice: No");
        assert_ne!(flags(&approved.slave), approved.initial);
        assert!(!lab.paths.auth_file.exists());
        approved.send(b"y\r");
        let text = finish_pipe(approved, 0);
        assert!(
            text.contains("Imported 1 profile. Kept 0 existing profiles.")
                && text.contains("https://api.openai.com")
        );
        assert!(!text.contains("cred_work"));
        let auth = lab.store().load().unwrap();
        assert_eq!(auth.providers.len(), 1);
        assert!(auth.providers["openai"]
            .active_profile()
            .starts_with("opencode-"));
        assert!(auth.providers["openai"].api_key == "synthetic-key");
        let before = fs::read(&lab.paths.auth_file).unwrap();
        let repeated = finish_pipe(written_import(&lab, pipe, false), 0);
        assert!(repeated.contains("Would add 0 profiles, keep 1 existing"));
        assert!(!repeated.contains("Save these API keys"));
        assert!(fs::read(&lab.paths.auth_file).unwrap() == before);
    }
}

#[test]
fn opencode_profile_review_rechecks_the_source_store_and_route_after_confirmation() {
    for action in ["file", "replaced", "store", "route"] {
        let lab = Lab::new();
        let mut term = written_import(&lab, false, false);
        term.wait("Choice: No");
        match action {
            "file" => fs::write(
                lab.path(),
                MIGRATION.replace("synthetic-key", "synthetic-new"),
            )
            .unwrap(),
            "replaced" => {
                fs::rename(lab.path(), lab.root.path().join("previous.json")).unwrap();
                fs::write(lab.path(), MIGRATION).unwrap();
            }
            "store" => lab
                .store()
                .save_profile("openai", "mine", "synthetic-local")
                .unwrap(),
            _ => {
                let catalog = lab.paths.user_model_catalog();
                fs::create_dir_all(catalog.parent().unwrap()).unwrap();
                fs::write(catalog, CATALOG.replace("alpha", "openai")).unwrap();
            }
        }
        let before = fs::read(&lab.paths.auth_file).ok();
        term.send(b"y\r");
        let text = finish_pipe(term, 1);
        assert!(!text.contains("Imported ") && !text.contains("cred_work"));
        assert!(fs::read(&lab.paths.auth_file).ok() == before);
    }
}

#[test]
fn malformed_opencode_stdin_never_prompts_or_prints_an_input_fragment() {
    for source in [
        "[synthetic-invalid",
        r#"[{"value":"synthetic-raw"}]"#,
        "[]",
        "",
    ] {
        let lab = Lab::new();
        let mut term = opencode_import(&lab, true, false);
        term.child
            .stdin
            .take()
            .unwrap()
            .write_all(source.as_bytes())
            .unwrap();
        let text = finish_pipe(term, 1);
        assert!(text.contains("OpenCode export"));
        assert!(!text.contains("Choice:") && !text.contains(RESTORE));
        assert!(!lab.paths.auth_file.exists());
    }
}

fn stream_backup(lab: &Lab, scope: &str, capture: bool) -> Pty {
    let mut command = export_command(
        lab.root.path(),
        &lab.paths.workspace_root,
        &["auth", "export", scope, "--stdout"],
    );
    command.env("OPENCODE_RS_MODELS", &lab.catalog);
    Pty::attach(command, capture)
}

#[test]
fn encrypted_stdout_rejects_a_terminal_and_writes_nothing_on_cancellation_or_stale_review() {
    let lab = Lab::new();
    lab.seed();
    let mut direct = stream_backup(&lab, "--all", false);
    wait_for_export_exit(&mut direct, 1);
    let text = String::from_utf8(direct.bytes.clone()).unwrap();
    assert!(text.contains("Redirect stdout"));
    assert!(!text.contains(BEGIN));
    for stale in [false, true] {
        let mut term = stream_backup(&lab, "alpha", true);
        term.wait(BEGIN);
        enter(&mut term);
        term.wait(AGAIN);
        if stale {
            lab.store()
                .save_profile("alpha", "work", "synthetic-replacement")
                .unwrap();
            enter(&mut term);
        } else {
            term.send(b"\x1b");
        }
        let text = finish(term, 1);
        assert!(!text.contains("written to stdout"));
    }
    assert!(!lab.path().exists());
}

#[test]
fn encrypted_stdout_round_trips_one_or_all_providers_through_private_stdin_restore() {
    let source = Lab::new();
    source.seed();
    let before = source.store().load().unwrap();
    for scope in ["alpha", "--all"] {
        let mut out = stream_backup(&source, scope, true);
        out.wait(BEGIN);
        assert_eq!(flags(&out.slave) & libc::ECHO, 0);
        enter(&mut out);
        out.wait(AGAIN);
        assert_eq!(flags(&out.slave) & libc::ECHO, 0);
        enter(&mut out);
        let bytes = finish_export(&mut out, 0);
        let terminal = String::from_utf8(out.bytes.clone()).unwrap();
        assert!(terminal.contains("written to stdout"));
        assert!(!bytes.is_empty());
        let ciphertext = String::from_utf8_lossy(&bytes);
        for hidden in [KEY, PASS, "synthetic-", "127.0.0.1", "TEST_ACCOUNT_"] {
            assert!(!terminal.contains(hidden) && !ciphertext.contains(hidden));
        }
        for prompt in [BEGIN, AGAIN, "written to stdout"] {
            assert!(!ciphertext.contains(prompt));
        }
        assert!(!source.path().exists());
        let target = Lab::new();
        let mut input = pipe_import(&target);
        input.child.stdin.take().unwrap().write_all(&bytes).unwrap();
        input.wait(RESTORE);
        assert!(!target.paths.auth_file.exists());
        enter(&mut input);
        let message = finish_pipe(input, 0);
        assert!(message.contains("Restored"));
        let saved = target.store().load().unwrap();
        assert_eq!(saved.providers["alpha"], before.providers["alpha"]);
        if scope == "--all" {
            assert_eq!(saved, before);
        } else {
            assert_eq!(saved.providers.len(), 1);
        }
    }
    assert_eq!(source.store().load().unwrap(), before);
}
