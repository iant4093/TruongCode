//! Slash-command registry and `@file` fuzzy completion.
//!
//! Everything in this module is deterministic and terminal-free so it can be
//! unit-tested directly:
//!
//! * [`BuiltinCommand`] / [`SlashCommand`] describe the built-in palette
//!   (`/plan`, `/build`, `/compact`, `/undo`, `/clear`, `/model`, `/sessions`)
//!   plus any user/project `.opencode/commands/*.md` templates loaded by
//!   `opencode-integrations`;
//! * [`fuzzy_match`] and [`filter_files`] implement the `@file` subsequence
//!   matcher and ranking;
//! * [`list_workspace_files`] walks the workspace through the `ignore` crate so
//!   `.gitignore` / hidden-file rules are respected.

use std::collections::BTreeMap;
use std::path::Path;

use opencode_integrations::config::CommandDefinition;

/// Upper bound on workspace files indexed for `@file` completion.
pub const MAX_WORKSPACE_FILES: usize = 200;

/// Upper bound on items shown in one completion popup.
pub const MAX_COMPLETION_ITEMS: usize = 8;

/// Built-in slash commands, in palette display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinCommand {
    /// Switch the active session to read-only PLAN mode.
    Plan,
    /// Switch the active session back to BUILD mode.
    Build,
    /// Compact the current conversation context.
    Compact,
    /// Restore the latest snapshot for the current session.
    Undo,
    /// Start a fresh session and clear the transcript.
    Clear,
    /// Open the model picker.
    Model,
    /// Open the session switcher.
    Sessions,
}

impl BuiltinCommand {
    /// Every built-in command in palette order.
    pub const ALL: [BuiltinCommand; 7] = [
        BuiltinCommand::Plan,
        BuiltinCommand::Build,
        BuiltinCommand::Compact,
        BuiltinCommand::Undo,
        BuiltinCommand::Clear,
        BuiltinCommand::Model,
        BuiltinCommand::Sessions,
    ];

    /// Command name without the leading slash.
    pub const fn name(self) -> &'static str {
        match self {
            BuiltinCommand::Plan => "plan",
            BuiltinCommand::Build => "build",
            BuiltinCommand::Compact => "compact",
            BuiltinCommand::Undo => "undo",
            BuiltinCommand::Clear => "clear",
            BuiltinCommand::Model => "model",
            BuiltinCommand::Sessions => "sessions",
        }
    }

    /// One-line description shown in the palette and help overlay.
    pub const fn description(self) -> &'static str {
        match self {
            BuiltinCommand::Plan => "Switch to PLAN mode (read-only)",
            BuiltinCommand::Build => "Switch to BUILD mode",
            BuiltinCommand::Compact => "Compact the conversation context",
            BuiltinCommand::Undo => "Restore the latest snapshot",
            BuiltinCommand::Clear => "Start a fresh session and clear the transcript",
            BuiltinCommand::Model => "Switch the active model",
            BuiltinCommand::Sessions => "Browse and load saved sessions",
        }
    }
}

/// Where a slash command came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashCommandKind {
    /// A built-in command executed by the TUI.
    Builtin(BuiltinCommand),
    /// A user/project command template loaded from `.opencode/commands/*.md`.
    Custom,
}

/// One entry of the slash-command palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommand {
    /// Command name without the leading slash.
    pub name: String,
    /// One-line description.
    pub description: String,
    /// Built-in or custom template.
    pub kind: SlashCommandKind,
    /// Optional argument hint from frontmatter.
    pub hint: Option<String>,
    /// Prompt template body (custom commands only).
    pub template: Option<String>,
}

impl SlashCommand {
    /// Build a built-in command entry.
    pub fn builtin(command: BuiltinCommand) -> Self {
        Self {
            name: command.name().to_owned(),
            description: command.description().to_owned(),
            kind: SlashCommandKind::Builtin(command),
            hint: None,
            template: None,
        }
    }

    /// Build a custom command entry from a loaded `.opencode/commands` file.
    pub fn from_definition(definition: &CommandDefinition) -> Self {
        let description = definition
            .description
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "Custom command template".to_owned());
        Self {
            name: definition.name.clone(),
            description,
            kind: SlashCommandKind::Custom,
            hint: definition.argument_hint.clone(),
            template: Some(definition.body.clone()),
        }
    }

    /// Build a custom command entry from raw parts (used by tests and embeds).
    pub fn custom(
        name: impl Into<String>,
        description: impl Into<String>,
        template: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            kind: SlashCommandKind::Custom,
            hint: None,
            template: Some(template.into()),
        }
    }

    /// Whether this command is built in.
    pub fn is_builtin(&self) -> bool {
        matches!(self.kind, SlashCommandKind::Builtin(_))
    }
}

