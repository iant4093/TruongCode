//! Shell completion should work before setup and must not read project data.
use std::process::Command;

fn invoke(args: &[&str]) -> String {
    let env = tempfile::tempdir().unwrap();
    let config = env.path().join("config");
    std::fs::write(env.path().join("opencode.toml"), "malformed [").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
        .current_dir(env.path())
        .args(args)
        .env_clear()
        .env("APPDATA", &config)
        .env("LOCALAPPDATA", env.path().join("data"))
        .env("OPENCODE_RS_MODELS", env.path().join("missing.toml"))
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
        let separator = match name {
            "powershell" | "pwsh" => "if ($word -eq '--') { return }",
            "bash" | "zsh" => "[[ $word == -- ]]",
            "fish" => r#"test "$word" = --; and return 0"#,
            "sh" => r#"[ "$word" = -- ]"#,
            _ => unreachable!(),
        };
        for expected in [
            register,
            separator,
            "/auth/import/",
            "/mcp/add/",
            "--header",
            "/mcp/skills/",
            "/session/list/",
            "/session/create/",
            "/session/new/",
            "/session/rename/",
            "--max-count",
            "--no-replay",
            "--resume-hint",
            "--from-opencode",
            "--auto",
            "--no-session-persistence",
            "--wait-for-jobs",
            "--steps",
            "--log-level=",
            "--log-level=debug",
            "--source=committed",
        ] {
            assert!(script.contains(expected), "{name} lacks {expected}");
        }
        for (scope, flags) in [
            ("/mcp/add/", &["--skills"][..]),
            ("/mcp/list/", &["--json", "--short", "--progress"][..]),
            (
                "/review/",
                &["--source", "--base", "--ignore-whitespace"][..],
            ),
            ("/auth/login/", &["--answer", "--profile", "--method"][..]),
            ("/login/", &["--answer", "--profile", "--method"][..]),
            ("/sessions/", &["--search-offset", "--match-offset"][..]),
            ("/session/list/", &["--search-offset", "--match-offset"][..]),
            (
                "/session/import/",
                &["--format", "--skip-existing", "--from-opencode"][..],
            ),
            ("/session/rename/", &["--title", "--json"][..]),
            ("/mcp/skills/", &["--uri", "--file", "--json"][..]),
        ] {
            let section = &script[script.find(scope).unwrap()..];
            for flag in flags {
                assert!(
                    section.lines().take(2).any(|line| line.contains(flag)),
                    "{name} lacks {flag} under {scope}"
                );
            }
        }
        let alias = script.find("/session/create/").unwrap();
        assert!(
            script[alias..]
                .lines()
                .take(2)
                .any(|line| line.contains("--title")),
            "{name}"
        );
        for hidden in [
            "-v",
            "--dangerously-skip-permissions",
            "--yolo",
            "--monochrome",
            "--log-level=all",
            "--log-level=fatal",
            "--log-level=warning",
            "--log-level=off",
        ] {
            assert!(
                !script
                    .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '=' | '_'))
                    .any(|word| word == hidden),
                "{name} exposed {hidden}"
            );
        }
    }
    assert_eq!(
        invoke(&["stats", "--completions", "bash"]),
        invoke(&["--completions", "bash"])
    );
}

