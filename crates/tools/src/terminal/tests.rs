use super::*;

fn feed(sink: Arc<dyn TerminalEventSink>, data: Vec<u8>, closed: bool) {
    let manager = TerminalManager::new(sink);
    let mut reader = Reader::Blocking(Box::new(std::io::Cursor::new(data)));
    drain_output(
        &manager.shared,
        "owner",
        &mut reader,
        &AtomicBool::new(closed),
    );
}

#[test]
fn native_sink_keeps_bounded_binary_chunks_without_encoding_or_decoding() {
    #[derive(Default)]
    struct Raw(Mutex<Vec<Vec<u8>>>);
    impl TerminalEventSink for Raw {
        fn output(&self, _: &TerminalOutputEvent) {
            panic!("unexpected encoded fallback");
        }
        fn bytes(&self, id: &str, bytes: &[u8]) {
            assert_eq!(id, "owner");
            assert!(bytes.len() <= READ_CHUNK_BYTES);
            self.0.lock().unwrap().push(bytes.to_vec());
        }
        fn exit(&self, _: &TerminalExitEvent) {}
    }

    let sink = Arc::new(Raw::default());
    let mut payload = vec![0xff; READ_CHUNK_BYTES - 1];
    payload.extend_from_slice("🌊\0".as_bytes());
    feed(sink.clone(), payload.clone(), false);
    feed(sink.clone(), b"discard after close".to_vec(), true);
    let chunks = sink.0.lock().unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks.concat(), payload);
}

#[test]
fn default_sink_delivers_the_original_base64_envelope() {
    struct Encoded(mpsc::Sender<TerminalOutputEvent>);
    impl TerminalEventSink for Encoded {
        fn output(&self, event: &TerminalOutputEvent) {
            self.0.send(event.clone()).unwrap();
        }
        fn exit(&self, _: &TerminalExitEvent) {}
    }
    let (tx, rx) = mpsc::channel();
    feed(Arc::new(Encoded(tx)), vec![0, 255, 128, 0x0d], false);
    let event = rx.recv().unwrap();
    assert_eq!(event.id, "owner");
    assert_eq!(event.data_base64, "AP+ADQ==");
    assert!(rx.try_recv().is_err());
}

#[test]
#[cfg(unix)]
fn an_explicit_relative_login_shell_does_not_select_a_different_interpreter() {
    let env = ShellEnvironment::new(Some("./unknown-login-shell"), None);
    assert!(resolve_shell_choice(None, None, &env).is_err());
    assert!(resolve_shell_choice(Some("default"), None, &env).is_err());
    let choices = discover_terminal_shells(&env);
    assert!(!choices[0].available);
    assert!(choices[0].path.is_none());
}

#[cfg(windows)]
#[test]
fn discovery_skips_extensionless_files_and_spoofed_store_aliases() {
    let tmp = tempfile::tempdir().unwrap();
    let spoofed = tmp.path().join(r"Microsoft\WindowsApps");
    let installed = tmp.path().join("local");
    std::fs::create_dir_all(&spoofed).unwrap();
    std::fs::create_dir(&installed).unwrap();
    std::fs::write(spoofed.join("pwsh.exe"), b"ordinary file").unwrap();
    std::fs::write(installed.join("pwsh"), b"shadow").unwrap();
    let search = std::env::join_paths([&spoofed, &installed]).unwrap();
    assert!(find_shell_program("pwsh", Some(&search)).is_none());
    std::fs::write(installed.join("pwsh.exe"), b"candidate").unwrap();
    assert_eq!(
        find_shell_program("pwsh", Some(&search)),
        Some(installed.join("pwsh.exe"))
    );
}

struct Quiet;
impl TerminalEventSink for Quiet {
    fn output(&self, _: &TerminalOutputEvent) {}
    fn exit(&self, _: &TerminalExitEvent) {}
}

fn fixture() -> (tempfile::TempDir, TerminalManager, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("workspace");
    let cwd = root.join("chat folder");
    std::fs::create_dir_all(&cwd).unwrap();
    #[cfg(unix)]
    let shell = ShellLaunch::new("/bin/sh", &[], "sh");
    #[cfg(windows)]
    let shell = curated_shell_launch("cmd", &ShellEnvironment::from_process()).unwrap();
    let manager = TerminalManager::new_with_options(
        Arc::new(Quiet),
        TerminalOptions {
            shell: Some(shell),
            ..Default::default()
        },
    );
    (tmp, manager, root, cwd)
}

