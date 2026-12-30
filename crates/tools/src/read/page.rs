//! Consecutive pages for the model. A normal tool spill would lose the
//! middle of the requested range and point outside the guarded workspace.

use crate::path_guard::{DenyFilter, GuardedPath};

use opencode_core::agent::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
use opencode_core::{PermissionAction, ToolContext, ToolError, ToolOutput};
use serde_json::json;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::sync::CancellationToken;

use super::read_error;

const BUFFER: usize = 64 * 1024;
// Reserve one line for a continuation with two decimal usize values.
const BODY_BYTES: usize = MAX_TOOL_OUTPUT_BYTES - 96;

/// Generated page structure for the optional directory-guidance pass.
/// Omission indices are relative to the source rows, excluding the notice.
/// Never parse either kind of marker from user-controlled text.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Layout {
    pub(super) notice_bytes: usize,
    pub(super) omitted: Vec<usize>,
}

impl Layout {
    pub(super) fn take(output: &mut ToolOutput) -> Self {
        output
            .metadata
            .as_object_mut()
            .and_then(|m| m.remove("read_page_layout"))
            .and_then(|layout| serde_json::from_value(layout).ok())
            .unwrap_or_default()
    }
}

struct Page {
    agent: bool,
    offset: usize,
    limit: usize,
    returned: usize,
    content: String,
    layout: Layout,
    full: bool,
}

impl Page {
    fn new(offset: usize, limit: usize, agent: bool) -> Self {
        Self {
            offset,
            limit,
            agent,
            returned: 0,
            content: String::new(),
            layout: Layout::default(),
            full: false,
        }
    }

    fn wants(&self, number: usize) -> bool {
        !self.full
            && number >= self.offset
            && self.returned < self.limit
            && (!self.agent
                || self.returned
                    < MAX_TOOL_OUTPUT_LINES - 1 - usize::from(self.layout.notice_bytes > 0))
    }

    // Never cut a line in the middle, including a potential secret that
    // still needs to pass through the runtime's redaction wrapper.
    fn push(&mut self, mut row: String) {
        let omitted =
            self.agent && row.len() + 1 > BODY_BYTES.saturating_sub(self.layout.notice_bytes);
        if omitted {
            let number = self.offset + self.returned;
            row = format!("{number}: [line too long for one page, omitted]");
        }
        if self.agent && self.content.len() + row.len() + 1 > BODY_BYTES {
            self.full = true;
            return;
        }
        if omitted {
            self.layout.omitted.push(self.returned);
        }
        self.content.push_str(&row);
        self.content.push('\n');
        self.returned += 1;
    }

    fn finish(mut self, path: &str, total: usize, directory: bool) -> ToolOutput {
        let next = self.offset.saturating_add(self.returned);
        let more = next <= total;
        let unit = if directory { "entries" } else { "lines" };
        if self.agent {
            if more {
                self.content.push_str(&format!(
                    "[{total} {unit} total. Continue with offset={next}]\n"
                ));
            } else if self.returned == 0 {
                self.content.push_str(&format!(
                    "[End of {}. {total} {unit} total.]\n",
                    if directory { "directory" } else { "file" }
                ));
            }
        }
        let truncated = more || !self.layout.omitted.is_empty();
        let mut metadata = json!({
            "path": path, "offset": self.offset, "limit": self.limit, "truncated": truncated
        });
        if directory {
            metadata["total_entries"] = json!(total);
            metadata["entries_returned"] = json!(self.returned);
        } else {
            metadata["total_lines"] = json!(total);
            metadata["lines_returned"] = json!(self.returned);
            metadata["lines_omitted"] = json!(self.layout.omitted.len());
            if self.layout.notice_bytes > 0 || !self.layout.omitted.is_empty() {
                metadata["read_page_layout"] = json!(self.layout);
            }
        }
        if more {
            metadata["next_offset"] = json!(next);
        }
        ToolOutput {
            content: self.content,
            metadata,
            truncated,
            diff: None,
            documents: Vec::new(),
            recordings: Vec::new(),
            images: Vec::new(),
        }
    }
}

/// Offset zero only applies to an already present, ordinary directory.
/// Keep filesystem identities across review, never an open listing. An
/// explicitly denied name must not reveal its kind through this fallback.
pub(super) fn first_directory(
    ctx: &ToolContext,
    guarded: &GuardedPath,
) -> Option<crate::search::Roots> {
    if DenyFilter::new(ctx, PermissionAction::Read)
        .ok()?
        .blocked(guarded)
    {
        return None;
    }
    let meta = guarded.canonical.symlink_metadata().ok()?;
    if !meta.is_dir() || crate::file_io::linked(&meta) {
        return None;
    }
    crate::search::Roots::inspect(ctx, guarded).ok()
}

