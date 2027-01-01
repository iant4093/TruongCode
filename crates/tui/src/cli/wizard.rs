//! Interactive construction of a normal, locally validated Clap invocation.
//! No provider, shell, workspace runtime or credential store is opened by
//! the wizard. Its terminal is entirely on stderr, even for JSON commands.
mod form;
pub(super) mod screen;

use super::{Cli, CliMode, FlagError, BIN_NAME};
use clap::{Command, CommandFactory, FromArgMatches, Parser};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use form::{children, Field};
use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};

/// Parse the native CLI, opening the builder only when --wizard is a flag.
/// The terminal is restored before control reaches the selected command.
pub fn parse() -> Result<Option<Cli>, &'static str> {
    let mut args: Vec<_> = std::env::args_os().collect();
    let wizard = requested(&mut args)?;
    super::logging::position_level(&mut args);
    if !wizard {
        let cli = Cli::try_parse_from(&args).unwrap_or_else(|error| {
            if error.kind() == clap::error::ErrorKind::MissingRequiredArgument {
                if let Some(cli) = missing_fork_source(&args) {
                    return cli;
                }
            }
            error.exit()
        });
        return Ok(Some(cli));
    }
    let has_input = io::stdin().is_terminal();
    if !has_input || !io::stderr().is_terminal() {
        // An unopened diagnostic menu has no pending action. Treat a
        // redirected stream as cancellation without taking even a byte.
        // Explicit arguments, output formats and actions still fail closed.
        if !has_input && bare_diagnostic(&args[1..]) {
            let _ = writeln!(
                io::stderr(),
                "Wizard cancelled. Open a terminal to review this command."
            );
            return Ok(None);
        }
        return Err("--wizard needs interactive stdin and stderr. No command was run.");
    }
    let mut root = Cli::command();
    root.build();
    let mut wizard = Wizard::new(&root, &args[1..])?;
    let mut result = screen::run(&mut wizard)
        .map_err(|_| "The terminal wizard could not continue. No command was run.")?;
    if let Some(super::Command::Session(session)) =
        result.as_mut().and_then(|cli| cli.command.as_mut())
    {
        session.wizard_reviewed = true;
    }
    if result.is_none() && !wizard.quiet_output() {
        // The private screen is already gone. Leave only the outcome behind.
        let _ = writeln!(io::stderr(), "Wizard cancelled.");
    }
    Ok(result)
}

fn bare_diagnostic(path: &[OsString]) -> bool {
    match path {
        [name] => name == "debug" || name == "doctor",
        [group, name] if group == "debug" => {
            matches!(name.to_str(), Some("paths" | "agents" | "config"))
        }
        _ => false,
    }
}

// Only this specific OpenCode startup error has a wire representation.
// Ask Clap again with the one requirement removed. Other missing arguments,
// conflicts, aliases and literal flags following -- keep their usual meaning.
// The dispatch guard reports this before logging or starting the run.
fn missing_fork_source(args: &[OsString]) -> Option<Cli> {
    let matches = Cli::command()
        .mut_subcommand("run", |run| {
            run.mut_arg("fork", |arg| arg.requires(clap::builder::Resettable::Reset))
        })
        .try_get_matches_from(args)
        .ok()?;
    let cli = Cli::from_arg_matches(&matches).ok()?;
    cli.missing_fork_source().then_some(cli)
}

fn requested(args: &mut Vec<OsString>) -> Result<bool, &'static str> {
    let mut found = None;
    let mut direct = false;
    for (index, word) in args
        .iter()
        .enumerate()
        .skip(1)
        .take_while(|(_, word)| *word != "--")
    {
        if word == "--wizard" {
            if found.replace(index).is_some() {
                return Err("Supply --wizard only once.");
            }
        } else if matches!(
            word.to_str(),
            Some("-h" | "--help" | "-v" | "-V" | "--version" | "--completions")
        ) || word
            .to_str()
            .is_some_and(|word| word.starts_with("--completions="))
        {
            direct = true;
        }
    }
    if let Some(index) = found {
        args.remove(index);
        // Ask Clap whether "help" denotes its built-in subcommand. In
        // "run help" it is just the user's prompt, including under --wizard.
        if !direct
            && args
                .iter()
                .skip(1)
                .take_while(|v| *v != "--")
                .any(|v| v == "help")
        {
            direct = Cli::try_parse_from(args.iter())
                .is_err_and(|error| error.kind() == clap::error::ErrorKind::DisplayHelp);
        }
        return Ok(!direct);
    }
    Ok(false)
}

