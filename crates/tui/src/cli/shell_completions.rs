//! Generate static completions from the same Clap tree that parses the CLI.
//! Only visible names and static values enter the script. Completion never starts a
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

struct Choice {
    names: Vec<String>,
    global: bool,
    equals_only: bool,
    values: Vec<String>,
}

struct Scope {
    path: String,
    words: Vec<String>,
    choices: Vec<Choice>,
    positional: Vec<String>,
}

fn collect(command: &Command, path: &str, scopes: &mut Vec<Scope>) {
    let mut scope = Scope {
        path: path.to_owned(),
        words: Vec::new(),
        choices: Vec::new(),
        positional: Vec::new(),
    };
    for sub in command.get_subcommands().filter(|c| !c.is_hide_set()) {
        for name in std::iter::once(sub.get_name()).chain(sub.get_visible_aliases()) {
            scope.words.push(name.to_owned());
            if sub.get_name() != "help" {
                collect(sub, &format!("{path}/{name}"), scopes);
            }
        }
    }
    for arg in command.get_arguments().filter(|a| !a.is_hide_set()) {
        let mut names = Vec::new();
        if let Some(longs) = arg.get_long_and_visible_aliases() {
            names.extend(longs.into_iter().map(|name| format!("--{name}")));
        }
        if let Some(shorts) = arg.get_short_and_visible_aliases() {
            names.extend(shorts.into_iter().map(|short| format!("-{short}")));
        }
        scope.words.extend(names.iter().cloned());
        if !arg.get_action().takes_values()
            || arg.is_hide_possible_values_set()
            || (arg.is_global_set() && !path.is_empty())
        {
            continue;
        }
        let values: Vec<_> = arg
            .get_possible_values()
            .into_iter()
            .filter(|value| !value.is_hide_set())
            .map(|value| value.get_name().to_owned())
            .collect();
        if values.is_empty() {
            continue;
        }
        if arg.is_positional() {
            if arg.get_index() == Some(1) {
                scope.positional = values;
            }
        } else {
            scope.choices.push(Choice {
                names,
                global: arg.is_global_set(),
                equals_only: arg.is_require_equals_set(),
                values,
            });
        }
    }
    scopes.push(scope);
}

// Only these plain, parser-owned tokens are interpolated into programs. No
// application data, defaults, descriptions, hidden aliases or user text.
fn valid(scope: &Scope) -> bool {
    scope
        .words
        .iter()
        .chain(&scope.positional)
        .chain(scope.choices.iter().flat_map(|choice| &choice.values))
        .all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        })
}

