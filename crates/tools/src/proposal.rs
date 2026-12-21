//! Human-readable permission previews of model input. Never read a file in
//! order to ask for permission to access it. The on-disk result can differ
//! after validation, contextual matching and trusted formatting.

const MAX_BODY: usize = 12 * 1024;
const MAX_ROWS: usize = 144;
const PREFIX: &str = "Proposed file change · ";

pub(crate) struct Preview {
    body: String,
    left: usize,
    rows: usize,
    clipped: bool,
}

impl Preview {
    pub(crate) fn new() -> Self {
        Self {
            body: String::new(),
            left: MAX_BODY,
            rows: MAX_ROWS,
            clipped: false,
        }
    }

    fn append(&mut self, value: &str) -> bool {
        if let Some(remaining) = self.left.checked_sub(value.len()) {
            self.body.push_str(value);
            self.left = remaining;
            true
        } else {
            self.clipped = true;
            false
        }
    }

    /// The prefix comes from the operation, never from a file's contents.
    pub(crate) fn row(&mut self, prefix: &str, text: &str) -> bool {
        if self.clipped || self.rows == 0 || !self.append("\n") || !self.append(prefix) {
            self.clipped = true;
            return false;
        }
        self.rows -= 1;
        for ch in text.chars() {
            let stored = if ch.is_control()
                || matches!(ch,
                    '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                ) {
                self.append(&format!("⟨U+{:04X}⟩", u32::from(ch)))
            } else {
                self.append(ch.encode_utf8(&mut [0; 4]))
            };
            if !stored {
                return false;
            }
        }
        true
    }

    fn block(&mut self, prefix: &str, text: &str) {
        for line in text.split_inclusive('\n') {
            if !self.row(prefix, line.strip_suffix('\n').unwrap_or(line)) {
                return;
            }
        }
        if !text.is_empty() && !text.ends_with('\n') {
            self.row("  ", "[no final newline]");
        }
    }

    pub(crate) fn finish(self, summary: &str) -> String {
        let warning = if self.clipped {
            " · Preview truncated"
        } else {
            ""
        };
        format!("{PREFIX}{summary}{warning}{}", self.body)
    }
}

pub(crate) fn write(content: &str) -> String {
    let mut body = Preview::new();
    body.block("+ ", content);
    body.finish(&format!("Write entire file ({} bytes)", content.len()))
}

pub(crate) fn edit(before: &str, after: &str, all: bool) -> String {
    // Preserve room for the proposed replacement even when the matched
    // source alone would otherwise consume the entire preview.
    let mut body = Preview::new();
    body.left /= 2;
    body.rows /= 2;
    body.block("- ", before);
    let clipped = body.clipped;
    body.left += MAX_BODY / 2;
    body.rows += MAX_ROWS / 2;
    body.clipped = false;
    if after.is_empty() {
        body.row("  ", "[remove matched text]");
    } else {
        body.block("+ ", after);
    }
    body.clipped |= clipped;
    body.finish(if all {
        "Replace every match"
    } else {
        "Replace one match"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_caps_unicode_and_lines_and_always_leaves_room_for_the_replacement() {
        let message = edit(&"界".repeat(100_000), "readable\n", true);
        assert!(message.len() <= MAX_BODY + 128);
        assert!(message
            .lines()
            .next()
            .unwrap()
            .contains("Preview truncated"));
        assert!(message.ends_with("\n+ readable"));
        let lines = write(&"ok\n".repeat(10_000));
        assert_eq!(lines.lines().count(), MAX_ROWS + 1);
        assert!(lines.contains("Preview truncated"));
        assert_eq!(
            write(""),
            "Proposed file change · Write entire file (0 bytes)"
        );
    }

    #[test]
    fn preview_marks_unterminated_lines_and_controls_without_terminal_or_bidi_commands() {
        let message = edit(
            "\told\r\n",
            "\u{1b}[1m\u{202e}hidden\u{2066}\u{0085}",
            false,
        );
        assert!(message.contains("⟨U+0009⟩old⟨U+000D⟩"));
        assert!(message.contains("⟨U+001B⟩[1m⟨U+202E⟩hidden⟨U+2066⟩⟨U+0085⟩"));
        assert!(message.ends_with("[no final newline]"));
        assert!(!message.chars().any(|ch| ch != '\n' && ch.is_control()));
        assert!(edit("gone", "", false).contains("[remove matched text]"));
    }
}
