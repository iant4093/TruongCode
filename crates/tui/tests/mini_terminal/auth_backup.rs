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
    let mut unknown = lab.export("unknown");
    unknown.wait(BEGIN);
    enter(&mut unknown);
    unknown.wait(AGAIN);
    enter(&mut unknown);
    assert!(finish(unknown, 1).contains("No saved profiles for that selection"));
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