// Keep the field's existing selection and values intact until the last
// requested entry passes the same checks as an ordinary edit.
const BATCH_LIMIT: usize = 32;
struct Batch {
    count: usize,
    entries: Vec<String>,
}

struct Editor {
    field: usize,
    index: usize,
    value: String,
    max_count: bool,
    /// A UTF-8 byte offset, always on a character boundary.
    cursor: usize,
}

impl Editor {
    fn insert(&mut self, text: &str) -> bool {
        if self.value.len().saturating_add(text.len()) > form::INPUT_MAX
            || !form::supported(text)
            || self.max_count && !text.bytes().all(|byte| byte.is_ascii_digit())
        {
            return false;
        }
        self.value.insert_str(self.cursor, text);
        self.cursor += text.len();
        true
    }

    fn left(&self) -> usize {
        self.value[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn right(&self) -> usize {
        self.cursor
            + self.value[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }

    fn delete_word_left(&mut self) {
        // Match readline: include trailing space, then one run of ASCII
        // word characters or one run of other non-space characters.
        let before = self.value[..self.cursor].trim_end();
        let word = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
        let start = before.chars().next_back().map_or(0, |last| {
            before
                .trim_end_matches(|ch: char| !ch.is_whitespace() && word(ch) == word(last))
                .len()
        });
        self.value.drain(start..self.cursor);
        self.cursor = start;
    }
}

impl Field<'_> {
    fn browsable(&self) -> bool {
        !self.choices.is_empty() && !self.switch() && !self.sensitive
    }

    // Clap lists canonical login methods only. Match their accepted aliases
    // for navigation, leaving the original argument intact for review.
    fn choice_label<'a>(&self, value: &'a str) -> &'a str {
        if self.arg.get_id().as_str() == "method" && self.choices == super::LoginMethod::METHODS {
            super::LoginMethod::key_id(value).unwrap_or(value)
        } else {
            value
        }
    }

    fn editor_choice(&self, value: &str) -> Option<usize> {
        let label = self.choice_label(value);
        self.choices.iter().position(|choice| choice == label)
    }

    fn choice_index(&self, value: &str) -> Option<usize> {
        let value = self.choice_label(value);
        self.arg
            .get_possible_values()
            .into_iter()
            .filter(|choice| !choice.is_hide_set())
            .position(|choice| choice.matches(value, self.arg.is_ignore_case_set()))
    }

    fn initial_choice(&self) -> usize {
        let value = self
            .values
            .get(self.selected)
            .map(String::as_str)
            .or_else(|| self.arg.get_default_values().first()?.to_str());
        value.and_then(|v| self.choice_index(v)).unwrap_or_default()
    }

    fn save_choice(&mut self, index: usize) {
        // Leave an existing alias untouched when the same row is confirmed.
        if self
            .values
            .get(self.selected)
            .and_then(|v| self.choice_index(v))
            == Some(index)
        {
            return;
        }
        if let Some(value) = self.choices.get(index) {
            self.set(self.selected, value.clone());
        }
    }
}

enum Step {
    Stay,
    Cancel,
    Execute,
}

// Enter alone never authorizes a reviewed command. An arrow choice
// only counts after the selected answer has actually been displayed.
struct ReviewAnswer {
    run: bool,
    shown: Option<(u16, u16)>,
}

