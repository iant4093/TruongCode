//! `.gitignore`-aware grep tool (owned by T1.B2).
//!
//! Content search is done in-process with `ignore` traversal, `grep-regex`
//! matching and `grep-searcher` scanning; no shell `rg` subprocess is spawned.

use std::io;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use globset::{GlobBuilder, GlobMatcher};
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkMatch};
use ignore::WalkBuilder;
use opencode_core::{
    normalize_path, PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::path_guard::guard_workspace_path;

/// Maximum number of matching lines returned by one `grep` call.
const MAX_GREP_MATCHES: usize = 100;

/// Longest matched line preview, in Unicode scalar values, before the ellipsis.
const MAX_LINE_CHARS: usize = 500;

/// Marker appended to a matched line that was cut at [`MAX_LINE_CHARS`].
const LINE_ELLIPSIS: char = '…';

/// Search file contents for a regular expression.
#[derive(Debug, Default, Clone, Copy)]
pub struct GrepTool;

impl GrepTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Deserialize)]
struct GrepArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    include: Option<String>,
}

#[async_trait]
impl Tool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "Search file contents using a regular expression. Respects .gitignore and skips binary files. \
             Returns `path:line: content` for each matching line.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Regular expression to match against file contents."
                    },
                    "path": {
                        "type": "string",
                        "description": "File or directory to search. Defaults to \".\" (the working directory)."
                    },
                    "include": {
                        "type": "string",
                        "description": "Optional glob filter for file names or paths (for example \"*.rs\" or \"src/**/*.ts\")."
                    }
                },
                "required": ["pattern"]
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Grep)
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let args: GrepArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;

        let matcher = RegexMatcherBuilder::new()
            .build(&args.pattern)
            .map_err(|error| {
                ToolError::InvalidInput(format!(
                    "invalid regex pattern `{}`: {error}",
                    args.pattern
                ))
            })?;

        let include = match args.include.as_deref() {
            Some(pattern) => Some(IncludeFilter::new(pattern)?),
            None => None,
        };

        let guarded = guard_workspace_path(ctx, args.path.as_deref().unwrap_or("."))?;
        let root = guarded.logical;
        ctx.check_permission(PermissionAction::Grep, normalize_path(&root))
            .await?;

        let root_display = display_path(&root, &ctx.working_dir);
        let metadata = std::fs::metadata(&root).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => {
                ToolError::NotFound(format!("search path does not exist: {root_display}"))
            }
            _ => ToolError::Io(format!(
                "failed to read metadata for {root_display}: {error}"
            )),
        })?;

        let files = if metadata.is_file() {
            vec![root.clone()]
        } else if metadata.is_dir() {
            let walker = WalkBuilder::new(&root)
                .hidden(true)
                .git_ignore(true)
                .git_global(false)
                .git_exclude(true)
                .ignore(true)
                .parents(true)
                .require_git(false)
                .follow_links(false)
                .build();
            let mut files: Vec<PathBuf> = walker
                .flatten()
                .filter(|entry| entry.depth() > 0)
                .filter(|entry| {
                    entry
                        .file_type()
                        .is_some_and(|file_type| file_type.is_file())
                })
                .map(|entry| entry.path().to_path_buf())
                .collect();
            // Deterministic output: walk order depends on directory iteration.
            files.sort_by_key(|path| display_path(path, &ctx.working_dir));
            files
        } else {
            return Err(ToolError::InvalidInput(format!(
                "search path is not a file or directory: {root_display}"
            )));
        };

        let mut searcher = SearcherBuilder::new()
            .binary_detection(BinaryDetection::quit(0))
            .line_number(true)
            .build();

        let mut matches: Vec<GrepMatch> = Vec::new();
        let mut truncated = false;
        'files: for file in &files {
            if let Some(include) = &include {
                let candidate = include_candidate(file, &root);
                if !include.matches(candidate) {
                    continue;
                }
            }
            let remaining = MAX_GREP_MATCHES.saturating_sub(matches.len());
            let mut collector = MatchCollector {
                display_path: display_path(file, &ctx.working_dir),
                matches: Vec::new(),
                limit: remaining,
                overflow: false,
                binary: false,
            };
            searcher
                .search_path(&matcher, file, &mut collector)
                .map_err(|error| {
                    ToolError::Io(format!(
                        "failed to search {}: {error}",
                        display_path(file, &ctx.working_dir)
                    ))
                })?;
            if collector.binary {
                continue;
            }
            let overflow = collector.overflow;
            matches.extend(collector.matches);
            if overflow {
                truncated = true;
                break 'files;
            }
        }

        let count = matches.len();
        let mut content = if matches.is_empty() {
            "No matches found".to_owned()
        } else {
            matches
                .iter()
                .map(|found| format!("{}:{}: {}", found.path, found.line, found.text))
                .collect::<Vec<_>>()
                .join("\n")
        };
        if truncated {
            content.push('\n');
            content.push_str(&format!(
                "(Results are truncated: showing first {MAX_GREP_MATCHES} matches. \
                 Consider using a more specific path or pattern.)"
            ));
        }

        Ok(ToolOutput {
            content,
            diff: None,
            metadata: json!({ "count": count, "truncated": truncated }),
            truncated,
            images: Vec::new(),
        })
    }
}

