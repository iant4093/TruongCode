//! Generate static completions from the same Clap tree that parses the CLI.
//! Only visible names and static log levels enter the script. Completion never starts a
//! provider, reads a project or passes typed arguments to another process.
use std::io::{self, Write};

use clap::{Command, CommandFactory, ValueEnum};

use super::Cli;

/// Shell that will consume the generated script.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    #[value(name = "powershell", alias = "pwsh")]
    PowerShell,
    /// POSIX helper returning candidates for the supplied words.
    Sh,
}

struct Scope {
    path: String,
    words: Vec<String>,
}

fn collect(command: &Command, path: &str, scopes: &mut Vec<Scope>) {
    let mut words = Vec::new();
    for sub in command.get_subcommands().filter(|c| !c.is_hide_set()) {
        for name in std::iter::once(sub.get_name()).chain(sub.get_visible_aliases()) {
            words.push(name.to_owned());
            if sub.get_name() != "help" {
                collect(sub, &format!("{path}/{name}"), scopes);
            }
        }
    }
    for arg in command.get_arguments().filter(|a| !a.is_hide_set()) {
        if let Some(names) = arg.get_long_and_visible_aliases() {
            words.extend(names.into_iter().map(|name| format!("--{name}")));
        }
        if let Some(shorts) = arg.get_short_and_visible_aliases() {
            words.extend(shorts.into_iter().map(|short| format!("-{short}")));
        }
    }
    scopes.push(Scope {
        path: path.to_owned(),
        words,
    });
}

