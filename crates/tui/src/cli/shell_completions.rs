//! Generate static completions from the same Clap tree that parses the CLI.
//! Only command and option names enter the script. Completion never starts a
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
        words.push(sub.get_name().to_owned());
        if sub.get_name() != "help" {
            collect(sub, &format!("{path}/{}", sub.get_name()), scopes);
        }
    }
    for arg in command.get_arguments().filter(|a| !a.is_hide_set()) {
        if let Some(names) = arg.get_long_and_visible_aliases() {
            words.extend(names.into_iter().map(|name| format!("--{name}")));
        }
        if let Some(short) = arg.get_short() {
            words.push(format!("-{short}"));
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
    // Everything interpolated into a shell program must remain a plain token,
    // even if future command definitions introduce aliases or punctuation.
    if scopes.iter().any(|scope| {
        std::iter::once(&scope.path)
            .chain(&scope.words)
            .any(|token| {
                !token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_/".contains(&b))
            })
    }) {
        return Err(io::Error::other("unsupported shell completion token"));
    }

    match shell {
        Shell::Zsh => writeln!(
            out,
            r#"#compdef opencode-rs
_opencode_rs() {{
  local scope='' word
  local -a choices
  local i
  for ((i=2; i<CURRENT; i++)); do
    word=${{words[i]}}
    [[ $word == -- ]] && return 1
    [[ $word == -* ]] && break
    scope="$scope/$word"
  done
  case "$scope/" in"#
        )?,
        Shell::Sh => writeln!(
            out,
            r#"# Source this file and call opencode_rs_complete [subcommand ...].
opencode_rs_complete() (
  scope=''
  for word do
    case "$word" in
      --) exit 0 ;;
      -*) break ;;
    esac
    scope="$scope/$word"
  done
  case "$scope/" in"#
        )?,
        Shell::Bash => writeln!(
            out,
            r#"_opencode_rs() {{
  local scope='' word choices i
  for ((i=1; i<COMP_CWORD; i++)); do
    word=${{COMP_WORDS[i]}}
    [[ $word == -- ]] && return 1
    [[ $word == -* ]] && break
    scope="$scope/$word"
  done
  case "$scope/" in"#
        )?,
        Shell::Fish => writeln!(
            out,
            r#"function __opencode_rs
  set -l scope ''
  set -l words (commandline -opc)
  for word in $words[2..-1]
    test "$word" = --; and return
    string match -qr -- '^-' "$word"; and break
    set scope "$scope/$word"
  end
  switch "$scope/""#
        )?,
        Shell::PowerShell => writeln!(
            out,
            r#"Register-ArgumentCompleter -Native -CommandName opencode-rs -ScriptBlock {{
  param($wordToComplete, $commandAst, $cursorPosition)
  $scope = ''
  foreach ($element in ($commandAst.CommandElements | Select-Object -Skip 1)) {{
    $word = $element.Extent.Text
    if ($element.Extent.EndOffset -ge $cursorPosition) {{ break }}
    if ($word -eq '--') {{ return }}
    if ($word.StartsWith('-')) {{ break }}
    $scope += '/' + $word
  }}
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
  COMPREPLY=()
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
