//! Exercise the actual short and long help for each chat entry point.

use std::path::Path;
use std::process::Command;

fn cli(root: &Path, command: &[&str], option: &str) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
        .current_dir(root)
        .env("HOME", root)
        .env("USERPROFILE", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("APPDATA", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("LOCALAPPDATA", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("NO_COLOR", "1")
        .env_remove("OPENCODE_RS_MODELS")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .args(command)
        .arg(option)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn chat_help_distinguishes_automatic_defaults_from_explicit_plan_and_saved_choices() {
    let root = tempfile::tempdir().unwrap();
    for command in [
        &[][..],
        &["tui"],
        &["mini"],
        &["run"],
        &["session", "new"],
        &["session", "create"],
    ] {
        let short = cli(root.path(), command, "-h");
        for label in [
            "--agent <NAME>",
            "--mode <MODE>",
            "read-only plan",
            "custom primary",
        ] {
            assert!(short.contains(label), "{command:?} {label}: {short}");
        }
        assert!(!short.contains("trusted global default_agent"));
        let help = cli(root.path(), command, "--help");
        let text = help.split_whitespace().collect::<Vec<_>>().join(" ");
        for rule in [
            "trusted global default_agent unless you pass --agent or --mode",
            "active global primary with no project override and no Allow or Ask rules",
            "plan default uses the built-in agent in read-only mode",
            "selects plan.md if present",
            "--agent build --mode plan",
            "--agent plan conflicts with --mode build",
        ] {
            assert!(text.contains(rule), "{command:?} {rule}: {help}");
        }
        assert!(!text.contains("default primary") && !text.contains("default for new sessions"));
        if command.first() == Some(&"session") {
            assert!(text.contains("omit --model or choose that same model"));
            assert!(text.contains("saves the mode and agent for a later run --session"));
        } else {
            assert!(text.contains("keeps the saved mode and agent unless overridden"));
            assert!(text.contains("Use --mode plan to keep the saved agent"));
            assert!(text.contains("configured model takes priority for its turns"));
            if command == ["run"] {
                assert!(text.contains(
                    "Worktrees skip default_agent and reject --agent plan and --mode plan"
                ));
            } else {
                assert!(text.contains("draft skips default_agent"));
            }
        }
    }
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn agent_inventory_separates_the_builtin_primary_from_the_default_child_role() {
    let root = tempfile::tempdir().unwrap();
    let text = cli(root.path(), &["agents"], "list");
    let json = cli(root.path(), &["agents", "list"], "--json");
    let inventory: serde_json::Value = serde_json::from_str(&json).unwrap();
    for (index, name, mode, detail) in [
        (
            0,
            "build",
            "primary",
            "Access depends on mode and permissions",
        ),
        (1, "explore", "subagent", "when no role is specified"),
    ] {
        let row = &inventory["agents"][index];
        assert_eq!(row["name"], name);
        assert_eq!(row["mode"], mode);
        assert_eq!(row["built_in"], true);
        assert!(row["description"].as_str().unwrap().contains(detail));
        assert!(text.contains(detail));
    }
    assert!(!text.contains("Default main chat agent"));
}