// Only check what the parsed arguments establish. Files, configuration,
// sessions and providers remain unopened until the reviewed command runs.
fn validate_review(cli: &Cli) -> Result<(), FlagError> {
    use super::Command as Action;

    let interactive = match &cli.command {
        Some(Action::Session(args)) => return args.validate_review(),
        Some(Action::Run(args)) => {
            args.validate_denial_output()?;
            let mode = args.validate_launch()?;
            if args.stdin {
                // The wizard requires terminal input for its entire lifetime.
                super::stdin::validate_source(true)?;
            }
            let attachments = !args.files.is_empty()
                || !args.context_files.is_empty()
                || !args.excerpts.is_empty()
                || !args.references.is_empty();
            args.validate_prompt(
                attachments,
                args.output_last_message.is_some() || args.output_schema.is_some(),
            )?;
            return super::worktree::validate_scope(args, mode);
        }
        Some(Action::Mini(args)) => &args.interactive,
        Some(Action::Tui(args)) => args,
        None => &cli.interactive,
        _ => return Ok(()),
    };
    CliMode::requested(interactive.mode, interactive.agent.as_deref())?;
    Ok(())
}

struct Wizard<'a> {
    root: &'a Command,
    path: Vec<&'a Command>,
    initial_depth: usize,
    fields: Option<Vec<Field<'a>>>,
    selected: usize,
    query: String,
    editor: Option<Editor>,
    batch: Option<Batch>,
    // A draft index, independent of the typed editor and the field value.
    browsing: Option<usize>,
    approved: Option<Box<Cli>>,
    answer: Option<ReviewAnswer>,
    error: Option<String>,
    scroll: usize,
    last_scroll: usize,
    page_size: usize,
    too_small: bool,
    choice_clipped: bool,
}

