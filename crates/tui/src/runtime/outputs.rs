//! Page successful tool output after redaction without granting filesystem
//! access to the state directory. Handles are random and scoped by SQLite.
use opencode_core::{normalize_path, PermissionAction, ToolContext, ToolError, ToolOutput};
use opencode_storage::repository::SqliteRepository;
use opencode_tools::env_secrets::EnvSecretProvider;
use opencode_tools::truncate::{preview, MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

pub(super) fn cache(repo: &SqliteRepository, ctx: &ToolContext, output: &mut ToolOutput) {
    if output.content.len() <= MAX_TOOL_OUTPUT_BYTES
        && output
            .content
            .lines()
            .take(MAX_TOOL_OUTPUT_LINES + 1)
            .count()
            <= MAX_TOOL_OUTPUT_LINES
    {
        return;
    }
    let reference = match repo.cache_output(
        &normalize_path(&ctx.workspace_root),
        ctx.session_id,
        ctx.message_id,
        &output.content,
    ) {
        Ok(Some(id)) => format!("read output://{id} with offset and limit for more"),
        _ => "full output unavailable, narrow the original request".to_owned(),
    };
    let marker = format!(
        "... [output truncated: {} lines, {} bytes; {reference}] ...",
        output.content.lines().count(),
        output.content.len()
    );
    output.content = preview(&output.content, &marker);
    output.truncated = true;
    if let Some(flag @ Value::Bool(_)) = output.metadata.get_mut("truncated") {
        *flag = Value::Bool(true);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    path: String,
    offset: Option<usize>,
    column: Option<usize>,
    limit: Option<usize>,
}

pub(super) async fn read(
    ctx: &ToolContext,
    args: Value,
    repo: &SqliteRepository,
    secrets: &dyn EnvSecretProvider,
) -> Result<ToolOutput, ToolError> {
    let args: Request = serde_json::from_value(args)
        .map_err(|e| ToolError::InvalidArguments(format!("Invalid arguments: {e}")))?;
    let id = args
        .path
        .strip_prefix("output://")
        .and_then(|name| Uuid::parse_str(name).ok())
        .ok_or_else(|| {
            ToolError::InvalidInput("Expected output://<UUID> from a prior tool result.".into())
        })?;
    let offset = args.offset.unwrap_or(1);
    let limit = args.limit.unwrap_or(MAX_TOOL_OUTPUT_LINES - 1);
    let column = args.column.unwrap_or(1);
    if offset == 0 || column == 0 || limit == 0 {
        return Err(ToolError::InvalidInput(
            "offset, column and limit must be positive integers".into(),
        ));
    }
    ctx.check_permission(PermissionAction::Read, format!("output://{id}"))
        .await?;
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let content = repo
        .cached_output(&normalize_path(&ctx.workspace_root), ctx.session_id, id)
        .map_err(|_| ToolError::Other("Could not load this tool result.".into()))?
        .ok_or_else(|| {
            ToolError::NotFound("Tool output expired or unavailable in this session.".into())
        })?;
    // Secrets may have changed since capture. Scrub again before splitting.
    let redactor = secrets
        .output_redactor(&[])
        .map_err(|_| ToolError::Other("Unable to safely redact the saved output.".into()))?;
    page(&redactor.redact(&content), offset, column, limit)
}

fn page(text: &str, offset: usize, column: usize, limit: usize) -> Result<ToolOutput, ToolError> {
    let mut lines = text.lines().skip(offset - 1).peekable();
    if lines.peek().is_none() {
        return Ok(ToolOutput::text("[End of tool output]"));
    }
    let mut output = String::new();
    let mut next = offset;
    let mut next_column = 1;
    let mut more = false;
    for index in 0..limit.min(MAX_TOOL_OUTPUT_LINES - 1) {
        let Some(line) = lines.next() else { break };
        let from = if index == 0 { column } else { 1 };
        let line = if from == 1 {
            line
        } else {
            let pos = line
                .char_indices()
                .nth(from - 1)
                .ok_or_else(|| {
                    ToolError::InvalidInput("column is past the end of this line".into())
                })?
                .0;
            &line[pos..]
        };
        let available = MAX_TOOL_OUTPUT_BYTES - 128 - output.len();
        if line.len() + 1 > available {
            more = true;
            if index == 0 {
                let end = line.floor_char_boundary(available - 1);
                output.push_str(&line[..end]);
                output.push('\n');
                next_column = from + line[..end].chars().count();
            }
            break;
        }
        output.push_str(line);
        output.push('\n');
        next += 1;
    }
    more |= lines.peek().is_some();
    if more {
        output.push_str(&format!(
            "[Continue with offset={next}, column={next_column}]\n"
        ));
    }
    let mut result = ToolOutput::text(output);
    result.truncated = more;
    if more {
        result.metadata = serde_json::json!({"next_offset":next,"next_column":next_column});
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_pages_reassemble_multibyte_long_lines_and_following_rows() {
        let long = "🚀".repeat(20000);
        let body = format!("alpha\n{long}\nend");
        let mut cursor = (1, 1);
        let mut reconstructed = String::new();
        for _ in 0..8 {
            let result = page(&body, cursor.0, cursor.1, 2).unwrap();
            assert!(result.content.len() <= MAX_TOOL_OUTPUT_BYTES);
            assert!(result.content.lines().count() <= MAX_TOOL_OUTPUT_LINES);
            if !result.truncated {
                reconstructed.push_str(&result.content);
                break;
            }
            let payload = result.content.split("[Continue with").next().unwrap();
            let next = (
                result.metadata["next_offset"].as_u64().unwrap() as usize,
                result.metadata["next_column"].as_u64().unwrap() as usize,
            );
            assert!(next > cursor);
            if next.1 > 1 {
                reconstructed.push_str(payload.strip_suffix('\n').unwrap());
            } else {
                reconstructed.push_str(payload);
            }
            cursor = next;
        }
        assert_eq!(reconstructed, format!("{body}\n"));
        assert!(page("ab", 1, 3, 1).is_err());
    }
}
