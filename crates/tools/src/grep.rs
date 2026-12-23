//! `.gitignore`-aware grep tool (owned by T1.B2).
//!
//! Content search is done in-process with `ignore` traversal, `grep-regex`
//! matching and `grep-searcher` scanning; no shell `rg` subprocess is spawned.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use globset::{GlobBuilder, GlobMatcher};
use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkMatch};
use opencode_core::{PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::file_io;
use crate::path_guard::guard_workspace_path;
use crate::search::{self, display_path};

mod context;
use context::{Snippets, Surrounding, MAX_CONTEXT};

/// Maximum number of matching lines returned by one `grep` call.
const MAX_GREP_MATCHES: usize = 100;

/// Preview widths count Unicode scalar values, excluding markers.
const DEFAULT_LINE_CHARS: usize = 500;
const MAX_LINE_CHARS: usize = 2_000;
const MAX_SUBMATCHES: usize = 100;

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
    literal: bool,
    #[serde(alias = "caseSensitive")]
    case_sensitive: Option<bool>,
    #[serde(alias = "maxLineChars")]
    max_line_chars: Option<usize>,
    context: Option<usize>,
    #[serde(alias = "beforeContext")]
    before_context: Option<usize>,
    #[serde(alias = "afterContext")]
    after_context: Option<usize>,
    #[serde(default)]
    output_mode: OutputMode,
    #[serde(default)]
    path: Option<String>,
    #[serde(flatten)]
    options: search::Options,
    #[serde(default)]
    include: Option<String>,
}

