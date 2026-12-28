//! Keep an exact prefix for handoff. On overflow the second half becomes a
//! ring, leaving both the command's initial context and its latest diagnostics.

use super::{decode_output, MAX_BASH_OUTPUT_BYTES as CAP};
use opencode_core::secret_redaction::Redactor;

const HALF: usize = CAP / 2;
// Visible even when the runner takes a smaller preview of the capture.
const NOTICE: &str = "... [bash output truncated at 2 MiB; showing start and end] ...\n";
const GAP: &str = "\n... [middle omitted] ...\n";

#[derive(Default)]
pub(super) struct Output {
    bytes: Vec<u8>,
    // None until at least one byte has been omitted.
    cursor: Option<usize>,
    boundary: Boundary,
}

impl Output {
    pub(super) fn append(&mut self, mut input: &[u8]) {
        let take = input.len().min(CAP - self.bytes.len());
        if take > 0 {
            // An irregular initial read must not double capacity past the cap.
            if self.bytes.len() + take > self.bytes.capacity() && self.bytes.capacity() > HALF {
                self.bytes.reserve_exact(CAP - self.bytes.len());
            }
            self.bytes.extend_from_slice(&input[..take]);
            input = &input[take..];
        }
        if input.is_empty() {
            return;
        }
        if self.cursor.is_none() {
            self.boundary.consume(&self.bytes[..HALF]);
        }
        let cursor = self.cursor.get_or_insert(0);
        let ring = &mut self.bytes[HALF..];
        while !input.is_empty() {
            let take = input.len().min(HALF - *cursor);
            let chunk = &mut ring[*cursor..*cursor + take];
            self.boundary.consume(chunk);
            chunk.copy_from_slice(&input[..take]);
            *cursor = (*cursor + take) % HALF;
            input = &input[take..];
        }
    }

    pub(super) fn into_complete(self) -> Option<Vec<u8>> {
        self.cursor.is_none().then_some(self.bytes)
    }

    pub(super) fn render(mut self, redactor: &Redactor) -> (String, bool) {
        let Some(cursor) = self.cursor else {
            let text = redactor.redact(&decode_output(&self.bytes));
            // Lossy decoding of binary output can grow past the raw limit.
            return if text.len() <= CAP {
                (text, false)
            } else {
                (partial(&text, &text, 0), true)
            };
        };
        let (head, tail) = self.bytes.split_at_mut(HALF);
        tail.rotate_left(cursor);
        // Decode the windows independently. Never splice escape sequences,
        // partial characters or a credential across the omitted region.
        let head = redactor.redact(&decode_output(complete_prefix(head)));
        let tail = redactor.redact(&decode_output(self.boundary.resume(tail)));
        // A value can straddle *either* cut. Discard one longest possible
        // match at both inner edges after removing ANSI and redacting whole
        // matches. A guard measured in raw bytes would miss embedded escapes.
        (partial(&head, &tail, redactor.max_needle_len()), true)
    }
}

fn partial(head: &str, tail: &str, guard: usize) -> String {
    let budget = CAP - NOTICE.len() - GAP.len();
    let end = head.floor_char_boundary(head.len().saturating_sub(guard).min(budget / 2));
    let start = tail.ceil_char_boundary(
        tail.len()
            .saturating_sub(budget - budget / 2)
            .max(guard.min(tail.len())),
    );
    format!("{NOTICE}{}{GAP}{}", &head[..end], &tail[start..])
}

fn complete_prefix(bytes: &[u8]) -> &[u8] {
    let Some(last) = bytes.iter().rposition(|b| b & 0xc0 != 0x80) else {
        return bytes;
    };
    if std::str::from_utf8(&bytes[last..]).is_err_and(|err| err.error_len().is_none()) {
        &bytes[..last]
    } else {
        bytes
    }
}

/// Track only whether the *start* of the ring lies inside a control
/// sequence. In particular an OSC title/URL can be longer than the ring.
/// Never buffer its payload or interpret a suffix as plain output.
#[derive(Default, PartialEq, Eq)]
enum Boundary {
    #[default]
    Text,
    Escape,
    Intermediate,
    Csi,
    Osc,
    StringControl,
}

impl Boundary {
    fn consume(&mut self, bytes: &[u8]) {
        if *self == Self::Text && !bytes.contains(&0x1b) {
            return;
        }
        for &byte in bytes {
            self.step(byte);
        }
    }

    fn step(&mut self, byte: u8) {
        use Boundary::*;
        *self = match (&*self, byte) {
            (_, 0x1b) => Escape,
            (_, 0x18 | 0x1a) => Text,
            (Escape, b'[') => Csi,
            (Escape, b']') => Osc,
            (Escape, b'P' | b'X' | b'^' | b'_') => StringControl,
            (Escape, 0x20..=0x2f) => Intermediate,
            (Escape | Intermediate, 0x30..=0x7e) | (Osc, 7) | (Csi, 0x40..=0x7e) => Text,
            _ => return,
        };
    }