/// The seven built-in slash commands.
pub fn builtin_commands() -> Vec<SlashCommand> {
    BuiltinCommand::ALL
        .iter()
        .copied()
        .map(SlashCommand::builtin)
        .collect()
}

/// Build the full palette: built-ins first, then custom commands sorted by
/// name (the `BTreeMap` iteration order from the config loader).
pub fn collect_commands(commands: &BTreeMap<String, CommandDefinition>) -> Vec<SlashCommand> {
    let mut palette = builtin_commands();
    palette.extend(commands.values().map(SlashCommand::from_definition));
    palette
}

/// One fuzzy match: a quality score plus the matched char positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyMatch {
    /// Higher is a better match.
    pub score: i64,
    /// Char indices in the candidate that matched the query, in order.
    pub indices: Vec<usize>,
}

/// One ranked `@file` candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMatch {
    /// Workspace-relative path using `/` separators.
    pub path: String,
    /// Fuzzy score (higher is better).
    pub score: i64,
    /// Char indices in [`FileMatch::path`] that matched the query.
    pub indices: Vec<usize>,
}

/// Case-insensitive subsequence fuzzy matcher used by `@file` completion.
///
/// Returns `None` when `query` is not a subsequence of `candidate`. A match
/// scores consecutive characters, matches at the start of the candidate, and
/// matches right after a path separator or word separator higher, which makes
/// `tui.rs` rank `crates/tui/src/tui.rs` above scattered letter hits.
pub fn fuzzy_match(query: &str, candidate: &str) -> Option<FuzzyMatch> {
    if query.is_empty() {
        return Some(FuzzyMatch {
            score: 0,
            indices: Vec::new(),
        });
    }
    let query_chars: Vec<char> = query.chars().collect();
    let candidate_chars: Vec<char> = candidate.chars().collect();
    let mut indices = Vec::with_capacity(query_chars.len());
    let mut score: i64 = 0;
    let mut search_from = 0usize;
    let mut previous: Option<usize> = None;
    for wanted in &query_chars {
        let wanted_lower = wanted.to_ascii_lowercase();
        let mut preferred: Option<usize> = None;
        let mut boundary: Option<usize> = None;
        let mut first: Option<usize> = None;
        for (index, current) in candidate_chars.iter().enumerate().skip(search_from) {
            if current.to_ascii_lowercase() != wanted_lower {
                continue;
            }
            if first.is_none() {
                first = Some(index);
            }
            // Prefer a direct continuation of the previous match; for the
            // first query char prefer the very start of the candidate.
            let is_consecutive = match previous {
                Some(previous) => index == previous + 1,
                None => index == 0,
            };
            if is_consecutive {
                preferred = Some(index);
                break;
            }
            let at_boundary = index == 0
                || matches!(
                    candidate_chars[index - 1],
                    '/' | '\\' | '_' | '-' | '.' | ' ' | ':'
                );
            if at_boundary && boundary.is_none() {
                boundary = Some(index);
            }
        }
        let index = preferred.or(boundary).or(first)?;
        indices.push(index);
        score += 10;
        if *wanted == candidate_chars[index] {
            score += 2;
        }
        if index == 0 {
            score += 30;
        } else {
            let previous_char = candidate_chars[index - 1];
            if matches!(previous_char, '/' | '\\' | '_' | '-' | '.' | ' ' | ':') {
                score += 14;
            }
        }
        if let Some(previous) = previous {
            let gap = index.saturating_sub(previous + 1);
            if gap == 0 {
                score += 22;
            } else {
                score -= i64::try_from(gap).unwrap_or(i64::MAX).min(20);
            }
        }
        previous = Some(index);
        search_from = index + 1;
    }
    Some(FuzzyMatch { score, indices })
}