#[test]
fn reviewed_launch_rejects_foreign_directories_and_workspace_shells_before_allocation() {
    fn shareable<T: Send + Sync>() {}
    shareable::<ReviewedLaunch>();
    let (tmp, manager, root, cwd) = fixture();
    assert!(manager
        .prepare_reviewed(Path::new("."), &cwd, None)
        .is_err());
    assert!(manager
        .prepare_reviewed(&root, Path::new("chat folder"), None)
        .is_err());
    assert!(manager.prepare_reviewed(&root, tmp.path(), None).is_err());
    // Windows canonicalization returns a verbatim prefix. PathBuf::join
    // removes parent segments there, turning this into the *valid* cwd.
    // Preserve the actual spelling submitted for review on both platforms.
    let mut traversal = cwd.clone().into_os_string();
    let sep = std::path::MAIN_SEPARATOR;
    traversal.push(format!("{sep}..{sep}chat folder"));
    let traversal = Path::new(&traversal);
    assert!(traversal
        .components()
        .any(|c| c == std::path::Component::ParentDir));
    assert!(manager.prepare_reviewed(&root, traversal, None).is_err());
    assert!(manager
        .prepare_reviewed(&root, &cwd, Some("sh -c command"))
        .is_err());
    let local = root.join("shell.exe");
    std::fs::write(&local, b"fixture").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&local, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    for program in [&local, Path::new("shell.exe")] {
        assert!(ReviewedLaunch::new(&root, &cwd, ShellLaunch::new(program, &[], "test")).is_err());
    }
    assert!(manager.list().is_empty());
}

#[test]
fn reviewed_launch_checks_before_spawn_and_notifies_exactly_once_before_attach() {
    use std::cell::Cell;
    let (_tmp, manager, root, cwd) = fixture();
    let review = manager.prepare_reviewed(&root, &cwd, None).unwrap();
    assert_eq!(review.cwd(), cwd);
    assert!(review.program().is_absolute() && !review.shell().is_empty());
    assert!(review.current());
    let stage = Cell::new(0);
    let owner = Uuid::new_v4().to_string();
    assert!(manager
        .open_reviewed(
            &review,
            80,
            24,
            "",
            || panic!("missing owner"),
            || panic!("unauthorized launch")
        )
        .is_err());
    assert!(manager
        .open_reviewed(
            &review,
            80,
            24,
            &owner,
            || {
                stage.set(1);
                false
            },
            || panic!("denied launch")
        )
        .is_err());
    assert!(manager.list().is_empty());
    assert_eq!(stage.get(), 1);
    let info = manager
        .open_reviewed(
            &review,
            80,
            24,
            &owner,
            || {
                stage.set(2);
                true
            },
            || {
                assert_eq!(stage.replace(3), 2);
            },
        )
        .unwrap();
    assert_eq!(stage.get(), 3);
    assert!(manager.write(&info.id, "unreviewed").is_err());
    assert!(manager.attach(&info.id, "different review").is_err());
    manager.attach(&info.id, &owner).unwrap();
    assert!(manager.attach(&info.id, &owner).is_err());
    manager.write(&info.id, "exit 0\r").unwrap();
    assert!(manager.wait_until_idle(Duration::from_secs(10)));
    assert_eq!(stage.get(), 3);
}