pub(super) async fn directory(
    directory: &GuardedPath,
    target: &str,
    offset: i64,
    limit: usize,
    ctx: &ToolContext,
) -> Result<ToolOutput, ToolError> {
    let offset = usize::try_from(offset)
        .map_err(|_| {
            ToolError::InvalidInput(
                "Directory offsets start at 1. Negative offsets apply only to text files.".into(),
            )
        })?
        .max(1);
    let guarded = directory.clone();
    let worker = ctx.clone();
    let target = target.to_owned();
    let task = tokio::task::spawn_blocking(move || {
        directory_page(&guarded, &target, offset, limit, &worker)
    });
    tokio::select! {
        biased;
        _=ctx.cancel.cancelled()=>Err(ToolError::Cancelled),
        result=task=>result.map_err(|e|ToolError::Other(format!("Directory worker failed: {e}")))?,
    }
}

fn directory_page(
    directory: &GuardedPath,
    target: &str,
    offset: usize,
    limit: usize,
    ctx: &ToolContext,
) -> Result<ToolOutput, ToolError> {
    use crate::{file_io::Listing, search};
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let filter = DenyFilter::new(ctx, PermissionAction::Read)?;
    let visible = |entry: &std::ffi::OsStr| {
        filter.visible(
            &directory.logical.join(entry),
            &directory.canonical.join(entry),
        )
    };
    let listing = Listing::open(&directory.canonical).map_err(|e| read_error(target, e))?;
    let mut names = search::Ranked::new(search::Page {
        offset,
        limit: limit.min(MAX_TOOL_OUTPUT_LINES - 1),
    });
    let mut total = 0usize;
    for entry in listing.entries().map_err(|e| read_error(target, e))? {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let (raw, is_dir) = entry.map_err(|e| read_error(target, e))?;
        if !visible(&raw) {
            continue;
        }
        let mut name = raw.to_string_lossy().replace(char::is_control, "�");
        if is_dir {
            name.push('/');
        }
        let bytes = name.capacity() + raw.capacity();
        names.push((name, raw), bytes)?;
        total += 1;
    }
    let stale = || ToolError::StaleFile("Directory changed. Read it again.".into());
    let mut page = Page::new(offset, limit, true);
    for (name, raw) in names.select().0 {
        if !page.wants(offset) {
            break;
        }
        if !visible(&raw) {
            return Err(stale());
        }
        page.push(name);
    }
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    if !listing.current() {
        return Err(stale());
    }
    Ok(page.finish(target, total, true))
}

// Tail requests require a count before choosing the first row. Rewind the
// same handle instead of saving an unbounded ring of possibly huge lines.
async fn tail_start(
    file: &mut File,
    len: u64,
    distance: u64,
    cancel: &CancellationToken,
) -> Result<usize, ToolError> {
    file.rewind().await?;
    let mut reader = (&mut *file).take(len);
    let mut chunk = vec![0; BUFFER];
    let mut lines = 0usize;
    let mut partial = false;
    loop {
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        lines += chunk[..n].iter().filter(|&&b| b == b'\n').count();
        partial = chunk[n - 1] != b'\n';
    }
    if reader.limit() != 0 {
        return Err(ToolError::StaleFile(
            "Read source changed. Read it again.".into(),
        ));
    }
    file.rewind().await?;
    let total = lines + usize::from(partial);
    Ok(total.saturating_sub(usize::try_from(distance).unwrap_or(usize::MAX)) + 1)
}

pub(super) enum View {
    Direct,
    Agent,
    Column(super::columns::Window),
}

#[derive(Default)]
struct Lines {
    column: Option<super::columns::Window>,
    complete: usize,
    pending: String,
    unfinished: bool,
}

impl Lines {
    fn feed(&mut self, text: &str, page: &mut Page) -> Result<(), ToolError> {
        for part in text.split_inclusive('\n') {
            let slice = part.strip_suffix('\n');
            if let Some(column) = &mut self.column {
                if self.complete + 1 == page.offset {
                    column.feed(part)?;
                }
            } else if page.wants(self.complete + 1)
                && (!page.agent || self.pending.len() <= BODY_BYTES)
            {
                self.pending.push_str(slice.unwrap_or(part));
            }
            self.unfinished = slice.is_none();
            if !self.unfinished {
                self.end_line(page, true);
            }
        }
        Ok(())
    }