/// One matching line, already rendered to the model-facing shape.
struct GrepMatch {
    path: String,
    line: u64,
    text: String,
}

/// Per-file `grep-searcher` sink. Binary files discard everything collected
/// for that file; matches are bounded so a huge file cannot grow the list past
/// the global cap.
struct MatchCollector {
    display_path: String,
    matches: Vec<GrepMatch>,
    /// How many more matches the caller is willing to accept.
    limit: usize,
    /// Set when another match existed beyond `limit`.
    overflow: bool,
    binary: bool,
}

impl Sink for MatchCollector {
    type Error = io::Error;

    fn matched(&mut self, _searcher: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, io::Error> {
        if self.matches.len() >= self.limit {
            self.overflow = true;
            return Ok(false);
        }
        let line = mat.line_number().unwrap_or(0);
        let raw = String::from_utf8_lossy(mat.bytes());
        let text = raw.trim_end_matches(['\r', '\n']);
        self.matches.push(GrepMatch {
            path: self.display_path.clone(),
            line,
            text: truncate_line(text),
        });
        Ok(true)
    }

    fn binary_data(
        &mut self,
        _searcher: &Searcher,
        _binary_byte_offset: u64,
    ) -> Result<bool, io::Error> {
        self.binary = true;
        Ok(false)
    }
}

/// Cut a matched line preview to [`MAX_LINE_CHARS`] scalar values on a char
/// boundary and mark the cut with an ellipsis.
fn truncate_line(text: &str) -> String {
    if text.chars().count() <= MAX_LINE_CHARS {
        return text.to_owned();
    }
    let mut preview: String = text.chars().take(MAX_LINE_CHARS).collect();
    preview.push(LINE_ELLIPSIS);
    preview
}

/// Optional `include` glob: a pattern without `/` matches the file name at any
/// depth, while a pattern with `/` matches the path relative to the search root.
struct IncludeFilter {
    matcher: GlobMatcher,
    basename_only: bool,
}

impl IncludeFilter {
    fn new(pattern: &str) -> Result<Self, ToolError> {
        let glob = GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .map_err(|error| {
                ToolError::InvalidInput(format!("invalid include glob `{pattern}`: {error}"))
            })?;
        let basename_only = !pattern.contains('/') && !pattern.contains('\\');
        Ok(Self {
            matcher: glob.compile_matcher(),
            basename_only,
        })
    }

    fn matches(&self, candidate: &Path) -> bool {
        if self.basename_only {
            candidate
                .file_name()
                .is_some_and(|name| self.matcher.is_match(Path::new(name)))
        } else {
            self.matcher.is_match(candidate)
        }
    }
}

/// Path passed to the `include` filter. Files below a directory root are
/// matched relative to that root; a single-file root matches by its own name.
fn include_candidate<'a>(path: &'a Path, root: &Path) -> &'a Path {
    match path.strip_prefix(root) {
        Ok(relative) if !relative.as_os_str().is_empty() => relative,
        _ => path,
    }
}

/// Render a path for LLM-bound output with `/` separators: relative to the
/// working directory when it lives inside it, otherwise absolute.
fn display_path(path: &Path, working_dir: &Path) -> String {
    match path.strip_prefix(working_dir) {
        Ok(relative) if !relative.as_os_str().is_empty() => normalize_path(relative),
        Ok(_) => ".".to_owned(),
        Err(_) => normalize_path(path),
    }
}
