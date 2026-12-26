//! Human progress is independent of the outcome sent back to the model.
//! A shell invocation can succeed even when its child process returns nonzero.
use super::{display, truncate_chars};

pub(super) fn completion(
    name: &str,
    is_error: bool,
    cancelled: bool,
    exit_code: Option<u32>,
    output: &str,
) -> String {
    if cancelled {
        return format!("tool {} cancelled", display::label(name));
    }
    if name == "bash" {
        // A background launch or an older receipt has no process status.
        // Never inspect a shell's output to derive one, even after spill.
        return match (is_error, exit_code) {
            (true, _) => "tool bash failed".into(),
            (false, Some(0)) => "tool bash ok (exit code 0)".into(),
            (false, Some(code)) => format!("tool bash failed (exit code {code})"),
            (false, None) => "tool bash completed".into(),
        };
    }
    let shown = display::label(name);
    if is_error {
        let first = output.lines().next().unwrap_or_default();
        let reason = truncate_chars(first.trim(), 200);
        format!("tool {shown} failed: {}", display::label(&reason))
    } else {
        format!("tool {shown} ok")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