    fn end_line(&mut self, page: &mut Page, newline: bool) {
        self.complete += 1;
        if self.column.is_none() && page.wants(self.complete) {
            let mut line = self.pending.as_str();
            if newline {
                line = line.strip_suffix('\r').unwrap_or(line);
            }
            page.push(format!("{}: {line}", self.complete));
            self.pending.clear();
        }
    }
}

pub(super) async fn text(
    (mut file, len): (File, u64),
    mut chunk: Vec<u8>,
    (target, recovered): (&str, Option<&str>),
    offset: i64,
    limit: usize,
    view: View,
    cancel: &CancellationToken,
) -> Result<(ToolOutput, String), ToolError> {
    let start = if offset < 0 {
        chunk.clear();
        tail_start(&mut file, len, offset.unsigned_abs(), cancel).await?
    } else {
        usize::try_from(offset)
            .map_err(|_| ToolError::InvalidInput("offset is too large".into()))?
    };
    let mut page = Page::new(start, limit, !matches!(view, View::Direct));
    if let Some(name) = recovered {
        page.content = format!("[Read matching workspace path {}]\n", json!(name));
        page.layout.notice_bytes = page.content.len();
    }
    let mut lines = Lines::default();
    if let View::Column(window) = view {
        lines.column = Some(window);
    }
    let mut hash = blake3::Hasher::new();
    let mut n = chunk.len();
    let mut file = file.take(len.saturating_sub(n as u64));
    hash.update(&chunk);
    chunk.resize(BUFFER, 0);
    let invalid = || {
        ToolError::InvalidInput(format!(
            "{target} is not valid UTF-8 text; read supports UTF-8 text, PNG, JPEG, WebP or GIF images, and PDFs only"
        ))
    };

    // Validate and hash even the bytes beyond this page. Otherwise a partial
    // read could authorize an edit against a stale or binary file.
    loop {
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if chunk[..n].contains(&0) {
            return Err(ToolError::InvalidInput(format!(
                "{target} is a binary file (contains NUL bytes); read supports UTF-8 text, PNG, JPEG, WebP or GIF images, and PDFs only"
            )));
        }
        let valid = match std::str::from_utf8(&chunk[..n]) {
            Ok(text) => text,
            Err(e) if e.error_len().is_none() => {
                std::str::from_utf8(&chunk[..e.valid_up_to()]).map_err(|_| invalid())?
            }
            Err(_) => return Err(invalid()),
        };
        lines.feed(valid, &mut page)?;
        let end = valid.len();
        let carry = n - end;
        chunk.copy_within(end..n, 0);
        let read = file
            .read(&mut chunk[carry..])
            .await
            .map_err(|e| read_error(target, e))?;
        if read == 0 {
            if file.limit() != 0 {
                return Err(ToolError::StaleFile(
                    "Read source changed. Read it again.".into(),
                ));
            }
            if carry != 0 {
                return Err(invalid());
            }
            break;
        }
        n = read + carry;
        hash.update(&chunk[carry..n]);
    }
    if lines.unfinished {
        lines.end_line(&mut page, false);
    }
    let output = if let Some(window) = lines.column {
        window.finish(target, start, lines.complete)?
    } else {
        page.finish(target, lines.complete, false)
    };
    Ok((output, hash.finalize().to_hex().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn paged_and_tail_reads_bound_a_growing_source_and_reject_early_eof() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().join("log");
        std::fs::write(&path, "first\nsecond\nlater\n").unwrap();
        for offset in [1, -2] {
            let open = || async { File::open(&path).await.unwrap() };
            let token = CancellationToken::new();
            let (page, hash) = text(
                (open().await, 13),
                vec![],
                ("log", None),
                offset,
                10,
                super::View::Agent,
                &token,
            )
            .await
            .unwrap();
            assert_eq!(page.content, "1: first\n2: second\n");
            assert_eq!(hash, blake3::hash(b"first\nsecond\n").to_hex().to_string());
            assert!(matches!(
                text(
                    (open().await, 128),
                    vec![],
                    ("log", None),
                    offset,
                    10,
                    super::View::Agent,
                    &token
                )
                .await,
                Err(ToolError::StaleFile(_))
            ));
        }
    }
}