#[cfg(unix)]
fn shell_lines(shell: &str, args: &[&str], script: &str, cases: &str) -> Vec<String> {
    let folder = tempfile::tempdir().unwrap();
    let output = Command::new(shell)
        .args(args)
        .arg(format!("{script}\n{cases}"))
        .current_dir(folder.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", folder.path())
        .env("ZDOTDIR", folder.path())
        .env("XDG_CONFIG_HOME", folder.path())
        .env("XDG_DATA_HOME", folder.path())
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{shell}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[cfg(unix)]
#[test]
fn committed_separators_stop_bash_even_after_options_and_levels_do_not_change_scope() {
    let script = invoke(&["--completions", "bash"]);
    let output = shell_lines(
        "bash",
        &["--noprofile", "--norc", "-c"],
        &script,
        r#"
probe() {
  COMP_WORDS=(opencode-rs "$@")
  COMP_CWORD=$((${#COMP_WORDS[@]} - 1))
  COMPREPLY=(stale)
  _opencode_rs
  printf '[%s]\n' "${COMPREPLY[*]}"
}
probe session cr
probe session create --tit
probe --log-level info session create --tit
probe --log-level=info session list --max-c
probe session --log-level = info create --tit
probe session --log-level=warn list --max-c
probe session create --title text --mo
probe run --json -- ''
probe session create --title text -- --tit
probe --log-level -- ''
probe session create --log-level de
probe --log-level=de
probe session --log-level = de
probe run --json --log-level trace --j
probe run -- >/dev/null
[[ " ${COMPREPLY[*]} " == *' --json '* ]] && printf '[still completing]\n'
"#,
    );
    assert_eq!(
        output,
        [
            "[create]",
            "[--title]",
            "[--title]",
            "[--max-count]",
            "[--title]",
            "[--max-count]",
            "[--model --mode]",
            "[]",
            "[]",
            "[]",
            "[debug]",
            "[--log-level=debug]",
            "[debug]",
            "[--json]",
            "[still completing]",
        ]
    );
}

#[cfg(unix)]
#[test]
fn zsh_passes_the_right_candidates_to_compadd_without_falling_back_after_separator() {
    if !std::path::Path::new("/bin/zsh").is_file() {
        return;
    }
    let script = invoke(&["--completions", "zsh"]);
    let output = shell_lines(
        "/bin/zsh",
        &["-f", "-c"],
        &format!("compdef() {{ :; }}\n{script}"),
        r#"
compadd() {
  shift
  local item
  for item in "$@"; do
    [[ $item == "${words[CURRENT]}"* ]] && printf '<%s>' "$item"
  done
  return 0
}
_files() { printf '<fallback>'; }
probe() {
  local -a words=(opencode-rs "$@")
  local -i CURRENT=$#words
  printf '['
  _opencode_rs
  printf ']\n'
}
probe session cr
probe session create --tit
probe --log-level debug session create --tit
probe session --log-level=warn list --max-c
probe session create --title text --mo
probe run --json -- ''
probe --log-level -- session
probe session --log-level de
probe --log-level=de
"#,
    );
    assert_eq!(
        output,
        [
            "[<create>]",
            "[<--title>]",
            "[<--title>]",
            "[<--max-count>]",
            "[<--model><--mode>]",
            "[]",
            "[]",
            "[<debug>]",
            "[<--log-level=debug>]",
        ]
    );
}

#[cfg(unix)]
#[test]
fn posix_helpers_follow_global_levels_visible_aliases_and_the_literal_separator() {
    let script = invoke(&["--completions", "sh"]);
    for shell in ["/bin/sh", "/bin/dash", "/bin/ksh"] {
        if shell != "/bin/sh" && !std::path::Path::new(shell).is_file() {
            continue;
        }
        let result = shell_lines(
            shell,
            &["-c"],
            &script,
            r#"
probe() {
  printf '[%s]\n' "$(opencode_rs_complete "$@" | tr '\n' ' ')"
}
probe session
probe session new
probe session create
probe --log-level info session create
probe session --log-level=warn create --title text
probe session --log-level error list
probe run --json --
probe --log-level -- session create
probe session create --title text -- literal --log-level info
probe session --log-level
word=--log-level=
probe
probe --log-level=
"#,
        );
        assert_eq!(result.len(), 12, "{shell}: {result:?}");
        assert!(
            result[0].contains("create") && result[0].contains("new"),
            "{shell}"
        );
        assert!(result[1].contains("--title") && !result[1].contains("--max-count"));
        assert!(result[1].contains("--name"), "{shell}");
        for row in &result[2..5] {
            assert_eq!(row, &result[1], "{shell}");
        }
        assert!(result[5].contains("--max-count") && !result[5].contains("--title"));
        assert_eq!(&result[6..9], ["[]", "[]", "[]"], "{shell}");
        assert_eq!(result[9], "[trace debug info warn error none ]", "{shell}");
        assert!(result[10].contains("session") && !result[10].contains("--log-level=debug"));
        assert!(result[11].contains("--log-level=debug") && !result[11].contains("session"));
    }
}

#[cfg(windows)]
#[test]
fn powershell_completes_native_asts_without_evaluating_the_command_line() {
    let Some(program_files) = std::env::var_os("ProgramFiles") else {
        return;
    };
    let shell = std::path::PathBuf::from(program_files).join(r"PowerShell\7\pwsh.exe");
    if !shell.is_file() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let register = r#"
$ErrorActionPreference = 'Stop'
function Register-ArgumentCompleter {
    param([switch]$Native, $CommandName, [scriptblock]$ScriptBlock)
    $script:hook = $ScriptBlock
}
"#;
    let cases = r#"
function Probe([string]$line, [string]$prefix) {
    $tokens = $null
    $issues = $null
    $tree = [System.Management.Automation.Language.Parser]::ParseInput($line, [ref]$tokens, [ref]$issues)
    $node = $tree.EndBlock.Statements[0].PipelineElements[0]
    $hits = @(& $script:hook $prefix $node $line.Length | ForEach-Object { $_.CompletionText })
    '[' + ($hits -join ' ') + ']'
}
Probe 'opencode-rs session cr' 'cr'
Probe 'opencode-rs --log-level info session create --tit' '--tit'
Probe 'opencode-rs session --log-level=info list --max-c' '--max-c'
Probe 'opencode-rs run --json -- --j' '--j'
Probe 'opencode-rs run --json "--" --j' '--j'
Probe 'opencode-rs session create --title $(throw "unexpected") --tit' '--tit'
Probe 'opencode-rs session --log-level de' 'de'
Probe 'opencode-rs --log-level=de' '--log-level=de'
Probe 'opencode-rs run --format op' 'op'
Probe 'opencode-rs session list --format=t' '--format=t'
Probe 'opencode-rs session list --format=o' '--format=o'
Probe 'opencode-rs auth list --format ' ''
Probe 'opencode-rs --wizard session create --mode p' 'p'
Probe 'opencode-rs debug paths d' 'd'
Probe 'opencode-rs mcp add demo --protocol=auto --protocol le' 'le'
Probe 'opencode-rs session list -- --format t' 't'
"#;
    let script = invoke(&["--completions", "pwsh"]);
    let mut cmd = Command::new(shell);
    cmd.current_dir(scratch.path())
        .env_clear()
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!("{register}\n{script}\n{cases}"))
        .env("POWERSHELL_TELEMETRY_OPTOUT", "1")
        .env("POWERSHELL_UPDATECHECK", "Off");
    for key in ["SystemRoot", "ProgramFiles"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    for key in [
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "TEMP",
        "TMP",
    ] {
        cmd.env(key, scratch.path());
    }
    let output = cmd.output().unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "[create]",
            "[--title]",
            "[--max-count]",
            "[]",
            "[]",
            "[--title]",
            "[debug]",
            "[--log-level=debug]",
            "[opencode]",
            "[--format=table]",
            "[--format=opencode]",
            "[default json]",
            "[plan]",
            "[data db]",
            "[legacy]",
            "[]"
        ]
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
            r#"COMP_WORDS=(opencode-rs session list --max)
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
            let mut matches = shell_lines(
                shell,
                &["--noprofile", "--norc", "-c"],
                &script,
                &query.replace("--max", "--ma"),
            );
            matches.sort();
            assert_eq!(matches, ["--match-offset", "--max-count"]);
        }
    }
}

#[test]
fn static_values_only_include_visible_clap_choices_on_every_shell() {
    for name in ["bash", "zsh", "fish", "powershell", "sh"] {
        let script = invoke(&["--completions", name]);
        for value in [
            "--format=opencode",
            "--format=text",
            "--format=transcript",
            "--ids",
            "--format=table",
            "table json opencode",
            "--format=table --format=json --format=opencode",
            "--mode=plan",
            "--protocol=2026-07-28",
            "--discover=litellm",
            "--method=api-key",
            "--method=env",
            "--method=profile",
            "--method=browse",
            "--method=mcp",
            "--method=key",
            "--sort=relevance",
            "--completions=powershell",
            "--color=always",
            "home data config cache state tmp bin log repos db",
        ] {
            assert!(script.contains(value), "{name} missing {value}");
        }
        for hidden in [
            "--completions=pwsh",
            "--method=API key",
            "--method=KEY",
            "--format=opencode-json",
            "--format=opencode-text",
            "--sort=recent",
        ] {
            assert!(!script.contains(hidden), "{name} exposed {hidden}");
        }
    }
}

#[cfg(unix)]
#[test]
fn bash_and_zsh_complete_values_in_the_selected_command_with_literal_prefixes() {
    let probes = r#"
probe run --format ''
probe run --format=o
probe session list --format ''
probe session import --format ''
probe session import --format=o
probe auth list --format ''
probe session create --title 'a b' --mode p
probe session new --mode=b
probe --wizard session --log-level info list --sort re
probe mcp add demo --global --protocol 2
probe mcp add demo --protocol=legacy --protocol a
probe models --provider local --discover l
probe --completions po
probe debug paths d
probe debug paths --json d
probe debug paths db d
probe run --json -- --format j
probe run --format '$(touch bad)'
probe session list --format=o
probe tui --color=n
probe session list --format json --max-c
probe run --mode plan --format op
probe auth login openai --method e
probe login --method=e
probe auth login openai --method p
probe login --method=p
probe auth login openai --method k
probe login --method=k
test ! -e bad
"#;
    let expected = [
        "[default json opencode text transcript final]",
        "[--format=opencode]",
        "[table json opencode]",
        "[opencode]",
        "[--format=opencode]",
        "[default json]",
        "[plan]",
        "[--mode=build]",
        "[relevance]",
        "[2026-07-28]",
        "[auto]",
        "[litellm lmstudio]",
        "[powershell]",
        "[data db]",
        "[data db]",
        "[]",
        "[]",
        "[]",
        "[--format=opencode]",
        "[--color=never]",
        "[--max-count]",
        "[opencode]",
        "[env]",
        "[--method=env]",
        "[profile]",
        "[--method=profile]",
        "[key]",
        "[--method=key]",
    ];
    let bash = invoke(&["--completions", "bash"]);
    let setup = r#"
probe() {
  COMP_WORDS=(opencode-rs "$@")
  COMP_CWORD=$((${#COMP_WORDS[@]} - 1))
  _opencode_rs
  printf '[%s]\n' "${COMPREPLY[*]}"
}
"#;
    assert_eq!(
        shell_lines(
            "bash",
            &["--noprofile", "--norc", "-c"],
            &bash,
            &format!("{setup}{probes}")
        ),
        expected
    );
    let split = r#"
probe run --format = op
probe run --format =
probe tui --color = a
probe session list --format = table --sort re
probe session list --format = table -- --sort re
"#;
    assert_eq!(
        shell_lines(
            "bash",
            &["--noprofile", "--norc", "-c"],
            &bash,
            &format!("{setup}{split}")
        ),
        [
            "[opencode]",
            "[default json opencode text transcript final]",
            "[auto always]",
            "[relevance]",
            "[]"
        ]
    );
    if std::path::Path::new("/bin/zsh").is_file() {
        let zsh = invoke(&["--completions", "zsh"]);
        let setup = r#"
compadd() {
  shift
  local item
  local -a hits
  for item in "$@"; do
    [[ $item == "${words[CURRENT]}"* ]] && hits+=("$item")
  done
  printf '%s' "${hits[*]}"
}
_files() { printf '<fallback>'; }
probe() {
  local -a words=(opencode-rs "$@")
  local -i CURRENT=$#words
  printf '['
  _opencode_rs
  printf ']\n'
}
"#;
        assert_eq!(
            shell_lines(
                "/bin/zsh",
                &["-f", "-c"],
                &format!("compdef() {{ :; }}\n{zsh}"),
                &format!("{setup}{probes}")
            ),
            expected
        );
    }
}

#[cfg(unix)]
#[test]
fn sh_helpers_offer_visible_values_and_filter_partial_arguments_literally() {
    let script = invoke(&["--completions", "sh"]);
    let probes = r#"
probe() {
  printf '[%s]\n' "$(opencode_rs_complete "$@" | tr '\n' ' ')"
}
probe run --format
probe session list --format j
probe session list --format=op
probe auth list --format=
probe debug paths
probe debug paths d
probe debug paths --json d
probe mcp add archive --protocol=2
probe session create --title text --mode p
probe --wizard --log-level=warn session list --format table --sort re
probe run -- --format
probe run --format '*'
probe run --format '$(touch bad)'
probe run --format ''
test ! -e bad
"#;
    for shell in ["/bin/sh", "/bin/dash", "/bin/ksh"] {
        if !std::path::Path::new(shell).is_file() {
            continue;
        }
        let actual = shell_lines(shell, &["-c"], &script, probes);
        assert_eq!(
            actual,
            [
                "[default json opencode text transcript final ]",
                "[json ]",
                "[--format=opencode ]",
                "[--format=default --format=json ]",
                "[home data config cache state tmp bin log repos db ]",
                "[data db ]",
                "[data db ]",
                "[--protocol=2026-07-28 ]",
                "[plan ]",
                "[relevance ]",
                "[]",
                "[]",
                "[]",
                "[default json opencode text transcript final ]"
            ],
            "{shell}"
        );
    }
}

#[cfg(unix)]
#[test]
fn fish_complete_uses_the_selected_scope_when_fish_is_installed() {
    let Some(shell) = [
        "/usr/bin/fish",
        "/usr/local/bin/fish",
        "/opt/homebrew/bin/fish",
        "/bin/fish",
    ]
    .into_iter()
    .find(|path| std::path::Path::new(path).is_file()) else {
        return;
    };
    let script = invoke(&["--completions", "fish"]);
    let probes = r#"
complete -C 'opencode-rs session list --format t'
complete -C 'opencode-rs session list --format op'
complete -C 'opencode-rs run --format op'
complete -C 'opencode-rs session create --mode pl'
complete -C 'opencode-rs mcp add docs --protocol=leg'
complete -C 'opencode-rs debug paths db'
complete -C 'opencode-rs run -- --format op'
"#;
    assert_eq!(
        shell_lines(shell, &["--no-config", "-c"], &script, probes),
        [
            "table",
            "opencode",
            "opencode",
            "plan",
            "--protocol=legacy",
            "db"
        ]
    );
}

#[test]
fn offline_root_version_is_one_plain_release_line_with_no_terminal_setup() {
    let expected = format!(
        "{} {}\n",
        opencode_tui::cli::BIN_NAME,
        opencode_tui::cli::CLI_VERSION
    );
    for flag in ["--version", "-V", "-v"] {
        assert_eq!(invoke(&[flag]), expected);
    }
}
