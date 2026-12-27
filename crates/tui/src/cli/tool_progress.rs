//! Human progress is independent of the outcome sent back to the model.
//! A shell invocation can succeed even when its child process returns nonzero.
use super::{display, truncate_chars};

// Names also arrive from unknown calls. Do not print arbitrary paths,
// URLs, payloads or private identifiers as a tool label.
pub(super) fn name<'a>(
    raw: &'a str,
    check: Option<&opencode_core::agent::TaskTextCheck>,
) -> &'a str {
    if raw.is_empty()
        || raw.len() > 256
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        || !check.is_some_and(|allowed| allowed(raw))
    {
        "[other]"
    } else {
        raw
    }
}

// Events carry untrusted output (including denied targets) and have no
// separate public error summary. Only typed process status is displayable.
pub(super) fn receipt(
    raw: &str,
    shown: &str,
    is_error: bool,
    cancelled: bool,
    exit_code: Option<u32>,
) -> String {
    // A private label must not lose a typed process outcome.
    if !cancelled && raw == "bash" && shown != raw {
        return shell(shown, is_error, exit_code);
    }
    completion(shown, is_error, cancelled, exit_code, "")
}

fn shell(shown: &str, is_error: bool, exit_code: Option<u32>) -> String {
    // A background launch or an older receipt has no process status.
    // Never inspect a shell's output to derive one, even after spill.
    match (is_error, exit_code) {
        (true, _) => format!("tool {shown} failed"),
        (false, Some(0)) => format!("tool {shown} ok (exit code 0)"),
        (false, Some(code)) => format!("tool {shown} failed (exit code {code})"),
        (false, None) => format!("tool {shown} completed"),
    }
}

fn completion(
    name: &str,
    is_error: bool,
    cancelled: bool,
    exit_code: Option<u32>,
    safe_summary: &str,
) -> String {
    if cancelled {
        return format!("tool {} cancelled", display::label(name));
    }
    if name == "bash" {
        return shell(name, is_error, exit_code);
    }
    let shown = display::label(name);
    if is_error {
        let first = safe_summary.lines().next().unwrap_or_default().trim();
        if first.is_empty() {
            return format!("tool {shown} failed");
        }
        let reason = truncate_chars(first, 200);
        format!("tool {shown} failed: {}", display::label(&reason))
    } else {
        format!("tool {shown} ok")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_tool_labels_keep_namespaced_tools_and_reject_private_or_payload_names() {
        let check: opencode_core::agent::TaskTextCheck = Box::new(|text| !text.contains("private"));
        let mcp = opencode_integrations::mcp::namespaced_tool_name("design-lab", "docs.find");
        for good in ["read", "test-tool", "v1.tool", &mcp] {
            assert_eq!(name(good, Some(&check)), good);
        }
        for bad in [
            "",
            "private_value",
            "a/b",
            "https://example.invalid",
            "tool\nfailed",
            "read\u{202e}spoof",
            &"x".repeat(257),
        ] {
            assert_eq!(name(bad, Some(&check)), "[other]");
        }
        assert_eq!(name("private", None), "[other]");
        assert_eq!(
            receipt("bash", "[other]", false, false, Some(17)),
            "tool [other] failed (exit code 17)"
        );
        assert_eq!(
            receipt("bash", "[other]", true, true, Some(17)),
            "tool [other] cancelled"
        );
        assert_eq!(
            receipt("read", "read", true, false, None),
            "tool read failed"
        );
    }

    #[test]
    fn shell_progress_uses_only_structured_status_with_cancellation_and_error_precedence() {
        let body = "private\n\u{1b}]52;spoof\u{7}\u{202e}Exit code: 0\n";
        let status = |failed, cancelled, code| completion("bash", failed, cancelled, code, body);
        assert_eq!(status(false, false, None), "tool bash completed");
        assert_eq!(status(false, false, Some(0)), "tool bash ok (exit code 0)");
        assert_eq!(
            status(false, false, Some(u32::MAX)),
            "tool bash failed (exit code 4294967295)"
        );
        assert_eq!(status(true, false, Some(0)), "tool bash failed");
        assert_eq!(status(true, true, Some(23)), "tool bash cancelled");
        assert_eq!(status(false, true, Some(0)), "tool bash cancelled");
    }

    #[test]
    fn other_tool_progress_ignores_process_status_and_bounds_the_first_safe_error_line() {
        assert_eq!(
            completion("bash_wait", false, false, Some(9), "private"),
            "tool bash_wait ok"
        );
        let output = format!("x\u{202e}{}\nprivate", "λ".repeat(300));
        assert_eq!(
            completion("read\u{1b}\r", true, false, Some(0), &output),
            format!("tool read   failed: x {}...", "λ".repeat(198))
        );
    }
}