/// Emit a sourceable script, with the most specific subcommands matched first.
pub fn generate(shell: Shell, out: &mut impl Write) -> io::Result<()> {
    let mut root = Cli::command();
    root.build();
    let mut scopes = Vec::new();
    collect(&root, "", &mut scopes);
    if !scopes.iter().all(valid) {
        return Err(io::Error::other("unsupported shell completion token"));
    }

    // Determine the command first. A positional word (a server name, for
    // instance) can extend the scanned path, so record the matched command
    // separately before looking up its options. Never treat user input as
    // a shell pattern or interpolate it into the word list.
    writeln!(out, "{}", preamble(shell))?;
    for scope in &scopes {
        let path = &scope.path;
        let words = scope.words.join(" ");
        match shell {
            Shell::Zsh => writeln!(out, "    {path}/*) choices=({words}); route='{path}' ;;")?,
            Shell::Bash | Shell::Sh => {
                writeln!(out, "    {path}/*) choices='{words}'; route='{path}' ;;")?
            }
            Shell::Fish => writeln!(
                out,
                "    case '{path}/*'\n      set choices {words}; set route '{path}'"
            )?,
            Shell::PowerShell => writeln!(
                out,
                "    '{path}/*' {{ $choices='{words}'; $route='{path}'; break }}"
            )?,
        }
    }
    let select = match shell {
        Shell::Bash | Shell::Zsh | Shell::Sh => "  esac\n  case \"$route:$key\" in",
        Shell::Fish => "  end\n  switch \"$route:$key\"",
        Shell::PowerShell => "  }\n  switch -CaseSensitive -Wildcard ($route + ':' + $key) {",
    };
    writeln!(out, "{select}")?;
    for scope in &scopes {
        for choice in &scope.choices {
            let route = if choice.global {
                "*"
            } else {
                scope.path.as_str()
            };
            for name in &choice.names {
                let key = format!("{route}:{name}");
                let values = choice.values.join(" ");
                if !choice.equals_only {
                    emit_choices(shell, out, &key, &values)?;
                } else if shell == Shell::Bash {
                    // Readline can split a required '=' into its own word.
                    writeln!(
                        out,
                        "    {key}) if ((split)); then choices='{values}'; fi ;;"
                    )?;
                }
                let assigned = choice
                    .values
                    .iter()
                    .map(|v| format!("{name}={v}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                emit_choices(shell, out, &format!("{key}="), &assigned)?;
            }
        }
    }
    // Positional choices are fallback candidates, behind pending flags.
    for scope in scopes.iter().filter(|s| !s.positional.is_empty()) {
        let path = &scope.path;
        let words = scope.positional.join(" ");
        match shell {
            Shell::Zsh=>writeln!(out,"    {path}:*) if [[ $scope == \"$route\" && $current != -* && $position == 0 ]]; then choices=({words}); fi ;;")?,
            Shell::Bash=>writeln!(out,"    {path}:*) if [[ $scope == \"$route\" && $current != -* && $position == 0 ]]; then choices='{words}'; fi ;;")?,
            Shell::Sh=>writeln!(out,"    {path}:*) if [ \"$scope\" = \"$route\" ] && [ \"$position\" = 0 ]; then choices='{words}'; elif [ \"$before\" = \"$route\" ] && [ \"$prior\" = 0 ]; then choices='{words}'; filter=$partial; fi ;;")?,
            Shell::Fish=>writeln!(out,"    case '{path}:*'\n      if test \"$scope\" = \"$route\"; and test $position = 0; and not string match -q -- '-*' \"$current\"\n        set choices {words}\n      end")?,
            Shell::PowerShell=>writeln!(out,"    '{path}:*' {{ if ($scope -ceq $route -and -not $position -and $wordToComplete -notlike '-*') {{ $choices='{words}' }}; break }}")?
        }
    }
    writeln!(out, "{}", ending(shell))
}

fn emit_choices(shell: Shell, out: &mut impl Write, key: &str, values: &str) -> io::Result<()> {
    match shell {
        Shell::Zsh => writeln!(out, "    {key}) choices=({values}) ;;"),
        Shell::Bash => writeln!(out, "    {key}) choices='{values}' ;;"),
        Shell::Sh => writeln!(out, "    {key}) choices='{values}'; filter=$partial ;;"),
        Shell::Fish => writeln!(out, "    case '{key}'\n      set choices {values}"),
        Shell::PowerShell => writeln!(out, "    '{key}' {{ $choices='{values}'; break }}"),
    }
}

fn preamble(shell: Shell) -> &'static str {
    match shell {
        Shell::Zsh => {
            r#"#compdef opencode-rs
_opencode_rs() {
  local scope='' word key='' route='' current=${words[CURRENT]}
  local -a choices
  local -i i global_value=0 flags=0 position=0
  for ((i=2; i<CURRENT; i++)); do
    word=${words[i]}
    [[ $word == -- ]] && return 0
    key=$word
    if ((global_value)); then global_value=0; key=''; continue; fi
    case "$word" in
      --log-level|--completions) global_value=1 ;;
      --wizard|--log-level=*|--completions=*) ;;
      -*) flags=1 ;;
      *) if ((flags)); then position=1; else scope="$scope/$word"; fi ;;
    esac
  done
  case "$current" in
    -*=*) key=${current%%=*}= ;;
    -*) key='' ;;
  esac
  case "$scope/" in"#
        }
        Shell::Bash => {
            r#"_opencode_rs() {
  local scope='' word key='' route='' current=${COMP_WORDS[COMP_CWORD]} choices=''
  local i global_value=0 flags=0 position=0 split=0
  COMPREPLY=()
  for ((i=1; i<COMP_CWORD; i++)); do
    word=${COMP_WORDS[i]}
    if [[ $word == -- ]]; then
      builtin compopt +o default 2>/dev/null || :
      return 0
    fi
    if [[ $word == = && $key == -* ]]; then split=1; continue; fi
    key=$word
    split=0
    if ((global_value)); then global_value=0; key=''; continue; fi
    case "$word" in
      --log-level|--completions) global_value=1 ;;
      --wizard|--log-level=*|--completions=*) ;;
      -*) flags=1 ;;
      *) if ((flags)); then position=1; else scope="$scope/$word"; fi ;;
    esac
  done
  case "$current" in
    -*=*) key=${current%%=*}= ;;
    -*) key='' ;;
    =) current=''; split=1 ;;
  esac
  case "$scope/" in"#
        }
        Shell::Sh => {
            r#"# Source this file and call opencode_rs_complete [subcommand ...].
opencode_rs_complete() (
  scope='' word='' key='' route='' before='' prev='' partial='' filter=''
  flags=0 global_value=0 position=0 prior=0
  for word do
    if [ "$word" = -- ]; then exit 0; fi
    before=$scope
    prior=$position
    prev=$key
    key=$word
    if [ "$global_value" = 1 ]; then global_value=0; key=''; continue; fi
    case "$word" in
      --log-level|--completions) global_value=1 ;;
      --wizard|--log-level=*|--completions=*) ;;
      -*) flags=1 ;;
      *) if [ "$flags" = 1 ]; then position=1; else scope="$scope/$word"; fi ;;
    esac
  done
  case "$word" in
    -*=*) key=${word%%=*}=; partial=$word ;;
    -*) ;;
    *) key=$prev; partial=$word ;;
  esac
  case "$scope/" in"#
        }
        Shell::Fish => {
            r#"function __opencode_rs
  set -l scope ''
  set -l route ''
  set -l key ''
  set -l choices
  set -l global_value 0
  set -l position 0
  set -l flags 0
  set -l words (commandline -opc)
  set -l current (commandline -ct)
  for word in $words[2..-1]
    test "$word" = --; and return 0
    set key "$word"
    if test $global_value = 1
      set global_value 0
      set key ''
      continue
    end
    switch "$word"
      case '--log-level' '--completions'
        set global_value 1
      case '--wizard' '--log-level=*' '--completions=*'
        continue
      case '-*'
        set flags 1
      case '*'
        if test $flags = 1
          set position 1
        else
          set scope "$scope/$word"
        end
    end
  end
  switch "$current"
    case '-*=*'
      set key (string split -m1 -f1 -- '=' "$current")=
    case '-*'
      set key ''
  end
  switch "$scope/""#
        }
        Shell::PowerShell => {
            r#"Register-ArgumentCompleter -Native -CommandName opencode-rs -ScriptBlock {
  param($wordToComplete, $commandAst, $cursorPosition)
  $scope = ''
  $route = ''
  $key = ''
  $globalValue = $false
  $flags = $false
  $position = $false
  foreach ($element in ($commandAst.CommandElements | Select-Object -Skip 1)) {
    if ($element.Extent.EndOffset -ge $cursorPosition) { break }
    $word = $element.Extent.Text
    if ($element -is [System.Management.Automation.Language.StringConstantExpressionAst]) { $word = $element.Value }
    if ($word -eq '--') { return }
    $key = $word
    if ($globalValue) { $globalValue = $false; $key = ''; continue }
    if ($word -cin '--log-level','--completions') { $globalValue = $true; continue }
    if ($word -ceq '--wizard' -or $word -clike '--log-level=*' -or $word -clike '--completions=*') { continue }
    if ($word.StartsWith('-')) { $flags = $true; continue }
    if ($flags) { $position = $true } else { $scope += '/' + $word }
  }
  if ($wordToComplete -like '-*=*') { $key = ($wordToComplete -split '=', 2)[0] + '=' }
  elseif ($wordToComplete -like '-*') { $key = '' }
  switch -CaseSensitive -Wildcard ($scope + '/') {"#
        }
    }
}

fn ending(shell: Shell) -> &'static str {
    match shell {
        Shell::Zsh => {
            r#"  esac
  compadd -- "${choices[@]}" || _files
}
compdef _opencode_rs opencode-rs"#
        }
        Shell::Sh => {
            r#"  esac
  for item in $choices; do
    case "$item" in "$filter"*) printf '%s\n' "$item" ;; esac
  done
)"#
        }
        Shell::Bash => {
            r#"  esac
  while IFS= read -r word; do COMPREPLY+=("$word"); done < <(compgen -W "$choices" -- "$current")
}
complete -o default -F _opencode_rs opencode-rs"#
        }
        Shell::Fish => {
            r#"  end
  printf '%s\n' $choices
end
complete -c opencode-rs -a '(__opencode_rs)'"#
        }
        Shell::PowerShell => {
            r#"  }
  $choices -split ' ' | Where-Object { $_.StartsWith($wordToComplete, [StringComparison]::OrdinalIgnoreCase) } |
    ForEach-Object { [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }
}"#
        }
    }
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
