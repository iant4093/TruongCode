//! Pure selection against injected temporary roots. No SQLite connections.
use opencode_integrations::config::{ConfigError, ConfigPaths, HistoryProfile, APP_DIR};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;

fn roots(dir: &Path) -> ConfigPaths {
    ConfigPaths::from_roots(
        dir.join("cfg"),
        dir.join("local data"),
        dir.join("workspace"),
    )
    .with_auth_file(dir.join("custom-auth"))
    .with_model_catalog(dir.join("custom-catalog"))
}

fn choose(paths: &ConfigPaths, raw: impl AsRef<OsStr>) -> ConfigPaths {
    paths.clone().with_history_database(raw.as_ref()).unwrap()
}

fn rejected(paths: &ConfigPaths, raw: impl AsRef<OsStr>) {
    let error = paths
        .clone()
        .with_history_database(raw.as_ref())
        .unwrap_err();
    assert!(matches!(error, ConfigError::Environment(_)));
    let message = error.to_string();
    assert!(message.contains("OPENCODE_RS_DB") && message.contains("history/<name>.db"));
    assert!(!message.contains("do-not-print"));
    assert!(!format!("{error:?}").contains("do-not-print"));
}

#[test]
fn opt_in_changes_only_history_with_no_startup_or_approval_side_effects() {
    let root = tempfile::tempdir().unwrap();
    let paths = roots(root.path());
    let default = paths.data_dir.join("opencode.db");
    assert!(paths.history_profile.is_none());
    assert_eq!(paths.history_database_path(), default);
    assert_eq!(paths.approval_database_path(), default);
    let selected = choose(&paths, "./history//./2-day_review.db");
    assert_eq!(selected.approval_database_path(), default);
    assert_eq!(
        selected.history_profile.as_ref().map(HistoryProfile::name),
        Some("2-day_review")
    );
    let file = paths.data_dir.join("history/2-day_review.db");
    assert_eq!(selected.history_database_path(), file);
    assert_eq!(choose(&paths, &file), selected);
    assert_eq!(choose(&selected, &file), selected);
    assert_eq!(
        choose(&paths, paths.data_dir.join(".//history/./2-day_review.db")),
        selected
    );
    assert_eq!(
        ConfigPaths {
            history_profile: None,
            ..selected
        },
        paths
    );
    let injected = ConfigPaths::from_env_lookup(root.path(), |name| match name {
        "HOME" | "USERPROFILE" | "APPDATA" | "LOCALAPPDATA" | "XDG_DATA_HOME"
        | "XDG_CONFIG_HOME" => Some(root.path().into()),
        "OPENCODE_RS_DB" => panic!("environment activation is not a ConfigPaths default"),
        _ => None,
    })
    .unwrap();
    assert!(injected.history_profile.is_none());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn selectors_require_the_exact_portable_filename_under_the_trusted_root() {
    let root = tempfile::tempdir().unwrap();
    let paths = roots(root.path());
    for name in ["a", "0", "2026-12_31", "contact", "com10", &"z".repeat(48)] {
        let file = format!("history/{name}.db");
        let selected = choose(&paths, &file);
        assert_eq!(selected.history_database_path(), paths.data_dir.join(&file));
    }
    for raw in [
        "",
        ".",
        "..",
        ":memory:",
        "memory",
        "file:history/do-not-print.db",
        "file:///tmp/do-not-print.db?mode=ro",
        "opencode.db",
        "a.db",
        "history",
        "History/abc.db",
        "history/.db",
        "history/space name.db",
        "history/-name.db",
        "history/_name.db",
        "history/Name.db",
        "history/project.DB",
        "history/work.db/",
        "history/work.db/.",
        "history/work.db-journal",
        "history/a.db:stream",
        "history/a.db?mode=memory",
        "history/../history/work.db",
        "../history/work.db",
        "history/folder/work.db",
        "history/.work.db",
        "history/café.db",
        "history/user\u{202e}.db",
        "history/a\nb.db",
        "history/a\0b.db",
        "history/work.db ",
        "history/aux.db",
        "history/prn.db",
        "history/con.db",
        "history/nul.db",
        "history/lpt9.db",
        "history/com1.db",
        "history/lpt0.db",
        "history/com¹.db",
        "//server/share/history/work.db",
        r"\\host\share\history\work.db",
        r"\\?\C:\private\history\work.db",
        r"\\.\NUL",
        r"C:history\work.db",
        "history/./../do-not-print.db",
        &format!("history/{}.db", "a".repeat(49)),
    ] {
        rejected(&paths, raw);
    }
    rejected(&paths, root.path().join("history/work.db"));
    rejected(&paths, paths.data_dir.join("history/../history/work.db"));
    let mut replaced = choose(&paths, "history/work.db");
    let selected = replaced.history_database_path();
    replaced.data_dir = root.path().join("other").join(APP_DIR);
    rejected(&replaced, selected);
    for bad_data in [
        root.path().join("other"),
        root.path().join("OpenCode-Rs"),
        root.path().join("missing/../opencode-rs"),
        root.path().join("do-not-print\n/opencode-rs"),
        "relative/opencode-rs".into(),
    ] {
        replaced.data_dir = bad_data;
        rejected(&replaced, "history/work.db");
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn existing_entries_require_exact_types_and_spelling_without_touching_the_contents() {
    let root = tempfile::tempdir().unwrap();
    let paths = roots(root.path());
    let dir = paths.data_dir.join("history");
    let db = dir.join("work.db");
    let other_root = paths.data_dir.with_file_name("OpenCode-Rs");
    fs::create_dir_all(&other_root).unwrap();
    rejected(&paths, &db);
    fs::remove_dir(&other_root).unwrap();
    fs::create_dir_all(&paths.data_dir).unwrap();
    let selected = choose(&paths, &db);
    assert!(!dir.exists());
    let other_case = paths.data_dir.join("History");
    fs::create_dir(&other_case).unwrap();
    rejected(&selected, &db);
    fs::remove_dir(other_case).unwrap();
    fs::write(&dir, "wrong type").unwrap();
    rejected(&selected, &db);
    fs::remove_file(&dir).unwrap();
    fs::create_dir_all(&db).unwrap();
    rejected(&selected, &db);
    fs::remove_dir(&db).unwrap();
    let other_case = dir.join("WORK.DB");
    fs::write(&other_case, b"other").unwrap();
    rejected(&selected, &db);
    fs::remove_file(other_case).unwrap();
    let bytes = b"\0\xffsynthetic fixture only";
    fs::write(&db, bytes).unwrap();
    assert_eq!(choose(&selected, &db), selected);
    assert_eq!(fs::read(&db).unwrap(), bytes);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    assert!(!selected.approval_database_path().exists());
}

#[cfg(unix)]
#[test]
fn reject_non_utf8_and_linked_ancestors_even_before_the_target_exists() {
    use std::os::unix::{ffi::OsStrExt, fs::symlink};
    let root = tempfile::tempdir().unwrap();
    let paths = roots(root.path());
    rejected(&paths, OsStr::from_bytes(b"history/ab\xff.db"));
    let mut non_utf8 = paths.clone();
    non_utf8.data_dir = root.path().join(OsStr::from_bytes(b"ab\xff")).join(APP_DIR);
    rejected(&non_utf8, "history/work.db");
    let outside = root.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let selected = choose(&paths, "history/work.db");
    let file = selected.history_database_path();
    for ancestor in [
        paths.data_dir.parent().unwrap(),
        &paths.data_dir,
        file.parent().unwrap(),
        &file,
    ] {
        fs::create_dir_all(ancestor.parent().unwrap()).unwrap();
        symlink(&outside, ancestor).unwrap();
        rejected(&selected, &file);
        rejected(&selected, "history/work.db");
        fs::remove_file(ancestor).unwrap();
        symlink(outside.join("missing"), ancestor).unwrap();
        rejected(&selected, &file);
        fs::remove_file(ancestor).unwrap();
    }
    let other = outside.join("other");
    fs::write(&other, b"inert").unwrap();
    fs::hard_link(&other, &file).unwrap();
    rejected(&selected, &file);
    assert_eq!(fs::read(&other).unwrap(), b"inert");
}

#[cfg(target_os = "macos")]
#[test]
fn darwin_system_alias_and_its_direct_absolute_child_select_the_same_profile() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let paths = roots(root.path());
    let other = roots(&root.path().canonicalize().unwrap());
    let file = Path::new("history/review.db");
    fs::create_dir_all(paths.data_dir.join("history")).unwrap();
    assert_eq!(
        choose(&paths, file),
        choose(&paths, other.data_dir.join(file))
    );
    assert_eq!(
        choose(&other, file),
        choose(&other, paths.data_dir.join(file))
    );
}

#[cfg(windows)]
#[test]
fn accept_ordinary_drive_and_separator_forms_only() {
    let root = tempfile::tempdir().unwrap();
    let paths = roots(root.path());
    let selected = choose(&paths, r".\history\\.\work.db");
    assert_eq!(choose(&paths, "history/work.db"), selected);
    assert_eq!(choose(&paths, selected.history_database_path()), selected);
    for raw in [
        r"\\server\share\opencode-rs",
        r"\\?\C:\data\opencode-rs",
        r"\\.\C:\opencode-rs",
        r"C:\private.\opencode-rs",
        r"C:\AUX\opencode-rs",
        r"C:\path:stream\opencode-rs",
    ] {
        let paths = ConfigPaths {
            data_dir: raw.into(),
            ..paths.clone()
        };
        rejected(&paths, "history/work.db");
    }
}

#[test]
fn only_the_explicit_native_host_variable_selects_history_after_resolving_user_roots() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let resolve = |value: Option<&OsStr>| {
        ConfigPaths::from_host_env_lookup(root.join("project"), |name| match name {
            "HOME" | "USERPROFILE" => Some(root.into()),
            "XDG_DATA_HOME" | "LOCALAPPDATA" => Some(root.join("data").into_os_string()),
            "XDG_CONFIG_HOME" | "APPDATA" => Some(root.join("cfg").into_os_string()),
            "OPENCODE_DB" => panic!("never consult foreign database selectors"),
            "OPENCODE_RS_DB" => value.map(OsStr::to_owned),
            _ => None,
        })
    };
    let ordinary = resolve(None).unwrap();
    let work = resolve(Some(OsStr::new("history/./work.db"))).unwrap();
    assert_eq!(work.history_profile.as_ref().unwrap().name(), "work");
    assert_eq!(
        work.history_database_path(),
        ordinary.data_dir.join("history/work.db")
    );
    assert_eq!(
        work.approval_database_path(),
        ordinary.history_database_path()
    );
    assert!(ordinary.history_profile.is_none());
    assert_eq!(work.auth_file, ordinary.auth_file);
    assert_eq!(work.global_config, ordinary.global_config);
    for invalid in [
        "",
        "../do-not-print.db",
        "history/.db",
        ":memory:",
        "file:history/work.db",
    ] {
        assert!(resolve(Some(OsStr::new(invalid))).is_err());
    }
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn exact_named_selection_survives_first_publication_without_creating_or_reading_history() {
    let home = tempfile::tempdir().unwrap();
    let paths = roots(home.path());
    let profile = "history/alpha.db";
    let selected = choose(&paths, profile);
    let file = selected.history_database_path();
    let folder = file.parent().unwrap();
    for dir in [paths.data_dir.parent().unwrap(), &paths.data_dir, folder] {
        fs::create_dir(dir).unwrap();
        assert_eq!(choose(&paths, profile), selected);
        assert!(!file.exists());
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    }
    let pending = folder.join("pending");
    fs::write(&pending, b"opaque marker").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&pending, fs::Permissions::from_mode(0o000)).unwrap();
    }
    fs::rename(&pending, &file).unwrap();
    assert_eq!(choose(&paths, profile), selected);
    assert_eq!(choose(&paths, &file), selected);
    assert!(!selected.approval_database_path().exists());
    assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert_eq!(fs::read(&file).unwrap(), b"opaque marker");
}
