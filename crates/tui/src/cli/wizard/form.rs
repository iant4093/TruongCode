//! Read the public CLI metadata at launch. A relaxed copy collects the
//! initial arguments without running validators, opening a project or losing
//! missing required fields. Only the real parser can produce a dispatch.
use super::{Cli, BIN_NAME};
use clap::{
    builder::{OsStringValueParser, Resettable::Reset},
    error::ErrorKind,
    parser::ValueSource,
    Arg, ArgAction, Command, Parser,
};
use std::ffi::OsString;

const UNSUPPORTED: &str = "The command line could not be loaded. Check its options with --help.";
pub(super) const INPUT_MAX: usize = 16 * 1024;
const ARGV_MAX: usize = 128 * 1024;

pub(super) const COUNT_ERROR: &str = "--max-count must be 1 to 4294967295. Use digits only.";

pub(super) fn valid_count(value: &str) -> bool {
    value.parse::<u32>().is_ok_and(|count| count > 0)
}

pub(super) fn supported(value: &str) -> bool {
    value.len() <= INPUT_MAX && !value.chars().any(|c| {
        (c.is_control() && c != '\n') || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

pub(super) fn children(node: &Command) -> impl Iterator<Item = &Command> {
    node.get_subcommands()
        .filter(|child| !child.is_hide_set() && child.get_name() != "help")
}

pub(super) struct Field<'a> {
    pub arg: &'a Arg,
    pub values: Vec<String>,
    pub selected: usize,
    pub label: String,
    pub choices: Vec<String>,
    pub sensitive: bool,
}

impl Field<'_> {
    // Only the two public, single-value numeric options with explicit
    // clap defaults. --limit on a session search has no fixed default.
    pub fn number_default(&self) -> Option<&str> {
        if self.sensitive
            || self.repeatable()
            || self.optional_value()
            || !matches!(self.arg.get_long(), Some("limit" | "timeout"))
        {
            return None;
        }
        let [default] = self.arg.get_default_values() else {
            return None;
        };
        default
            .to_str()
            .filter(|s| s.parse::<u64>().is_ok_and(|n| n > 0))
    }

    pub fn number_error(&self, value: &str) -> Option<&'static str> {
        self.number_default()?;
        match self.arg.get_long()? {
            "limit" if !value.parse::<u16>().is_ok_and(|n| n > 0) => {
                Some("Expected a number from 1 to 65535.")
            }
            "timeout" if !value.parse::<u64>().is_ok_and(|n| n > 0) => {
                Some("Expected a number of seconds greater than zero.")
            }
            _ => None,
        }
    }

    pub fn max_count(&self) -> bool {
        self.arg.get_long() == Some("max-count")
    }

    pub fn empty_count(&self) -> bool {
        self.max_count() && self.values.is_empty() && !self.sensitive && !self.switch()
    }

    pub fn switch(&self) -> bool {
        !self.arg.get_action().takes_values()
    }

    pub fn repeatable(&self) -> bool {
        matches!(self.arg.get_action(), ArgAction::Append)
    }

    pub fn optional_value(&self) -> bool {
        self.arg
            .get_num_args()
            .is_some_and(|range| range.min_values() == 0)
            && !self.arg.is_positional()
    }

    pub fn remove(&mut self) {
        if self.selected < self.values.len() {
            self.values.remove(self.selected);
            self.selected = self.selected.min(self.values.len().saturating_sub(1));
        }
    }

    pub fn show(&self, value: &str) -> String {
        if self.switch() {
            "On".into()
        } else if self.sensitive {
            "••••••".into()
        } else if value.is_empty() && self.optional_value() {
            "On (no value)".into()
        } else {
            format!("{value:?}")
        }
    }

    pub fn set(&mut self, index: usize, value: String) {
        if let Some(slot) = self.values.get_mut(index) {
            *slot = value;
        } else if index == self.values.len() {
            self.values.push(value);
        }
        self.selected = index.min(self.values.len().saturating_sub(1));
    }
}

