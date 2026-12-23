//! A release description should work before setup, even in an invalid project.
use std::process::Command;

#[test]
fn highlights_only_uses_the_installed_release_without_creating_any_local_state() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("opencode.toml"), "malformed [").unwrap();
    let list = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .current_dir(root.path())
            .env("HOME", root.path())
            .env("USERPROFILE", root.path())
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("XDG_STATE_HOME", root.path().join("state"))
            .env("TRUONGCODE_CLI_HIGHLIGHTS", r#"["runtime impostor"]"#)
            .env("TRUONGCODE_CLI_VERSION", "runtime impostor")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(!text.contains("runtime impostor"));
        text
    };
    let details = list(&["highlights", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&details).unwrap();
    let version = json["version"].as_str().unwrap();
    assert_eq!(
        list(&["--version"]).trim(),
        format!("opencode-rs {version}")
    );
    let text = list(&["highlights"]);
    assert!(text.contains(&format!("TruongCode {version}")));
    let items = json["items"].as_array().unwrap();
    assert!(items.len() <= 60);
    if items.is_empty() {
        assert!(text.contains("No highlights"));
    }
    for item in items {
        assert!(text
            .lines()
            .any(|line| line == format!("- {}", item.as_str().unwrap())));
    }
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
}