#[cfg(unix)]
#[test]
fn reviewed_launch_rejects_linked_workspace_shells_and_same_path_executable_replacement() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let (_tmp, manager, root, cwd) = fixture();
    let outside = root.parent().unwrap();
    let external = outside.join("local-shell");
    let file = |path: &Path| {
        std::fs::write(path, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let review =
        |path: &Path| ReviewedLaunch::new(&root, &cwd, ShellLaunch::new(path, &[], "fixture"));
    file(&external);
    let local = root.join("shell");
    file(&local);
    let link = outside.join("outside-alias");
    symlink(&local, &link).unwrap();
    assert!(review(&link).is_err());
    symlink(&external, root.join("inside-alias")).unwrap();
    assert!(review(&root.join("inside-alias")).is_err());
    symlink(&root, outside.join("mapped")).unwrap();
    assert!(review(&outside.join("mapped/inside-alias")).is_err());
    let checked = review(&external).unwrap();
    assert!(checked.current());
    let result = manager.open_reviewed(
        &checked,
        90,
        10,
        "one",
        || {
            std::fs::rename(&external, outside.join("original")).unwrap();
            file(&external);
            true
        },
        || panic!("executable changed"),
    );
    assert!(result.is_err() && !checked.current());
    assert!(manager.list().is_empty());
}

#[cfg(unix)]
#[test]
fn same_name_directory_replacement_revokes_spawn_and_deferred_attach() {
    for pending in [false, true] {
        let (_tmp, manager, root, cwd) = fixture();
        let review = manager.prepare_reviewed(&root, &cwd, None).unwrap();
        let replaced = || {
            std::fs::rename(&cwd, root.join("old")).unwrap();
            std::fs::create_dir(&cwd).unwrap();
        };
        if pending {
            let info = manager
                .open_reviewed(&review, 80, 24, "private", || true, || {})
                .unwrap();
            replaced();
            assert!(manager.attach(&info.id, "private").is_err());
            assert!(manager.write(&info.id, "exit\r").is_err());
            assert!(manager.close(&info.id));
            assert!(manager.wait_until_idle(Duration::from_secs(10)));
        } else {
            assert!(manager
                .open_reviewed(
                    &review,
                    80,
                    24,
                    "private",
                    || {
                        replaced();
                        true
                    },
                    || panic!("directory changed")
                )
                .is_err());
        }
        assert!(!review.current());
        assert!(manager.list().is_empty());
    }
}

#[cfg(windows)]
#[test]
fn git_bash_uses_only_an_installed_console_shell_and_keeps_the_reviewed_folder() {
    let temp = tempfile::tempdir().unwrap();
    for executable in ["bash.exe", "gitbash.exe", "git-bash.exe"] {
        std::fs::write(temp.path().join(executable), b"untrusted").unwrap();
    }
    let env = ShellEnvironment::new(None, temp.path().to_str());
    let known = crate::bash::installed_git_bash();
    assert_eq!(find_shell_program("gitbash", env.path.as_deref()), known);
    let row = discover_terminal_shells(&env)
        .into_iter()
        .find(|item| item.id == "gitbash")
        .unwrap();
    assert_eq!(row.label, "Git Bash");
    assert_eq!(row.available, known.is_some());
    let choice = resolve_shell_choice(Some("gitbash"), None, &env);
    if let Some(path) = known {
        assert!(path.ends_with(r"Git\bin\bash.exe"));
        assert!(!path.starts_with(temp.path()));
        let shell = choice.unwrap();
        assert_eq!(shell.program, path);
        assert_eq!(shell.args, ["--login", "-i"]);
        let cmd = build_shell_command(&shell, temp.path());
        assert_eq!(
            cmd.get_cwd().map(OsString::as_os_str),
            Some(temp.path().as_os_str())
        );
        assert_eq!(cmd.get_env("CHERE_INVOKING"), Some(OsStr::new("1")));
    } else {
        assert_eq!(choice.unwrap_err(), unavailable_shell_error("gitbash"));
    }
    for id in ["bash", "git-bash", "gitbash.exe", "gitbash -i"] {
        assert_eq!(
            resolve_shell_choice(Some(id), None, &env).unwrap_err(),
            invalid_shell_error()
        );
    }
}

#[cfg(unix)]
#[test]
fn windows_git_shell_choice_cannot_resolve_to_a_path_entry_on_unix() {
    let temp = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("/bin/sh", temp.path().join("gitbash")).unwrap();
    let env = ShellEnvironment::new(None, temp.path().to_str());
    assert_eq!(find_shell_program("gitbash", env.path.as_deref()), None);
    assert_eq!(
        resolve_shell_choice(Some("gitbash"), None, &env).unwrap_err(),
        invalid_shell_error()
    );
}

#[test]
fn wsl_arguments_preserve_the_entire_native_directory_as_one_value() {
    for cwd in [
        r"C:\",
        r"C:\work\A & B (live)\project's folder",
        r"D:\Dev\日本語\%name%",
    ] {
        let launch = ShellLaunch::new("wsl.exe", &["--cd"], "wsl");
        let command = build_shell_command(&launch, Path::new(cwd));
        assert_eq!(command.get_argv(), &["wsl.exe", "--cd", cwd]);
        assert_eq!(
            command.get_cwd().map(OsString::as_os_str),
            Some(OsStr::new(cwd))
        );
    }
}

#[test]
fn wsl_discovery_ignores_path_entries_and_does_not_change_the_default() {
    let temp = tempfile::tempdir().unwrap();
    for filename in ["wsl", "wsl.exe"] {
        let path = temp.path().join(filename);
        std::fs::write(&path, b"untrusted").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let env = ShellEnvironment::new(None, temp.path().to_str());
    assert_ne!(
        resolve_shell_choice(Some("default"), None, &env)
            .unwrap()
            .name,
        "wsl"
    );
    let chosen = resolve_shell_choice(Some("wsl"), None, &env);
    let row = discover_terminal_shells(&env)
        .into_iter()
        .find(|item| item.id == "wsl");
    #[cfg(windows)]
    {
        let expected = crate::bash::installed_wsl_launcher();
        assert_eq!(row.unwrap().available, expected.is_some());
        if let Some(path) = expected {
            assert!(!path.starts_with(temp.path()));
            let chosen = chosen.unwrap();
            assert_eq!(chosen.program, path);
            assert_eq!(chosen.args, ["--cd"]);
        } else {
            assert_eq!(chosen.unwrap_err(), unavailable_shell_error("wsl"));
        }
    }
    #[cfg(unix)]
    {
        assert!(row.is_none());
        assert_eq!(chosen.unwrap_err(), invalid_shell_error());
    }
    for bad in [
        "wsl.exe",
        "wsl --install",
        "wsl -d distro",
        "wsl --user name",
    ] {
        assert_eq!(
            resolve_shell_choice(Some(bad), None, &env).unwrap_err(),
            invalid_shell_error()
        );
    }
}