fn initial_field(fields: &[Field<'_>]) -> usize {
    fields.iter().position(Field::max_count).unwrap_or(0)
}

impl<'a> Wizard<'a> {
    fn new(root: &'a Command, args: &[OsString]) -> Result<Self, &'static str> {
        let mut path = vec![root];
        let mut node = root;
        let mut remaining = args;
        while let Some(word) = remaining.first().and_then(|word| word.to_str()) {
            let Some(next) = children(node).find(|next| {
                next.get_name() == word || next.get_all_aliases().any(|alias| alias == word)
            }) else {
                break;
            };
            node = next;
            path.push(next);
            remaining = &remaining[1..];
        }
        let fields = if children(node).next().is_none() || !remaining.is_empty() {
            if node.is_subcommand_required_set() {
                return Err("Select a valid subcommand or start the wizard at its parent.");
            }
            Some(form::load(node, remaining)?)
        } else {
            None
        };
        // A fresh session list starts at its count rather than a shared
        // output switch. Keep the original order for Home and review.
        let selected = if remaining.is_empty() {
            fields.as_deref().map_or(0, initial_field)
        } else {
            0
        };
        Ok(Self {
            root,
            initial_depth: path.len(),
            path,
            fields,
            selected,
            query: String::new(),
            editor: None,
            batch: None,
            browsing: None,
            approved: None,
            answer: None,
            error: None,
            scroll: 0,
            last_scroll: 0,
            page_size: 5,
            too_small: false,
            choice_clipped: false,
        })
    }

    fn current(&self) -> &'a Command {
        self.path.last().copied().unwrap_or(self.root)
    }

    fn name(&self) -> String {
        self.path
            .iter()
            .map(|node| node.get_name())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn choices(&self) -> Vec<&'a Command> {
        let current = self.current();
        let mut list = Vec::new();
        if !current.is_subcommand_required_set() && self.query.is_empty() {
            list.push(current);
        }
        let query = self.query.to_ascii_lowercase();
        list.extend(children(current).filter(|child| child.get_name().contains(&query)));
        list
    }

    fn choose_command(&mut self) {
        let Some(&selected) = self.choices().get(self.selected) else {
            return;
        };
        let configure = std::ptr::eq(selected, self.current());
        if !configure {
            self.path.push(selected);
        }
        self.query.clear();
        self.selected = 0;
        if configure || children(selected).next().is_none() {
            match form::load(selected, &[]) {
                Ok(fields) => {
                    self.selected = initial_field(&fields);
                    self.fields = Some(fields);
                }
                Err(error) => self.error = Some(error.into()),
            }
        }
    }

    fn back(&mut self) -> Step {
        self.answer = None;
        if self.batch.take().is_some() {
            self.editor = None;
            return Step::Stay;
        }
        if self.browsing.take().is_some()
            || self.editor.take().is_some()
            || self.approved.take().is_some()
        {
            return Step::Stay;
        }
        if !self.query.is_empty() {
            self.query.clear();
            self.selected = 0;
        } else if self.fields.is_some() && children(self.current()).next().is_some() {
            self.fields = None;
            self.selected = 0;
        } else if self.path.len() > self.initial_depth {
            self.fields = None;
            self.path.pop();
            self.selected = 0;
        } else {
            return Step::Cancel;
        }
        Step::Stay
    }

    fn quiet_output(&self) -> bool {
        self.fields
            .iter()
            .flatten()
            .any(|field| match field.arg.get_long() {
                Some("json" | "quiet" | "ids") => !field.values.is_empty(),
                Some("format") => field
                    .values
                    .iter()
                    .any(|value| matches!(value.as_str(), "json" | "opencode" | "opencode-json")),
                _ => false,
            })
    }

    fn review(&mut self) {
        let Some(fields) = &self.fields else { return };
        // Prefilled callback timeouts must be checked even when the editor
        // was skipped. A zero used to make it as far as the auth command.
        if let Some((index, error)) = fields
            .iter()
            .enumerate()
            .find_map(|(i, field)| Some((i, field.number_error(field.values.first()?)?)))
        {
            self.selected = index;
            self.error = Some(error.into());
            return;
        }
        match form::review(&self.path, fields) {
            Err(message) => {
                // A prefilled value was parsed leniently to allow corrections.
                // Point at it only after the real CLI has refused the command.
                if let Some(index) = fields.iter().position(|field| {
                    field.max_count() && field.values.iter().any(|value| !form::valid_count(value))
                }) {
                    self.selected = index;
                    self.error = Some(form::COUNT_ERROR.into());
                } else {
                    self.error = Some(message);
                }
            }
            Ok(cli) => {
                if let Err(issue) = validate_review(&cli) {
                    if let Some(index) = fields
                        .iter()
                        .position(|field| field.arg.get_id().as_str() == issue.field)
                    {
                        self.selected = index;
                    }
                    self.error = Some(issue.message.into());
                    return;
                }
                self.approved = Some(Box::new(cli));
                self.answer = None;
                self.scroll = 0;
                // Confirmation is unavailable until the first preview draw.
                self.last_scroll = usize::MAX;
            }
        }
    }

    fn edit(&mut self, append: bool) {
        let Some(field) = self
            .fields
            .as_mut()
            .and_then(|fields| fields.get_mut(self.selected))
        else {
            self.review();
            return;
        };
        if field.switch() {
            if field.values.is_empty() {
                field.set(0, String::new());
            } else {
                field.remove();
            }
            return;
        }
        let index = if append && field.repeatable() {
            field.values.len()
        } else {
            field.selected
        };
        let value = field
            .values
            .get(index)
            .map(String::as_str)
            .or_else(|| field.number_default())
            .unwrap_or_default()
            .to_owned();
        self.editor = Some(Editor {
            field: self.selected,
            index,
            cursor: value.len(),
            max_count: field.max_count(),
            value,
        });
    }

    fn count_key(&mut self, key: KeyEvent) {
        let Some(batch) = self.batch.as_mut() else {
            return;
        };
        if !key.modifiers.is_empty() {
            return;
        }
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => batch.count = batch.count.saturating_sub(1),
            KeyCode::Up | KeyCode::Char('k') => batch.count = (batch.count + 1).min(BATCH_LIMIT),
            KeyCode::Home => batch.count = 1,
            KeyCode::End => batch.count = BATCH_LIMIT,
            KeyCode::Enter if batch.count == 0 => {
                self.error = Some("Count must be greater than or equal to 1.".into());
            }
            KeyCode::Enter => self.edit(true),
            _ => {}
        }
    }

    fn edit_key(&mut self, key: KeyEvent) {
        let Some(edit) = &mut self.editor else { return };
        let Some(field) = self
            .fields
            .as_mut()
            .and_then(|fields| fields.get_mut(edit.field))
        else {
            return;
        };
        match key.code {
            KeyCode::Enter => {
                if edit.max_count && !form::valid_count(&edit.value) {
                    self.error = Some(form::COUNT_ERROR.into());
                    return;
                }
                if edit.value.is_empty() && field.number_default().is_some() {
                    // Keep the default implicit. The final review and the
                    // command parser must agree that no override is set.
                    field.remove();
                    self.editor = None;
                    return;
                }
                if let Some(error) = field.number_error(&edit.value) {
                    self.error = Some(error.into());
                    return;
                }
                if edit.value.is_empty() && !field.optional_value() {
                    self.error = Some(
                        if field.arg.is_required_set() {
                            "Required. Enter a value or press Esc to go back."
                        } else {
                            "Enter a value, or press Esc and Delete to clear the field."
                        }
                        .into(),
                    );
                    return;
                }
                if !(field.choices.is_empty()
                    || field.editor_choice(&edit.value).is_some()
                    || (field.optional_value() && edit.value.is_empty()))
                {
                    self.error = Some("Use ↑ or ↓ to choose an available value.".into());
                    return;
                }
                let value = std::mem::take(&mut edit.value);
                if let Some(batch) = &mut self.batch {
                    batch.entries.push(value);
                    if batch.entries.len() < batch.count {
                        edit.index += 1;
                        edit.cursor = 0;
                        return;
                    }
                    field.values.append(&mut batch.entries);
                    field.selected = edit.index;
                    self.batch = None;
                } else {
                    field.set(edit.index, value);
                }
                self.editor = None;
            }
            KeyCode::Tab | KeyCode::Down | KeyCode::Up | KeyCode::BackTab
                if !field.choices.is_empty() =>
            {
                let backwards = matches!(key.code, KeyCode::BackTab | KeyCode::Up);
                let n = field.choices.len();
                let index = field.editor_choice(&edit.value).map_or(
                    if backwards { n - 1 } else { 0 },
                    |i| {
                        if backwards {
                            (i + n - 1) % n
                        } else {
                            (i + 1) % n
                        }
                    },
                );
                edit.value = field.choices[index].clone();
                edit.cursor = edit.value.len();
            }
            KeyCode::Home => edit.cursor = 0,
            KeyCode::End => edit.cursor = edit.value.len(),
            KeyCode::Left => edit.cursor = edit.left(),
            KeyCode::Right => edit.cursor = edit.right(),
            KeyCode::Backspace if edit.cursor > 0 => {
                let prev = edit.left();
                edit.value.drain(prev..edit.cursor);
                edit.cursor = prev;
            }
            KeyCode::Delete if edit.cursor < edit.value.len() => {
                edit.value.remove(edit.cursor);
            }
            KeyCode::Char(ch) if key.modifiers == KeyModifiers::CONTROL => {
                match ch.to_ascii_lowercase() {
                    'a' => edit.cursor = 0,
                    'e' => edit.cursor = edit.value.len(),
                    'b' => edit.cursor = edit.left(),
                    'f' => edit.cursor = edit.right(),
                    'k' => edit.value.truncate(edit.cursor),
                    'w' => edit.delete_word_left(),
                    'u' => {
                        edit.value.clear();
                        edit.cursor = 0;
                    }
                    _ => {}
                }
            }
            KeyCode::Char(ch) if printable(key) => {
                if !edit.insert(&ch.to_string()) {
                    self.input_error();
                }
            }
            _ => {}
        }
    }

    fn input_error(&mut self) {
        let message = if self.editor.as_ref().is_some_and(|edit| edit.max_count) {
            form::COUNT_ERROR
        } else {
            "Input rejected. Use plain text up to 16 KiB per value."
        };
        self.error = Some(message.into());
    }

    // An event already waiting before the review is painted cannot
    // authorize that review. Keep refusals and discard the rest, including
    // any queued arrow choice that could otherwise arm a later Enter.
    fn queued_review_event(&mut self, event: Event) -> Step {
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Release => return Step::Stay,
            Event::Key(key)
                if key.code == KeyCode::Esc
                    || printable(key) && matches!(key.code, KeyCode::Char('n' | 'N'))
                    || key.modifiers == KeyModifiers::CONTROL
                        && matches!(key.code, KeyCode::Char('c' | 'C' | 'd' | 'D')) =>
            {
                return self.handle(Event::Key(key));
            }
            Event::Paste(text) => drop(zeroize::Zeroizing::new(text)),
            Event::FocusGained => return Step::Stay,
            _ => {}
        }
        self.answer = None;
        self.error = Some("Early input ignored. Review before confirming.".into());
        Step::Stay
    }

    fn handle(&mut self, event: Event) -> Step {
        if matches!(
            event,
            Event::Paste(_) | Event::Resize(..) | Event::FocusLost | Event::Mouse(_)
        ) {
            self.answer = None;
        }
        if let Event::Paste(text) = event {
            if self.too_small {
                return Step::Stay;
            }
            if let Some(edit) = &mut self.editor {
                self.error = None;
                if !edit.insert(&text.replace("\r\n", "\n")) {
                    self.input_error();
                }
            }
            return Step::Stay;
        }
        let Event::Key(key) = event else {
            return Step::Stay;
        };
        if key.kind == KeyEventKind::Release {
            return Step::Stay;
        }
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if ctrl && matches!(key.code, KeyCode::Char('c' | 'C' | 'd' | 'D')) {
            return Step::Cancel;
        }
        if key.code == KeyCode::Esc {
            return if key.kind == KeyEventKind::Press {
                self.error = None;
                self.back()
            } else {
                Step::Stay
            };
        }
        if self.too_small {
            return Step::Stay;
        }
        if key.kind == KeyEventKind::Repeat && matches!(key.code, KeyCode::Enter | KeyCode::F(10)) {
            self.answer = None;
            return Step::Stay;
        }
        // Resizes and release events must not dismiss validation feedback.
        self.error = None;
        if self.approved.is_some() {
            let previous = self.answer.take();
            let choose = key.kind == KeyEventKind::Press
                && key.modifiers.is_empty()
                && self.scroll == self.last_scroll;
            match key.code {
                KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l') if choose => {
                    // An initial flip selects No. Only a deliberate second
                    // flip can make Enter affirmative.
                    self.answer = Some(ReviewAnswer {
                        run: previous.is_some_and(|a| !a.run && a.shown.is_some()),
                        shown: None,
                    });
                }
                KeyCode::Enter if choose => {
                    if let Some(answer) = previous.filter(|a| a.shown.is_some()) {
                        return if answer.run {
                            Step::Execute
                        } else {
                            Step::Cancel
                        };
                    }
                }
                KeyCode::Char('y' | 'Y') if printable(key) && key.kind == KeyEventKind::Press => {
                    if self.scroll < self.last_scroll {
                        self.error = Some("Review the remaining lines before running.".into());
                    } else {
                        return Step::Execute;
                    }
                }
                KeyCode::Char('n' | 'N') if printable(key) => return Step::Cancel,
                _ => navigate(key, &mut self.scroll, self.last_scroll, self.page_size),
            }
        } else if self.editor.is_some() {
            self.edit_key(key);
        } else if self.batch.is_some() {
            self.count_key(key);
        } else if let Some(fields) = &mut self.fields {
            let mut key = key;
            if key.modifiers.is_empty() {
                key.code = match key.code {
                    KeyCode::Char('j') => KeyCode::Down,
                    KeyCode::Char('k') => KeyCode::Up,
                    code => code,
                };
            }
            if let Some(index) = &mut self.browsing {
                if let Some(field) = fields.get_mut(self.selected).filter(|f| f.browsable()) {
                    if key.code == KeyCode::Enter {
                        if !self.choice_clipped && key.modifiers.is_empty() {
                            field.save_choice(*index);
                            self.browsing = None;
                        }
                    } else {
                        let before = *index;
                        select_row(key, index, field.choices.len() - 1, self.page_size);
                        // Don't accept a row which hasn't been drawn yet.
                        self.choice_clipped |= *index != before;
                    }
                }
                return Step::Stay;
            }
            match key.code {
                KeyCode::Char('n' | 'N')
                    if ctrl
                        && key.kind == KeyEventKind::Press
                        && !self.choice_clipped
                        && fields.get(self.selected).is_some_and(Field::repeatable) =>
                {
                    self.batch = Some(Batch {
                        count: 1,
                        entries: Vec::new(),
                    });
                }
                // These shortcuts only start a local, empty number edit.
                // They cannot change a prefilled value or accept a review.
                KeyCode::Char(ch @ ('0'..='9' | 'y' | 'Y'))
                    if key.kind == KeyEventKind::Press
                        && key.modifiers.is_empty()
                        && !self.choice_clipped
                        && fields.get(self.selected).is_some_and(Field::empty_count) =>
                {
                    self.edit(false);
                    if ch.is_ascii_digit() {
                        self.edit_key(key);
                    }
                }
                KeyCode::F(10) => self.review(),
                KeyCode::Char(' ')
                    if !self.choice_clipped
                        && key.modifiers.is_empty()
                        && fields.get(self.selected).is_some_and(Field::browsable) =>
                {
                    self.browsing = fields.get(self.selected).map(Field::initial_choice);
                    self.choice_clipped = true;
                }
                KeyCode::Char('r' | 'R') if ctrl => self.review(),
                KeyCode::Enter | KeyCode::Char(' ') if !self.choice_clipped => self.edit(false),
                KeyCode::Char('+') if !self.choice_clipped => self.edit(true),
                KeyCode::Delete | KeyCode::Backspace if !self.choice_clipped => {
                    if let Some(field) = fields.get_mut(self.selected) {
                        field.remove();
                    }
                }
                KeyCode::Left | KeyCode::Right => {
                    if let Some(field) = fields.get_mut(self.selected) {
                        field.selected = if key.code == KeyCode::Left {
                            field.selected.saturating_sub(1)
                        } else {
                            (field.selected + 1).min(field.values.len().saturating_sub(1))
                        };
                    }
                }
                _ => select_row(key, &mut self.selected, fields.len(), self.page_size),
            }
        } else {
            let last = self.choices().len().saturating_sub(1);
            match key.code {
                KeyCode::Enter => self.choose_command(),
                KeyCode::Backspace => {
                    self.query.pop();
                    self.selected = 0;
                }
                KeyCode::Char(ch)
                    if printable(key) && ch.is_ascii_graphic() && self.query.len() < 64 =>
                {
                    self.query.push(ch);
                    self.selected = 0;
                }
                _ => select_row(key, &mut self.selected, last, self.page_size),
            }
        }
        Step::Stay
    }
}

fn printable(key: KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
}

// Only selectable lists wrap. A review is a document, so Up on its
// first line cannot jump to the end and enable confirmation.
fn select_row(key: KeyEvent, at: &mut usize, last: usize, page: usize) {
    match key.code {
        KeyCode::Up if *at == 0 => *at = last,
        KeyCode::Down if *at == last => *at = 0,
        _ => navigate(key, at, last, page),
    }
}

fn navigate(key: KeyEvent, at: &mut usize, last: usize, page: usize) {
    *at = match key.code {
        KeyCode::Home => 0,
        KeyCode::End => last,
        KeyCode::Up | KeyCode::BackTab => at.saturating_sub(1),
        KeyCode::Down | KeyCode::Tab => at.saturating_add(1).min(last),
        KeyCode::PageUp => at.saturating_sub(page),
        KeyCode::PageDown => at.saturating_add(page).min(last),
        _ => *at,
    }
}

#[cfg(test)]
mod tests;