#[derive(Debug, Default, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum OutputMode {
    #[default]
    Content,
    Files,
    Count,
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
                    "offset": {"type":"integer","minimum":1,"description":"First result to return (1-based)."},
                    "limit": {"type":"integer","minimum":1,"description":"Results per page, capped at 100."},
                    "hidden": {"type":"boolean","description":"Include hidden paths while respecting ignore rules. Defaults to false."},
                    "literal": {"type":"boolean","description":"Match the exact pattern, including characters such as | and *. Leave false to use a regular expression such as foo|bar to match either term."},
                    "case_sensitive":{"type":"boolean","description":"Match case (default true)."},
                    "max_line_chars":{
                        "type":"integer","minimum":1,"maximum":MAX_LINE_CHARS,"default":DEFAULT_LINE_CHARS,
                        "description":"Preview characters per matching line. Long lines show the first match. Use next_offset to page large results."
                    },
                    "context":{"type":"integer","minimum":0,"maximum":MAX_CONTEXT,"description":"Show this many non-matching lines on both sides of a match (content only, default 0). Context uses path-line- text. Offset and limit count matches."},
                    "before_context":{"type":"integer","minimum":0,"maximum":MAX_CONTEXT,"description":"Lines to show before each match. Overrides context on this side."},
                    "after_context":{"type":"integer","minimum":0,"maximum":MAX_CONTEXT,"description":"Lines to show after each match. Overrides context on this side."},
                    "output_mode":{"type":"string","enum":["content","files","count"],"description":"Matching lines (default), file paths, or matching line counts per file. Offset and limit count matching lines or files, excluding context."},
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
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;

        if args.pattern.is_empty() {
            return Err(ToolError::InvalidInput(
                "Search pattern cannot be empty".into(),
            ));
        }
        let width = args.max_line_chars.unwrap_or(DEFAULT_LINE_CHARS);
        if !(1..=MAX_LINE_CHARS).contains(&width) {
            return Err(ToolError::InvalidInput(format!(
                "max_line_chars must be between 1 and {MAX_LINE_CHARS}"
            )));
        }
        let surrounding = Surrounding::new(&args)?;
        let matcher = RegexMatcherBuilder::new()
            // The sink reports one line at a time. Exclude LF from classes
            // such as \s and reject patterns that require a literal LF at
            // build time instead of reporting a misleading empty search.
            .line_terminator(Some(b'\n'))
            .multi_line(true)
            .fixed_strings(args.literal)
            .case_insensitive(!args.case_sensitive.unwrap_or(true))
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

        let page = args.options.page(MAX_GREP_MATCHES)?;
        let action = PermissionAction::Grep;
        search::run(ctx, action, args.path, move |guarded, ctx, filter| {
            let workspace = std::fs::canonicalize(&ctx.workspace_root)?;
            let root = guarded.logical.clone();
            let root_display = display_path(&root, &ctx.working_dir);
            let metadata = std::fs::metadata(&root).map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => {
                    ToolError::NotFound(format!("search path does not exist: {root_display}"))
                }
                _ => ToolError::Io(format!(
                    "failed to read metadata for {root_display}: {error}"
                )),
            })?;

            // Keep the existing global order, but exclude paths that could
            // never match before retaining and sorting the candidates.
            let mut files = Vec::new();
            let mut bytes: usize = 0;
            let mut candidate = |file: PathBuf| -> Result<(), ToolError> {
                if include
                    .as_ref()
                    .is_some_and(|rule| !rule.matches(include_candidate(&file, &root)))
                {
                    return Ok(());
                }
                let path = display_path(&file, &ctx.working_dir);
                bytes = bytes
                    .saturating_add(path.capacity())
                    .saturating_add(file.capacity())
                    .saturating_add(std::mem::size_of::<(String, PathBuf)>());
                if bytes > 64 * 1024 * 1024 {
                    return Err(ToolError::InvalidInput(
                        "Too many paths to search. Narrow the directory or include pattern.".into(),
                    ));
                }
                files.push((path, file));
                Ok(())
            };
            if metadata.is_file() {
                candidate(root.clone())?;
            } else if metadata.is_dir() {
                let walker = args.options.walker(&guarded, filter.clone()).build();
                for entry in walker.flatten() {
                    if ctx.cancel.is_cancelled() {
                        return Err(ToolError::Cancelled);
                    }
                    if entry.depth() > 0 && entry.file_type().is_some_and(|kind| kind.is_file()) {
                        candidate(entry.into_path())?;
                    }
                }
                files.sort_unstable_by(|left, right| {
                    left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1))
                });
            } else {
                return Err(ToolError::InvalidInput(format!(
                    "search path is not a file or directory: {root_display}"
                )));
            }

            let mut searcher = SearcherBuilder::new()
                .binary_detection(BinaryDetection::quit(0))
                .before_context(surrounding.before)
                .after_context(surrounding.after)
                .heap_limit(Some(file_io::FILE_LIMIT))
                .line_number(true)
                .build();

            let mut matches = Vec::new();
            let mut skip = page.offset - 1;
            let mut more = false;
            for (path, file) in files {
                if ctx.cancel.is_cancelled() {
                    return Err(ToolError::Cancelled);
                }
                // A directory traversal can outlive a rename. Recheck the
                // candidate immediately before opening it, including symlinks
                // introduced after the walk. Never open a substituted FIFO.
                let Some(input) = file.to_str() else { continue };
                let guarded = guard_workspace_path(&ctx, input)?;
                if filter.blocked(&guarded) || !guarded.canonical.is_file() {
                    continue;
                }
                let (source, version) = file_io::open_source(&workspace, &guarded.canonical)
                    .map_err(|e| ToolError::Io(format!("failed to open {path} for search: {e}")))?;
                let mut collector = MatchCollector {
                    matcher: &matcher,
                    width,
                    snippets: Snippets::new(surrounding),
                    skip,
                    remaining: page.limit - matches.len(),
                    seen: 0,
                    overflow: false,
                    binary: false,
                    mode: args.output_mode,
                    cancel: &ctx.cancel,
                };
                // Bound append-only files to their original length. Checking
                // at the reader also interrupts files with no matching lines.
                let scan = searcher.search_reader(
                    &matcher,
                    Interruptible {
                        read: (&source).take(version.len),
                        cancel: &ctx.cancel,
                    },
                    &mut collector,
                );
                if ctx.cancel.is_cancelled() {
                    return Err(ToolError::Cancelled);
                }
                scan.map_err(|e| {
                    ToolError::Io(format!(
                        "failed to search {path} (16 MiB search buffer): {e}"
                    ))
                })?;
                if collector.binary || collector.seen == 0 {
                    continue;
                }
                if !version.current(&workspace, &guarded.canonical)
                    || guard_workspace_path(&ctx, input)? != guarded
                    || filter.blocked(&guarded)
                {
                    return Err(ToolError::StaleFile(format!(
                        "Search source changed: {path}"
                    )));
                }
                match args.output_mode {
                    OutputMode::Content => {
                        skip = collector.skip;
                        matches.extend(collector.snippets.render(&path));
                        if collector.overflow {
                            more = true;
                            break;
                        }
                    }
                    mode => {
                        if skip > 0 {
                            skip -= 1;
                            continue;
                        }
                        if matches.len() == page.limit {
                            more = true;
                            break;
                        }
                        let row = if mode == OutputMode::Files {
                            path
                        } else {
                            format!("{path}: {}", collector.seen)
                        };
                        matches.push(row);
                    }
                }
            }
            page.finish_groups(matches, more, "No matches found", json!({}))
        })
        .await
    }
}

