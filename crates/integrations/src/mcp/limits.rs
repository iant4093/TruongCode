//! Size, count and pagination bounds for MCP prompts, resources and server instructions (T57).
//!
//! Every value that crosses the MCP boundary is untrusted server data. The helpers here
//! bound metadata (character capped, trimmed) and content (byte capped on a UTF-8 boundary)
//! so a hostile or buggy server can never balloon the system prompt, a tool result or a
//! composer prompt.

/// Maximum `instructions` bytes kept from one server's `initialize` result (UTF-8 safe).
pub const MAX_INSTRUCTIONS_BYTES: usize = 8 * 1024;
/// Maximum total bytes of the rendered MCP instructions system-prompt section.
pub const MAX_INSTRUCTIONS_TOTAL_BYTES: usize = 16 * 1024;
/// Maximum bytes kept for one `prompts/get` message's rendered content.
pub const MAX_PROMPT_MESSAGE_BYTES: usize = 16 * 1024;
/// Maximum total bytes of all rendered `prompts/get` messages.
pub const MAX_PROMPT_TOTAL_BYTES: usize = 32 * 1024;
/// Maximum number of messages accepted from one `prompts/get` result.
pub const MAX_PROMPT_MESSAGES: usize = 64;
/// Maximum bytes of the prompt argument map (keys plus values).
pub const MAX_PROMPT_ARGUMENT_BYTES: usize = 16 * 1024;
/// Maximum characters of one prompt argument value (before the byte cap above).
pub const MAX_PROMPT_ARGUMENT_CHARS: usize = 8 * 1024;
/// Maximum bytes of embedded text/blob content kept for one `resources/read` result.
pub const MAX_RESOURCE_READ_BYTES: usize = 64 * 1024;
/// Maximum content entries accepted from one `resources/read` result.
pub const MAX_RESOURCE_CONTENTS: usize = 32;
/// Maximum characters of a resource URI / URI template accepted from a server.
pub const MAX_RESOURCE_URI_CHARS: usize = 2048;
/// Maximum characters of a prompt name accepted from a server.
pub const MAX_PROMPT_NAME_CHARS: usize = 128;
/// Maximum characters of a server-provided name (tool/resource/prompt title). Names longer
/// than this are skipped rather than truncated, so lookup keys stay exact.
pub const MAX_NAME_CHARS: usize = 256;
/// Maximum characters of a server-provided description/title before truncation.
pub const MAX_METADATA_CHARS: usize = 1024;
/// Maximum characters of an argument-hint / usage line.
pub const MAX_HINT_CHARS: usize = 512;
/// Maximum characters of an MCP `mimeType` value before truncation.
pub const MAX_MIME_CHARS: usize = 128;
/// Maximum number of prompt arguments accepted per prompt.
pub const MAX_PROMPT_ARGUMENTS: usize = 32;
/// Maximum characters of one prompt argument name.
pub const MAX_ARGUMENT_NAME_CHARS: usize = 64;
/// Maximum prompts cached per server.
pub const MAX_PROMPTS_PER_SERVER: usize = 128;
/// Maximum resources cached per server.
pub const MAX_RESOURCES_PER_SERVER: usize = 256;
/// Maximum resource templates cached per server.
pub const MAX_RESOURCE_TEMPLATES_PER_SERVER: usize = 128;
/// Maximum pages followed for one MCP list method (`prompts/list`, `resources/list`, ...).
pub const MAX_LIST_PAGES: usize = 32;
/// Maximum characters of an opaque pagination cursor echoed back to a server.
pub const MAX_CURSOR_CHARS: usize = 1024;

/// Maximum single JSON-RPC message across transports (including media).
pub(super) const MAX_WIRE_BYTES: usize = 16 * 1024 * 1024;

/// Discovery responses need far less space than tool output and attachments.
pub(super) fn response_limit(method: &str) -> usize {
    match method {
        "server/discover" | "events/list" | "events/poll" => 1024 * 1024,
        _ => MAX_WIRE_BYTES,
    }
}

/// Truncate `input` to at most `max_bytes` UTF-8 bytes without splitting a code point.
///
/// Returns the truncated text and whether anything was removed. The caller decides how to
/// render the truncation notice.
pub(crate) fn truncate_utf8(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    (input[..end].to_owned(), true)
}

/// Truncate a metadata string to `max_chars` characters (Unicode scalar values), trimming
/// surrounding whitespace first. A truncated value ends with a single `…`.
pub(crate) fn bound_metadata(input: &str, max_chars: usize) -> String {
    let trimmed = input.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = trimmed.chars().take(keep).collect();
    out.push('…');
    out
}

/// Trim and bound an optional metadata field; blank values become `None`.
pub(crate) fn bound_optional(input: Option<&str>, max_chars: usize) -> Option<String> {
    let value = input?.trim();
    if value.is_empty() {
        None
    } else {
        Some(bound_metadata(value, max_chars))
    }
}

/// Validate a server-provided identifier (name, URI, URI template, argument name):
/// non-empty, no control characters, at most `max_chars` characters.
pub(crate) fn valid_identifier(value: &str, max_chars: usize) -> Option<&str> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > max_chars
        || trimmed.chars().any(char::is_control)
    {
        None
    } else {
        Some(trimmed)
    }
}

/// Append a visible truncation notice to content bounded by [`truncate_utf8`].
pub(crate) fn with_truncation_notice(text: String, truncated: bool, limit_bytes: usize) -> String {
    if truncated {
        format!("{text}\n[MCP content truncated: exceeds the {limit_bytes}-byte limit]")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_utf8_never_splits_code_points() {
        let text = "aé中b";
        let (out, truncated) = truncate_utf8(text, 3);
        assert!(truncated);
        assert_eq!(out, "aé");
        let (out, truncated) = truncate_utf8(text, 4);
        assert!(truncated);
        assert_eq!(out, "aé");
        assert_eq!(truncate_utf8(text, text.len()), (text.to_owned(), false));
        assert_eq!(truncate_utf8(text, 0), (String::new(), true));
    }

    #[test]
    fn metadata_bounds_and_identifier_validation() {
        assert_eq!(bound_metadata("  hello  ", 10), "hello");
        assert_eq!(bound_metadata("hello world", 8), "hello w…");
        assert_eq!(bound_optional(Some("   "), 10), None);
        assert_eq!(bound_optional(Some(" x "), 10).as_deref(), Some("x"));
        assert_eq!(valid_identifier(" review ", 20), Some("review"));
        assert_eq!(valid_identifier("", 20), None);
        assert_eq!(valid_identifier("bad\nname", 20), None);
        assert_eq!(valid_identifier(&"x".repeat(21), 20), None);
    }
}
