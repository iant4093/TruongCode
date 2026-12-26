use super::*;
use opencode_integrations::env_secrets::EnvSecretStore;

const NAME: &str = "TEST_ACCOUNT_OFFLINE";

fn prompt(root: &Path, paths: &ConfigPaths, global: bool) -> Pty {
    let mut args = vec!["secrets", "set", NAME];
    let scope = if global {
        args.push("--global");
        "global"
    } else {
        "project"
    };
    let mut term = Pty::attach(export_command(root, &paths.workspace_root, &args), true);
    term.wait(&format!("Value for {NAME} ({scope} scope, input hidden): "));
    assert_eq!(flags(&term.slave) & (libc::ECHO | libc::ICANON), 0);
    term
}

fn finish_private(term: &mut Pty, expected: i32) -> String {
    let out = String::from_utf8(finish_export(term, expected)).unwrap();
    assert!(!out.contains("synthetic-"));
    assert!(!String::from_utf8_lossy(&term.bytes).contains("synthetic-"));
    out
}

#[test]
fn immediate_secret_entry_stays_private_and_cancelled_rotation_keeps_the_previous_value() {
    for global in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let mut term = prompt(root.path(), &paths, global);
        term.send(b"synthetic-prompt-value\r");
        let success = finish_private(&mut term, 0);
        assert!(success.contains(NAME));
        assert!(success.contains(if global {
            "Saved global"
        } else {
            "Saved project"
        }));
        let store = EnvSecretStore::from_paths(&paths);
        let resolved = store.resolve(&paths.workspace_root).unwrap();
        assert_eq!(
            resolved.get(NAME).map(String::as_str),
            Some("synthetic-prompt-value")
        );
        let before = fs::read(paths.secrets_file()).unwrap();
        let mut rotation = prompt(root.path(), &paths, global);
        rotation.send(b"synthetic-cancelled\x1b");
        assert!(finish_private(&mut rotation, 1).is_empty());
        assert_eq!(fs::read(paths.secrets_file()).unwrap(), before);
    }
}

#[test]
fn interrupted_first_secret_never_creates_a_store_or_echoes_partial_input() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let mut term = prompt(root.path(), &paths, false);
    term.send(b"synthetic-interrupt\x03");
    assert!(finish_private(&mut term, 1).is_empty());
    assert!(!paths.secrets_file().exists());
}

#[test]
fn terminated_secret_prompt_restores_terminal_and_discards_partial_value() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let mut command = export_command(
        root.path(),
        &paths.workspace_root,
        &["secrets", "set", NAME],
    );
    // SAFETY: reset SIGTERM only for this disposable child before exec.
    unsafe {
        command.pre_exec(|| {
            if libc::signal(libc::SIGTERM, libc::SIG_DFL) == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut term = Pty::attach(command, true);
    term.wait("project scope, input hidden): ");
    term.send(b"synthetic-incomplete");
    term.pump();
    signal_owned_terminal(&mut term, libc::SIGTERM);
    assert!(finish_private(&mut term, 128 + libc::SIGTERM).is_empty());
    assert!(!paths.secrets_file().exists());
}