struct Interruptible<'a, R> {
    read: R,
    cancel: &'a tokio_util::sync::CancellationToken,
}

impl<R: Read> Read for Interruptible<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            // ErrorKind::Interrupted can be retried indefinitely by Read adapters.
            return Err(io::Error::other("search cancelled"));
        }
        let available = buffer.len().min(64 * 1024);
        self.read.read(&mut buffer[..available])
    }
}

// Roll back skipped rows as well as matches if the file proves binary.
struct MatchCollector<'a> {
    matcher: &'a RegexMatcher,
    width: usize,
    snippets: Snippets,
    skip: usize,
    remaining: usize,
    seen: usize,
    overflow: bool,
    binary: bool,
    mode: OutputMode,
    cancel: &'a tokio_util::sync::CancellationToken,
}

impl Sink for MatchCollector<'_> {
    type Error = io::Error;

    fn matched(&mut self, _searcher: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, io::Error> {
        if self.cancel.is_cancelled() {
            return Ok(false);
        }
        self.seen += 1;
        if self.mode != OutputMode::Content {
            return Ok(true);
        }
        if self.skip > 0 {
            self.skip -= 1;
            return Ok(true);
        }
        if self.snippets.len() >= self.remaining {
            self.overflow = true;
            // A NUL in a later chunk invalidates the entire file including
            // the offset. Continue streaming without retaining more output.
            return Ok(true);
        }
        let number = mat.line_number().unwrap_or(0);
        let raw = String::from_utf8_lossy(mat.bytes());
        let text = truncate_line(raw.trim_end_matches(['\r', '\n']), self.matcher, self.width);
        self.snippets.hit(number, text);
        Ok(true)
    }

    fn context(&mut self, _searcher: &Searcher, line: &SinkContext<'_>) -> io::Result<bool> {
        if self.cancel.is_cancelled() {
            return Ok(false);
        }
        if self.mode == OutputMode::Content && !self.overflow && self.skip == 0 {
            self.snippets
                .context(line.line_number().unwrap_or(0), line.bytes(), self.width);
        }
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

/// Only run a second match on long lines. Keep a visible prefix for
/// early hits and shift the window for late hits, preserving the matching
/// text even in generated files containing thousands of characters per line.
fn truncate_line(text: &str, matcher: &RegexMatcher, limit: usize) -> String {
    let Some((prefix_end, _)) = text.char_indices().nth(limit) else {
        return text.to_owned();
    };
    // Count only for clipped lines, and bound work on repetitive data.
    let mut hits = Vec::new();
    let _ = matcher.find_iter(text.as_bytes(), |hit| {
        hits.push(hit);
        hits.len() < MAX_SUBMATCHES
    });
    let first = hits.first();
    let mut start = 0;
    if let Some(hit) = first.filter(|hit| hit.end() > prefix_end || hit.start() >= prefix_end) {
        let at = text.floor_char_boundary(hit.start());
        let end = text.ceil_char_boundary(hit.end());
        let width = text[at..end].chars().take(limit).count();
        let remaining = limit - width;
        let following = text[end..].chars().take(remaining).count();
        let before = (remaining - following).max(remaining / 2);
        start = if before == 0 {
            at
        } else {
            text[..at]
                .char_indices()
                .rev()
                .nth(before - 1)
                .map_or(0, |(i, _)| i)
        };
    }
    let end = text[start..]
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(offset, _)| start + offset);
    let mut preview = String::new();
    if hits.len() > 1 {
        let hidden = hits
            .iter()
            .filter(|hit| hit.start() < start || hit.end() > end)
            .count();
        let suffix = if hits.len() == MAX_SUBMATCHES {
            "+"
        } else {
            ""
        };
        preview = if hidden > 0 {
            format!(
                "[{}{suffix} matches, {hidden}{suffix} outside preview] ",
                hits.len()
            )
        } else {
            format!("[{}{suffix} matches] ", hits.len())
        };
    }
    if start > 0 {
        preview.push(LINE_ELLIPSIS);
    }
    preview.push_str(&text[start..end]);
    if end < text.len() {
        preview.push(LINE_ELLIPSIS);
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn grep_reader_stops_between_chunks_even_without_any_matches() {
        let token = CancellationToken::new();
        let mut reader = Interruptible {
            read: std::io::repeat(b'x'),
            cancel: &token,
        };
        let mut buffer = vec![0; 1024 * 1024];
        let bytes = reader.read(&mut buffer).unwrap();
        assert_eq!(bytes, 64 * 1024);
        token.cancel();
        assert!(reader.read(&mut buffer).is_err());
        assert_ne!(
            reader.read(&mut buffer).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }
}
