//! Shell completion should work before setup and must not read project data.
use std::process::Command;

fn invoke(args: &[&str]) -> String {
    let env = tempfile::tempdir().unwrap();
    let config = env.path().join("config");
    std::fs::write(env.path().join("opencode.toml"), "malformed [").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
        .current_dir(env.path())
        .args(args)
        .env("HOME", env.path())
        .env("USERPROFILE", env.path())
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_DATA_HOME", env.path().join("data"))
        .env("XDG_STATE_HOME", env.path().join("state"))
        .env("ANTHROPIC_API_KEY", "private-completion-sentinel")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    assert!(
        !config.exists() && !env.path().join("data").exists() && !env.path().join("state").exists()
    );
    let script = String::from_utf8(out.stdout).unwrap();
    assert!(!script.contains("private-completion-sentinel"));
    script
}

#[test]
fn shell_scripts_cover_nested_commands_and_visible_flags_without_setup() {
    for (name, register) in [
        ("powershell", "Register-ArgumentCompleter"),
        ("pwsh", "Register-ArgumentCompleter"),
        ("bash", "complete -o default"),
        ("zsh", "compdef _opencode_rs"),
        ("fish", "complete -c opencode-rs"),
        ("sh", "opencode_rs_complete()"),
    ] {
        let script = invoke(&["--completions", name]);
        for expected in [
            register,
            "/mcp/add/",
            "--header",
            "/session/list/",
            "--max-count",
            "--no-replay",
            "--from-opencode",
            "--auto",
        ] {
            assert!(script.contains(expected), "{name} lacks {expected}");
        }
    }
    assert_eq!(
        invoke(&["stats", "--completions", "bash"]),
        invoke(&["--completions", "bash"])
    );
}

#[test]
fn version_is_available_on_root_and_nested_commands() {
    for invocation in [
        vec!["-v"],
        vec!["run", "--version"],
        vec!["auth", "list", "-v"],
    ] {
        assert!(invoke(&invocation)
            .trim_end()
            .ends_with(opencode_tui::cli::CLI_VERSION));
    }
}

#[cfg(unix)]
#[test]
fn bash_and_posix_helpers_complete_the_selected_command_only() {
    for (name, shell, query) in [
        (
            "bash",
            "bash",
            r#"COMP_WORDS=(opencode-rs session list --ma)
COMP_CWORD=3
_opencode_rs
printf '%s\n' "${COMPREPLY[@]}""#,
        ),
        ("sh", "sh", "opencode_rs_complete session list"),
    ] {
        let script = invoke(&["--completions", name]);
        let result = Command::new(shell)
            .args(["-c", &format!("{script}\n{query}")])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let output = String::from_utf8(result.stdout).unwrap();
        assert!(output.lines().any(|line| line == "--max-count"));
        assert!(!output.contains("--model") && !output.contains("--header"));
        if name == "bash" {
            assert_eq!(output.trim(), "--max-count");
        }
    }
}