/// Filter and rank workspace files for an `@file` query.
///
/// An empty query keeps the configured file order and returns the first
/// `limit` entries. Non-empty queries are fuzzy-matched and sorted by score
/// (descending), then shorter path first, then lexical order for determinism.
pub fn filter_files(files: &[String], query: &str, limit: usize) -> Vec<FileMatch> {
    if limit == 0 {
        return Vec::new();
    }
    if query.is_empty() {
        return files
            .iter()
            .take(limit)
            .map(|path| FileMatch {
                path: path.clone(),
                score: 0,
                indices: Vec::new(),
            })
            .collect();
    }
    let mut matches: Vec<FileMatch> = files
        .iter()
        .filter_map(|path| {
            fuzzy_match(query, path).map(|matched| FileMatch {
                path: path.clone(),
                score: matched.score,
                indices: matched.indices,
            })
        })
        .collect();
    matches.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.path.len().cmp(&right.path.len()))
            .then_with(|| left.path.cmp(&right.path))
    });
    matches.truncate(limit);
    matches
}

/// Filter slash commands by the text typed after `/`.
///
/// Returns indices into `commands`. An empty query returns every command in
/// palette order; a non-empty query fuzzy-matches the command name (and falls
/// back to a case-insensitive description substring match) sorted by quality.
pub fn filter_slash_commands(commands: &[SlashCommand], query: &str) -> Vec<usize> {
    if query.is_empty() {
        return (0..commands.len()).collect();
    }
    let needle = query.to_ascii_lowercase();
    let mut ranked: Vec<(usize, i64)> = Vec::new();
    for (index, command) in commands.iter().enumerate() {
        if let Some(matched) = fuzzy_match(query, &command.name) {
            ranked.push((index, matched.score));
        } else if command.description.to_ascii_lowercase().contains(&needle) {
            ranked.push((index, 0));
        }
    }
    ranked.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    ranked.into_iter().map(|(index, _)| index).collect()
}