pub(super) fn load<'a>(
    node: &'a Command,
    initial: &[OsString],
) -> Result<Vec<Field<'a>>, &'static str> {
    let visible: Vec<_> = node
        .get_arguments()
        .filter(|arg| {
            !arg.is_hide_set()
                && !matches!(
                    arg.get_id().as_str(),
                    "wizard" | "help" | "version" | "short_version" | "completions"
                )
        })
        .collect();
    let args = visible.iter().map(|&arg| {
        let relaxed = arg
            .clone()
            .required(false)
            .requires(Reset)
            .group(Reset)
            .conflicts_with(Reset)
            .required_unless_present(Reset);
        if arg.get_action().takes_values() {
            relaxed.value_parser(OsStringValueParser::new())
        } else {
            relaxed
        }
    });
    let parsed = Command::new(BIN_NAME)
        .disable_help_flag(true)
        .disable_version_flag(true)
        .args(args)
        .try_get_matches_from(
            std::iter::once(OsString::from(BIN_NAME)).chain(initial.iter().cloned()),
        )
        .map_err(|_| UNSUPPORTED)?;
    let mut fields = Vec::new();
    for arg in visible {
        let key = arg.get_id().as_str();
        let mut values = Vec::new();
        if parsed.value_source(key) == Some(ValueSource::CommandLine) {
            if arg.get_action().takes_values() {
                for raw in parsed.get_raw(key).into_iter().flatten() {
                    let text = raw.to_str().filter(|s| supported(s)).ok_or(
                        "An argument is too long or cannot be shown safely. No command was run.",
                    )?;
                    values.push(text.to_owned());
                }
            }
            if values.is_empty() {
                values.push(String::new());
            }
        }
        let choices = arg
            .get_possible_values()
            .into_iter()
            .filter(|choice| !choice.is_hide_set())
            .map(|choice| choice.get_name().to_owned())
            .collect();
        let label = if arg.is_positional() {
            format!(
                "<{}>",
                arg.get_value_names()
                    .and_then(|names| names.first())
                    .map_or_else(|| key.to_ascii_uppercase(), ToString::to_string)
            )
        } else if let Some(long) = arg.get_long() {
            format!("--{long}")
        } else {
            format!("-{}", arg.get_short().ok_or(UNSUPPORTED)?)
        };
        fields.push(Field {
            arg,
            values,
            selected: 0,
            label,
            choices,
            // Candidate profile names and nicknames have not passed the
            // command's privacy checks yet. Keep their targets visible.
            // MCP URLs, headers, arguments and environment assignments may
            // contain credentials. Auth and secret values have their own
            // existing masked prompts after dispatch.
            sensitive: (node.get_name() == "login" && key == "profile")
                || (node.get_name() == "label" && key == "set")
                || matches!(
                    key,
                    "header" | "env" | "url" | "command" | "token" | "password" | "answer"
                ),
        });
    }
    fields.sort_by_key(|field| (!field.arg.is_positional(), field.arg.get_index()));
    Ok(fields)
}

pub(super) fn review(path: &[&Command], fields: &[Field<'_>]) -> Result<Cli, String> {
    let mut args = vec![BIN_NAME.to_owned()];
    args.extend(path.iter().skip(1).map(|node| node.get_name().to_owned()));
    for field in fields.iter().filter(|field| !field.arg.is_positional()) {
        for value in &field.values {
            if field.switch() || (value.is_empty() && field.optional_value()) {
                args.push(field.label.clone());
            } else {
                args.push(format!("{}={value}", field.label));
            }
        }
    }
    // Force opaque positional values after the terminator. A typed prompt
    // like --auto must never turn into a flag. For MCP add the CLI reserves
    // the terminator for the child executable and its literal arguments.
    let has_last = fields.iter().any(|field| field.arg.is_last_set());
    let mut gap = None;
    let mut separated = false;
    for field in fields.iter().filter(|field| field.arg.is_positional()) {
        if field.values.is_empty() {
            gap = Some(field.label.as_str());
            continue;
        }
        if let Some(earlier) = gap {
            return Err(format!("Fill {earlier} before {}.", field.label));
        }
        if !separated && (field.arg.is_last_set() || !has_last) {
            args.push("--".to_string());
            separated = true;
        }
        if !separated && field.values.iter().any(|value| value.starts_with('-')) {
            return Err(format!("{} cannot start with a dash.", field.label));
        }
        args.extend(field.values.iter().cloned());
    }
    if args.iter().map(|s| s.len() + 1).sum::<usize>() > ARGV_MAX {
        return Err("The command is too long. Remove some values.".into());
    }
    // Avoid echoing raw clap errors. They can include an invalid value or a
    // complete untrusted argument, even for a field masked by the editor.
    let parsed = Cli::try_parse_from(args).map_err(|error| {
        let hint = match error.kind() {
            ErrorKind::MissingRequiredArgument => "Add the missing arguments",
            ErrorKind::ArgumentConflict => "These options cannot be used together",
            _ => "Check the value and format",
        };
        let context = error
            .context()
            .filter(|(kind, _)| {
                matches!(
                    kind,
                    clap::error::ContextKind::InvalidArg | clap::error::ContextKind::PriorArg
                )
            })
            .map(|(_, value)| value.to_string())
            .collect::<Vec<_>>();
        let labels = fields
            .iter()
            .filter(|field| context.iter().any(|v| v.contains(&field.label)))
            .map(|field| field.label.as_str())
            .collect::<Vec<_>>();
        if labels.is_empty() {
            format!("{hint}. See --help for command details.")
        } else {
            format!("{hint} · {}", labels.join(", "))
        }
    })?;
    if parsed.wizard {
        return Err("Nested wizards are unavailable.".into());
    }
    if let Some(super::super::Command::Stats(stats)) = &parsed.command {
        stats.validate_scope()?;
    }
    if let Some(login) = parsed.command.as_ref().and_then(|cmd| cmd.login_args()) {
        login.validate_browser()?;
    }
    Ok(parsed)
}