    fn resume(mut self, mut bytes: &[u8]) -> &[u8] {
        while let Some((&first, rest)) = bytes.split_first() {
            if self == Self::Text && first & 0xc0 != 0x80 {
                break;
            }
            self.step(first);
            bytes = rest;
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bash::{foreground_output, timeout_message, tool_output};
    use opencode_core::ToolError;
    use portable_pty::ExitStatus;

    fn capture(bytes: &[u8], chunk: usize) -> Output {
        let mut output = Output::default();
        for part in bytes.chunks(chunk) {
            output.append(part);
        }
        assert!(output.bytes.capacity() <= CAP);
        assert_eq!(output.bytes.len(), bytes.len().min(CAP));
        output
    }

    #[test]
    fn foreground_numeric_exits_keep_their_code_even_when_they_resemble_a_signal() {
        for code in [0, 1, 143] {
            let output = foreground_output(
                capture(b"line\r\n", 2),
                ExitStatus::with_exit_code(code),
                &Redactor::default(),
            )
            .unwrap();
            assert_eq!(output.content, format!("line\nExit code: {code}\n"));
            assert_eq!(output.metadata, serde_json::json!({ "exit_code": code }));
            assert!(!output.truncated);
        }
    }

    #[test]
    fn signalled_foreground_exit_reports_only_bounded_redacted_partial_output() {
        let render = |bytes: &[u8]| {
            let result = foreground_output(
                capture(bytes, 2377),
                ExitStatus::with_signal("platform-specific details"),
                &Redactor::new(["FAKE-VALUE"]),
            );
            let Err(ToolError::Other(message)) = result else {
                panic!("expected a shell error for signal termination");
            };
            message
        };
        let notice = "Shell command terminated by a signal";
        assert_eq!(render(b"\r\n"), notice);
        let mut bytes = b"start FAKE-\x1b[32mVALUE\x1b[0m\r\n".to_vec();
        bytes.resize(CAP + 100, b'.');
        bytes.extend_from_slice(b"\nlast FAKE-VALUE\r\n");
        let message = render(&bytes);
        let prefix = format!("{notice}; partial output:\n");
        assert!(message.len() <= prefix.len() + CAP);
        assert!(message.starts_with(&format!("{prefix}{NOTICE}start ***\n")));
        assert!(message.contains(GAP));
        assert!(message.ends_with("last ***"));
        for hidden in ["FAKE", "VALUE", "platform", "Exit code:", "\x1b"] {
            assert!(!message.contains(hidden));
        }
    }

    #[test]
    fn tabs_preserve_table_columns_but_never_restart_opaque_controls() {
        for control in [
            "\x1b]0;private\ttitle\x07",
            "\x1b]8;;https://example.invalid/\tprivate\x1b\\",
            "\x1bPqprefix\tprivate\x1b\\",
            "\x1b_private\tdata\x1b\\",
            "\x1b^private\tdata\x1b\\",
            "\x1bXprivate\tdata\x1b\\",
            "\x1b]2;title\tunfinished",
        ] {
            let table = format!("🟢\t開始\r\nleft\t\x1b[31mred\x1b[0m{control}");
            for chunk in [1, 7, 4096] {
                let (text, omitted) = capture(table.as_bytes(), chunk).render(&Redactor::default());
                assert!(!omitted);
                assert_eq!(text, "🟢\t開始\nleft\tred");
            }
        }
        let table = "a\t\tb\t\n".repeat(25_000);
        assert_eq!(decode_output(table.as_bytes()), table);
    }

    #[test]
    fn tabs_inside_long_opaque_controls_stay_hidden_at_both_cuts() {
        let mut bytes = b"begin\trow\n\x1b]0;".to_vec();
        bytes.extend_from_slice(&b"a\tprivate".repeat(CAP / 8));
        bytes.extend_from_slice(b"\tlast-secret\x07error\tvalue\n");
        let (text, omitted) = capture(&bytes, 2131).render(&Redactor::default());
        assert!(omitted);
        assert!(text.contains("begin\trow"));
        assert!(text.ends_with("error\tvalue\n"));
        assert!(!text.contains("private"));
        assert!(!text.contains("last-secret"));
    }

    #[test]
    fn exact_limit_is_still_complete_for_handoff_and_marker_text_is_untrusted() {
        let marker = b"\n... [bash output truncated at 2 MiB] ...\n";
        let mut input = vec![b'x'; CAP - marker.len()];
        input.extend_from_slice(marker);
        let complete = capture(&input, 1531);
        assert_eq!(complete.into_complete().as_deref(), Some(input.as_slice()));
        let rendered = tool_output(capture(&input, HALF + 123), 0, &Redactor::default());
        assert!(!rendered.truncated);
        assert!(rendered.content.as_bytes().starts_with(&input));
        input.push(b'!');
        assert!(capture(&input, 4096).into_complete().is_none());
        let rendered = tool_output(capture(&input, CAP + 1), 9, &Redactor::default());
        assert!(rendered.truncated);
        assert!(rendered.content.ends_with("!\nExit code: 9\n"));
    }

    #[test]
    fn wraparound_preserves_split_unicode_colors_and_timeout_diagnostics() {
        let mut bytes = b"begin\r\n".to_vec();
        bytes.resize(HALF - 2, b'A');
        bytes.extend_from_slice("🌕".as_bytes());
        bytes.resize(CAP * 3 + 7, b'.');
        bytes.extend_from_slice("🌙".as_bytes());
        bytes.resize(bytes.len() + HALF - 2, b'B');
        let end = "\r\n\x1b[31mfailed\t雪\x1b[0m\r\n";
        bytes.splice(bytes.len() - end.len().., end.bytes());
        let expected = capture(&bytes, bytes.len()).render(&Redactor::default());
        let (text, truncated) = &expected;
        assert!(*truncated);
        assert!(text.len() <= CAP);
        assert!(text.starts_with(&format!("{NOTICE}begin\n")));
        assert!(text.contains(&format!("A{GAP}B")));
        assert!(text.ends_with("\nfailed\t雪\n"));
        assert!(!text.contains(['\x1b', '\r', '�']));
        assert_eq!(capture(&bytes, 3149).render(&Redactor::default()), expected);
        let mut output = capture(&bytes[..bytes.len() - end.len()], 8192);
        for byte in end.bytes() {
            output.append(&[byte]);
        }
        let message = timeout_message(500, output, &Redactor::default());
        assert!(message.starts_with("command timed out after 500 ms; partial output:\n"));
        assert!(message.contains(GAP));
        assert!(message.ends_with("failed\t雪"));
        assert!(!message.contains("Exit code:"));
    }

    #[test]
    fn private_fragments_at_both_cuts_are_hidden_even_with_embedded_ansi() {
        let left = "PRIVATE-LEFT".repeat(12);
        let right = "PRIVATE-RIGHT".repeat(12);
        let secret = format!("{left}omitted{right}");
        let redactor = Redactor::new([secret.as_str(), "TOKEN-VALUE"]);
        let mut bytes = b"start TOKEN-\x1b[32mVALUE\x1b[0m\r\n".to_vec();
        let prefix = format!("{left}\x1b]0;{}\x07", "X".repeat(1024));
        bytes.resize(HALF - prefix.len(), b'A');
        bytes.extend_from_slice(prefix.as_bytes());
        bytes.extend_from_slice(b"omitted");
        let suffix = format!("\x1b]0;{}\x1b\\{right}", "Y".repeat(1024));
        bytes.extend_from_slice(suffix.as_bytes());
        let end = b"\nlast TOKEN-VALUE\n";
        bytes.resize(CAP + b"omitted".len() - end.len(), b'B');
        bytes.extend_from_slice(end);
        let (text, truncated) = capture(&bytes, 7).render(&redactor);
        assert!(truncated);
        assert!(text.contains("start ***\n"));
        assert!(text.ends_with("last ***\n"));
        assert!(text.contains(&format!("A{GAP}B")));
        assert!(!text.contains("PRIVATE"));
        assert!(!text.contains("TOKEN"));
        assert!(!text.contains("VALUE"));
    }

    #[test]
    fn rolling_cut_inside_terminal_control_never_reveals_payload() {
        for (open, close) in [("\x1b]8;;", "\x1b\\"), ("\x1b]0;", "\x07"), ("\x1b[", "m")] {
            let mut bytes = vec![b'A'; HALF - 1];
            bytes.extend_from_slice(open.as_bytes());
            bytes.extend_from_slice(&vec![b'7'; CAP]);
            bytes.extend_from_slice(close.as_bytes());
            bytes.extend_from_slice(b"real error");
            let (text, truncated) = capture(&bytes, 7703).render(&Redactor::default());
            assert!(truncated);
            assert!(text.ends_with(&format!("{GAP}real error")));
            assert!(!text.contains('7'));
        }
    }

    #[test]
    fn lossy_binary_growth_is_also_bounded() {
        let mut input = vec![0xff; HALF];
        input.extend_from_slice(b"final error");
        let (text, truncated) = capture(&input, 256).render(&Redactor::default());
        assert!(truncated);
        assert!(text.len() <= CAP);
        assert!(text.contains(GAP));
        assert!(text.ends_with("final error"));
    }
}