/// Walk `root` with the `ignore` crate and return up to `limit` workspace
/// files as normalized (`/`) relative paths.
///
/// Hidden files, `.gitignore`/`.git/info/exclude`/global ignore rules are
/// honoured (`require_git(false)` keeps `.gitignore` working in non-Git
/// folders too). Walk errors are logged at debug level and skipped; listing
/// never fails or panics.
pub fn list_workspace_files(root: &Path, limit: usize) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let mut files: Vec<String> = Vec::new();
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(true)
        .parents(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .ignore(true)
        .require_git(false)
        .follow_links(false);
    for entry in builder.build() {
        match entry {
            Ok(entry) => {
                let is_file = entry.file_type().is_some_and(|kind| kind.is_file());
                if !is_file {
                    continue;
                }
                if let Ok(relative) = entry.path().strip_prefix(root) {
                    let normalized = opencode_core::normalize_path(relative);
                    if !normalized.is_empty() {
                        files.push(normalized);
                    }
                }
            }
            Err(error) => {
                tracing::debug!(%error, "skipping workspace entry for @file completion");
            }
        }
    }
    files.sort();
    if files.len() > limit {
        files.truncate(limit);
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_match_accepts_subsequences_in_order_only() {
        let matched = fuzzy_match("main", "crates/tui/src/main.rs");
        assert!(matched.is_some(), "subsequence should match");
        let matched = fuzzy_match("tui", "crates/tui/src/tui.rs");
        assert!(matched.is_some());
        assert!(fuzzy_match("inam", "crates/tui/src/main.rs").is_none());
        assert!(fuzzy_match("", "anything").is_some());
    }

    #[test]
    fn fuzzy_scores_prefer_contiguous_and_path_boundary_hits() {
        let scattered = fuzzy_match("tui", "this/under/inside").map(|m| m.score);
        let contiguous = fuzzy_match("tui", "crates/tui/src/tui.rs").map(|m| m.score);
        let both = fuzzy_match("tui", "crates/tui/src/tui/main.rs").map(|m| m.score);
        assert!(both > scattered, "scattered score should be worse");
        assert!(contiguous > scattered, "contiguous score should be better");
        let direct = fuzzy_match("tui", "tui/main.rs").map(|m| m.score);
        let nested = fuzzy_match("tui", "crates/tui/main.rs").map(|m| m.score);
        assert!(direct > nested, "start-of-path bonus should win");
    }

    #[test]
    fn filter_files_ranks_and_limits() {
        let files: Vec<String> = [
            "crates/tui/src/tui.rs",
            "src/main.rs",
            "README.md",
            "crates/tui/src/main.rs",
            "crates/tui/src/render.rs",
        ]
        .iter()
        .map(|path| (*path).to_owned())
        .collect();
        let matches = filter_files(&files, "tui", 10);
        assert!(matches.iter().any(|m| m.path == "crates/tui/src/tui.rs"));
        assert!(matches.iter().all(|m| m.path.contains('t')));
        let main = filter_files(&files, "main", 2);
        assert_eq!(main.len(), 2);
        assert!(
            main.iter().any(|m| m.path == "src/main.rs"),
            "short path should rank first: {main:?}"
        );
        assert!(filter_files(&files, "zzzz", 10).is_empty());
        assert_eq!(filter_files(&files, "", 2).len(), 2);
        assert_eq!(filter_files(&files, "tui", 1).len(), 1);
        assert!(filter_files(&files, "tui", 0).is_empty());
    }

    #[test]
    fn fuzzy_match_indices_point_at_matched_chars() {
        let matched = fuzzy_match("tm", "tui/main.rs").expect("match");
        assert_eq!(matched.indices, vec![0, 4]);
        let matched = fuzzy_match("M", "main.rs").expect("case-insensitive match");
        assert_eq!(matched.indices, vec![0]);
    }

    #[test]
    fn builtin_palette_has_the_documented_commands_in_order() {
        let palette = builtin_commands();
        let names: Vec<&str> = palette
            .iter()
            .map(|command| command.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["plan", "build", "compact", "undo", "clear", "model", "sessions"]
        );
        assert!(palette.iter().all(SlashCommand::is_builtin));
    }

    #[test]
    fn slash_filter_finds_names_and_descriptions() {
        let palette = builtin_commands();
        let plan = filter_slash_commands(&palette, "pl");
        assert_eq!(plan.first().copied(), Some(0));
        assert!(filter_slash_commands(&palette, "zzz").is_empty());
        let session = filter_slash_commands(&palette, "session");
        assert!(session.contains(&6));
        let model = filter_slash_commands(&palette, "model");
        assert!(model.contains(&5));
        assert_eq!(filter_slash_commands(&palette, "").len(), 7);
    }

    #[test]
    fn custom_commands_are_appended_and_templates_kept() {
        let definition = CommandDefinition {
            name: "review".to_owned(),
            description: Some("Review the pending diff".to_owned()),
            argument_hint: Some("<focus>".to_owned()),
            body: "Review this diff carefully: $ARGUMENTS".to_owned(),
            path: std::path::PathBuf::from("/tmp/review.md"),
            scope: opencode_integrations::config::ConfigScope::Project,
        };
        let mut map = BTreeMap::new();
        map.insert(definition.name.clone(), definition);
        let palette = collect_commands(&map);
        assert_eq!(palette.len(), 8);
        let custom = palette.last().expect("custom command");
        assert_eq!(custom.name, "review");
        assert_eq!(custom.description, "Review the pending diff");
        assert_eq!(custom.hint.as_deref(), Some("<focus>"));
        assert_eq!(
            custom.template.as_deref(),
            Some("Review this diff carefully: $ARGUMENTS")
        );
        assert!(!custom.is_builtin());
    }

    #[test]
    fn workspace_file_listing_respects_gitignore_and_limit() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path();
        std::fs::create_dir_all(root.join("src")).expect("mkdir src");
        std::fs::create_dir_all(root.join("target")).expect("mkdir target");
        std::fs::write(root.join("src/main.rs"), "fn main() {}").expect("write");
        std::fs::write(root.join("src/lib.rs"), "").expect("write");
        std::fs::write(root.join("README.md"), "").expect("write");
        std::fs::write(root.join("target/ignored.txt"), "").expect("write");
        std::fs::write(root.join(".gitignore"), "target/\n").expect("write gitignore");
        let files = list_workspace_files(root, MAX_WORKSPACE_FILES);
        assert!(files.contains(&"src/main.rs".to_owned()));
        assert!(files.contains(&"src/lib.rs".to_owned()));
        assert!(files.contains(&"README.md".to_owned()));
        assert!(!files.iter().any(|path| path.starts_with("target/")));
        assert!(!files.iter().any(|path| path.contains(".gitignore")));
        let limited = list_workspace_files(root, 1);
        assert_eq!(limited.len(), 1);
        assert!(list_workspace_files(root, 0).is_empty());
    }
}
