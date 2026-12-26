use super::*;
use clap::Parser;
use std::io::Write;

fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    let mut words: Vec<_> = args.iter().map(OsString::from).collect();
    position_level(&mut words);
    Cli::try_parse_from(words)
}

#[test]
fn log_levels_are_global_without_changing_the_implicit_directory_or_child_arguments() {
    for (name, expected) in [
        ("all", LogLevel::Trace),
        ("TRACE", LogLevel::Trace),
        ("debug", LogLevel::Debug),
        ("Info", LogLevel::Info),
        ("warn", LogLevel::Warn),
        ("WARNING", LogLevel::Warn),
        ("error", LogLevel::Error),
        ("fatal", LogLevel::Error),
        ("none", LogLevel::None),
        ("off", LogLevel::None),
    ] {
        for args in [
            &["tc", "--log-level", name, "debug", "paths", "db"][..],
            &["tc", "debug", "--log-level", name, "paths", "db"],
            &["tc", "debug", "paths", "db", "--log-level", name],
        ] {
            let parsed = parse(args).unwrap();
            assert_eq!(parsed.log_level, Some(expected));
            assert!(matches!(
                parsed.command,
                Some(crate::cli::Command::Debug(_))
            ));
        }
    }
    let parsed = parse(&[
        "tc",
        "--log-level=debug",
        "run",
        "--",
        "--log-level",
        "none",
    ])
    .unwrap();
    let Some(crate::cli::Command::Run(run)) = parsed.command else {
        panic!("expected run")
    };
    assert_eq!(run.prompt, ["--log-level", "none"]);
    assert_eq!(parsed.log_level, Some(LogLevel::Debug));
    assert!(parse(&["tc", "--log-level", "trace", "--", "run", "hello"]).is_err());
    assert!(parse(&["tc", "--log-level", "opencode_tui=trace", "run", "hi"]).is_err());
    let bare = parse(&["tc", "--log-level=info", "."]).unwrap();
    assert!(bare.command.is_none());
    assert!(bare.interactive.directory.is_some());
}

#[test]
fn user_directives_never_reenable_editor_frames_or_transport_dumps() {
    for target in ["tungstenite::protocol", "tokio_tungstenite::compat"] {
        assert!(!permitted(target, true));
        assert!(!permitted(target, false));
    }
    assert!(!permitted("hyper::client", true));
    assert!(!permitted("opencode_tui_extra::foreign", true));
    assert!(permitted("opencode_tui::cli::logging", true));
    assert!(permitted("opencode_integrations::mcp", true));
}

#[test]
fn append_only_private_files_ignore_wrong_types_and_multiple_links() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().join("state");
    let log = base.join("opencode-rs/debug.log");
    open_log(&base).unwrap().write_all(b"first\n").unwrap();
    open_log(&base).unwrap().write_all(b"next\n").unwrap();
    assert_eq!(fs::read_to_string(&log).unwrap(), "first\nnext\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&log).unwrap().permissions().mode() & 0o077, 0);
    }
    let other = temp.path().join("other");
    fs::hard_link(&log, &other).unwrap();
    assert!(open_log(&base).is_none());
    fs::remove_file(&log).unwrap();
    fs::create_dir(&log).unwrap();
    assert!(open_log(&base).is_none());
    assert_eq!(fs::read_to_string(other).unwrap(), "first\nnext\n");
}

#[test]
#[cfg(unix)]
fn linked_profile_or_log_is_skipped_before_writing() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    fs::create_dir(&real).unwrap();
    let linked = temp.path().join("link");
    symlink(&real, &linked).unwrap();
    assert!(open_log(&linked.join("missing")).is_none());
    assert!(!real.join("missing").exists());
    let dir = real.join("opencode-rs");
    fs::create_dir(&dir).unwrap();
    let other = temp.path().join("other");
    symlink(&other, dir.join("debug.log")).unwrap();
    assert!(open_log(&real).is_none());
    assert!(!other.exists());
}