/// Emit a sourceable script, with the most specific subcommands matched first.
pub fn generate(shell: Shell, out: &mut impl Write) -> io::Result<()> {
    let mut root = Cli::command();
    root.build();
    let mut scopes = Vec::new();
    collect(&root, "", &mut scopes);
    let levels: Vec<_> = root
        .get_arguments()
        .filter(|arg| arg.get_long() == Some("log-level") && !arg.is_hide_set())
        .flat_map(|arg| arg.get_possible_values())
        .filter(|value| !value.is_hide_set())
        .map(|value| value.get_name().to_owned())
        .collect();
    // Everything interpolated into a shell program must remain a plain token,
    // including every path component, which also appears in its parent's words.
    if levels.is_empty()
        || scopes
            .iter()
            .flat_map(|scope| &scope.words)
            .chain(&levels)
            .any(|token| {
                token.is_empty()
                    || !token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            })
    {
        return Err(io::Error::other("unsupported shell completion token"));
    }
    // A command scope starts with '/', so these value scopes cannot collide.
    // Non-global flags freeze the command path, but never end the scan: '--'
    // can follow any number of flags, option values and positional arguments.
    scopes.push(Scope {
        path: "assigned".into(),
        words: levels
            .iter()
            .map(|level| format!("--log-level={level}"))
            .collect(),
    });
    scopes.push(Scope {
        path: "levels".into(),
        words: levels,
    });

    match shell {
        Shell::Zsh => writeln!(
            out,
            r#"#compdef opencode-rs
_opencode_rs() {{
  local scope='' word
  local -a choices
  local -i i level=0 flags=0
  for ((i=2; i<CURRENT; i++)); do
    word=${{words[i]}}
    [[ $word == -- ]] && return 0
    if ((level)); then level=0; continue; fi
    case "$word" in
      --log-level) level=1 ;;
      --log-level=*) ;;
      -*) flags=1 ;;
      *) ((flags)) || scope="$scope/$word" ;;
    esac
  done
  if ((level)); then scope=levels
  elif [[ ${{words[CURRENT]}} == --log-level=* ]]; then scope=assigned
  fi
  case "$scope/" in"#
        )?,
        Shell::Sh => writeln!(
            out,
            r#"# Source this file and call opencode_rs_complete [subcommand ...].
opencode_rs_complete() (
  scope='' flags=0 level=0 word=''
  for word do
    if [ "$word" = -- ]; then exit 0; fi
    if [ "$level" = 1 ]; then level=0; continue; fi
    case "$word" in
      --log-level) level=1 ;;
      --log-level=*) ;;
      -*) flags=1 ;;
      *) [ "$flags" = 1 ] || scope="$scope/$word" ;;
    esac
  done
  if [ "$level" = 1 ]; then scope=levels
  elif [ "$word" = --log-level= ]; then scope=assigned
  fi
  case "$scope/" in"#
        )?,
        Shell::Bash => writeln!(
            out,
            r#"_opencode_rs() {{
  local scope='' word choices i level=0 flags=0
  COMPREPLY=()
  for ((i=1; i<COMP_CWORD; i++)); do
    word=${{COMP_WORDS[i]}}
    if [[ $word == -- ]]; then
      builtin compopt +o default 2>/dev/null || :
      return 0
    fi
    if ((level)); then
      # Readline normally splits --log-level=info at the equals sign.
      [[ $word == = ]] && continue
      level=0
      continue
    fi
    case "$word" in
      --log-level) level=1 ;;
      --log-level=*) ;;
      -*) flags=1 ;;
      *) ((flags)) || scope="$scope/$word" ;;
    esac
  done
  if ((level)); then scope=levels
  elif [[ ${{COMP_WORDS[COMP_CWORD]}} == --log-level=* ]]; then scope=assigned
  fi
  case "$scope/" in"#
        )?,
        Shell::Fish => writeln!(
            out,
            r#"function __opencode_rs
  set -l scope ''
  set -l level 0
  set -l flags 0
  set -l words (commandline -opc)
  set -l current (commandline -ct)
  for word in $words[2..-1]
    test "$word" = --; and return 0
    if test $level = 1
      set level 0
      continue
    end
    switch "$word"
      case '--log-level'
        set level 1
      case '--log-level=*'
        continue
      case '-*'
        set flags 1
      case '*'
        test $flags = 1; or set scope "$scope/$word"
    end
  end
  if test $level = 1
    set scope levels
  else if string match -q -- '--log-level=*' "$current"
    set scope assigned
  end
  switch "$scope/""#
        )?,
        Shell::PowerShell => writeln!(
            out,
            r#"Register-ArgumentCompleter -Native -CommandName opencode-rs -ScriptBlock {{
  param($wordToComplete, $commandAst, $cursorPosition)
  $scope = ''
  $level = $false
  $flags = $false
  foreach ($element in ($commandAst.CommandElements | Select-Object -Skip 1)) {{
    if ($element.Extent.EndOffset -ge $cursorPosition) {{ break }}
    $word = $element.Extent.Text
    if ($element -is [System.Management.Automation.Language.StringConstantExpressionAst]) {{ $word = $element.Value }}
    if ($word -eq '--') {{ return }}
    if ($level) {{ $level = $false; continue }}
    if ($word -ceq '--log-level') {{ $level = $true; continue }}
    if ($word -clike '--log-level=*') {{ continue }}
    if ($word.StartsWith('-')) {{ $flags = $true; continue }}
    if (-not $flags) {{ $scope += '/' + $word }}
  }}
  if ($level) {{ $scope = 'levels' }}
  elseif ($wordToComplete -clike '--log-level=*') {{ $scope = 'assigned' }}
  $choices = switch -Wildcard ($scope + '/') {{"#
        )?,
    }
    for scope in scopes {
        let path = scope.path;
        let words = scope.words.join(" ");
        match shell {
            Shell::Zsh => writeln!(out, "    {path}/*) choices=({words}) ;;")?,
            Shell::Bash | Shell::Sh => writeln!(out, "    {path}/*) choices='{words}' ;;")?,
            Shell::Fish => writeln!(out, "    case '{path}/*'\n      printf '%s\\n' {words}")?,
            Shell::PowerShell => writeln!(out, "    '{path}/*' {{ '{words}'; break }}")?,
        }
    }
    let ending = match shell {
        Shell::Zsh => {
            r#"  esac
  compadd -- "${choices[@]}" || _files
}
compdef _opencode_rs opencode-rs"#
        }
        Shell::Sh => "  esac\n  printf '%s\\n' $choices\n)",
        Shell::Bash => {
            r#"  esac
  while IFS= read -r word; do COMPREPLY+=("$word"); done < <(compgen -W "$choices" -- "${COMP_WORDS[COMP_CWORD]}")
}
complete -o default -F _opencode_rs opencode-rs"#
        }
        Shell::Fish => {
            r#"  end
end
complete -c opencode-rs -a '(__opencode_rs)'"#
        }
        Shell::PowerShell => {
            r#"  }
  $choices -split ' ' | Where-Object { $_.StartsWith($wordToComplete, [StringComparison]::OrdinalIgnoreCase) } |
    ForEach-Object { [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }
}"#
        }
    };
    writeln!(out, "{ending}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_visible_aliases_preserve_options_and_exclude_hidden_names() {
        let mut command = Command::new("x")
            .subcommand(
                Command::new("alpha")
                    .visible_alias("a")
                    .alias("hidden")
                    .subcommand(
                        Command::new("beta")
                            .visible_alias("b")
                            .alias("hush")
                            .arg(
                                clap::Arg::new("v")
                                    .long("visible")
                                    .short('s')
                                    .visible_alias("shown")
                                    .visible_short_alias('x')
                                    .alias("secret")
                                    .short_alias('y'),
                            )
                            .arg(clap::Arg::new("invisible").long("omitted").hide(true)),
                    ),
            )
            .subcommand(Command::new("private").visible_alias("ghost").hide(true));
        command.build();
        let mut scopes = Vec::new();
        collect(&command, "", &mut scopes);
        for path in ["/alpha/beta", "/alpha/b", "/a/beta", "/a/b"] {
            let scope = scopes.iter().find(|scope| scope.path == path).unwrap();
            for name in ["--visible", "--shown", "-s", "-x"] {
                assert!(scope.words.iter().any(|word| word == name), "{path} {name}");
            }
        }
        for scope in scopes {
            for name in [
                "private",
                "ghost",
                "hidden",
                "hush",
                "--secret",
                "--omitted",
                "-y",
            ] {
                assert!(!scope.path.split('/').any(|component| component == name));
                assert!(!scope.words.iter().any(|word| word == name));
            }
        }
    }
}
