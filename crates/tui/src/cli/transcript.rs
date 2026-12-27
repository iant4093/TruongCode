//! The opt-in human transcript shares the answer stream's pipe handling.
//! Never route a worker's prose or an arbitrary tool payload to that stream.
use super::{display, tool_progress, AgentEvent, ReasoningOutput};
use opencode_core::agent::TaskTextCheck;
use std::io::{self, Write};
use uuid::Uuid;

const PER_FAILURE: usize = 4096;
const SHELL_BUDGET: usize = 16 * 1024;

pub(super) struct Stream {
    thinking: bool,
    reasoning: ReasoningOutput,
    answer_open: bool,
    remaining: usize,
}

pub(super) fn handles(event: &AgentEvent) -> bool {
    matches!(
        event,
        AgentEvent::TextDelta { .. }
            | AgentEvent::ReasoningDelta { .. }
            | AgentEvent::ToolCallStarted { .. }
            | AgentEvent::ToolCallCompleted { .. }
    )
}

// Don't give a child's metadata or error string a second route to the
// console. Still count all StepFinished events for the aggregate summary.
pub(super) fn child_metadata(event: &AgentEvent, parent: Uuid) -> bool {
    matches!(event,AgentEvent::SessionCreated{session_id,..}
        |AgentEvent::BackgroundWait{session_id,..}
        |AgentEvent::ProviderRetry{session_id,..}
        |AgentEvent::Error{session_id:Some(session_id),..} if *session_id!=parent)
}

impl Stream {
    pub(super) fn new(thinking: bool) -> Self {
        Self {
            thinking,
            reasoning: ReasoningOutput::default(),
            answer_open: false,
            remaining: SHELL_BUDGET,
        }
    }

    pub(super) fn close(&mut self, out: &mut impl Write) -> io::Result<()> {
        self.reasoning.close(out)?;
        if self.answer_open {
            writeln!(out)?;
            self.answer_open = false;
        }
        Ok(())
    }

    pub(super) fn render(
        &mut self,
        out: &mut impl Write,
        event: &AgentEvent,
        parent: Uuid,
        check: Option<&TaskTextCheck>,
    ) -> io::Result<()> {
        match event {
            AgentEvent::TextDelta {
                session_id, delta, ..
            } if *session_id == parent => {
                let text = display::prose(delta);
                if !text.is_empty() {
                    self.reasoning.close(out)?;
                    out.write_all(text.as_bytes())?;
                    self.answer_open = !text.ends_with('\n');
                }
            }
            AgentEvent::ReasoningDelta {
                session_id,
                message_id,
                delta,
            } if *session_id == parent && self.thinking => {
                if self.answer_open {
                    self.close(out)?;
                }
                self.reasoning.write(out, *message_id, delta)?;
            }
            AgentEvent::ToolCallStarted {
                session_id, name, ..
            } if *session_id == parent => {
                self.close(out)?;
                let shown = tool_progress::name(name, check);
                writeln!(out, "tool {shown} started")?;
            }
            AgentEvent::ToolCallCompleted {
                session_id,
                name,
                output,
                is_error,
                cancelled,
                exit_code,
                truncated,
                ..
            } if *session_id == parent => {
                self.close(out)?;
                let shown = tool_progress::name(name, check);
                // Only a completed foreground process supplies an exit code.
                // A rejected request can carry a private target as its error.
                if shown == "bash" && !is_error && !cancelled {
                    if let Some(code) = exit_code.filter(|&code| code != 0) {
                        if *truncated {
                            writeln!(out, "  [shell output omitted]")?;
                        } else {
                            self.shell_failure(out, output, code, check)?;
                        }
                    }
                }
                writeln!(
                    out,
                    "{}",
                    tool_progress::receipt(name, shown, *is_error, *cancelled, *exit_code)
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    // Only show a complete small result. Validate the whole block before
    // writing anything. Indent each line so tool text cannot imitate a
    // receipt. The status itself always comes from the typed process field.
    fn shell_failure(
        &mut self,
        out: &mut impl Write,
        output: &str,
        code: u32,
        check: Option<&TaskTextCheck>,
    ) -> io::Result<()> {
        let omitted = "  [shell output omitted]";
        if output.len() > PER_FAILURE || output.len() > self.remaining {
            return writeln!(out, "{omitted}");
        }
        let Some(body) = output.strip_suffix(&format!("Exit code: {code}\n")) else {
            return writeln!(out, "{omitted}");
        };
        if body.is_empty() {
            return Ok(());
        }
        let count = body.lines().count();
        if !body.ends_with('\n')
            || body.contains('\r')
            || count > 40
            || !check.is_some_and(|allowed| allowed(output))
            || body.lines().any(|line| {
                crate::tui::sensitive_line(line)
                    || line.trim_start().starts_with("Exit code:")
                    || display::prose(line) != line
            })
        {
            return writeln!(out, "{omitted}");
        }
        let size = body.len() + count * 4;
        if size > self.remaining {
            return writeln!(out, "{omitted}");
        }
        self.remaining -= size;
        for line in body.lines() {
            writeln!(out, "  | {line}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interleaved_workers_neither_publish_to_the_parent_nor_break_open_lines() {
        let parent = Uuid::new_v4();
        let worker = Uuid::new_v4();
        let message_id = Uuid::new_v4();
        let guard: TaskTextCheck = Box::new(|_| true);
        let think = |session_id, delta: &str| AgentEvent::ReasoningDelta {
            session_id,
            message_id,
            delta: delta.into(),
        };
        let text = |session_id, delta: &str| AgentEvent::TextDelta {
            session_id,
            message_id,
            delta: delta.into(),
        };
        let start = |session_id| AgentEvent::ToolCallStarted {
            session_id,
            message_id,
            call_id: "hidden".into(),
            name: "bash".into(),
            arguments: serde_json::json!({"command":"PRIVATE"}),
        };
        let complete =
            |session_id, is_error, cancelled, truncated, exit_code| AgentEvent::ToolCallCompleted {
                session_id,
                message_id,
                call_id: "hidden".into(),
                name: "bash".into(),
                is_error,
                cancelled,
                truncated,
                exit_code,
                output: "PRIVATE\nExit code: 7\n".into(),
                images: vec![],
                diff: Some("PRIVATE".into()),
            };
        let mut out = vec![];
        let mut stream = Stream::new(true);
        for event in [
            think(parent, "Look"),
            start(worker),
            think(worker, "PRIVATE"),
            text(worker, "PRIVATE"),
            think(parent, " closer"),
            text(parent, "One"),
            complete(worker, false, false, false, Some(7)),
            text(parent, " two"),
            start(parent),
            complete(parent, true, false, false, Some(7)),
            complete(parent, true, true, false, Some(7)),
            complete(parent, false, false, true, Some(7)),
            complete(parent, false, false, false, None),
            text(parent, "Done."),
        ] {
            assert!(handles(&event));
            stream
                .render(&mut out, &event, parent, Some(&guard))
                .unwrap();
        }
        stream.close(&mut out).unwrap();
        stream.close(&mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            concat!(
                "Thinking: Look closer\nOne two\ntool bash started\ntool bash failed\n",
                "tool bash cancelled\n  [shell output omitted]\ntool bash failed (exit code 7)\n",
                "tool bash completed\nDone.\n",
            )
        );
        let warning = |session_id| AgentEvent::Error {
            session_id,
            message: "warning".into(),
            fatal: false,
        };
        assert!(child_metadata(&warning(Some(worker)), parent));
        assert!(!child_metadata(&warning(Some(parent)), parent));
        assert!(!child_metadata(&warning(None), parent));
    }

    #[test]
    fn shell_excerpt_is_all_or_nothing_and_never_decodes_a_status_from_text() {
        let guard: TaskTextCheck = Box::new(|text| !text.contains("PRIVATE_VALUE"));
        let mut stream = Stream::new(false);
        for value in [
            "Exit code: 7\n",
            "before\nPRIVATE_VALUE\nExit code: 2\n",
            "before\nAuthorization: synthetic\nExit code: 2\n",
            "before\nExit code: 0\nExit code: 2\n",
            "before\nbad\u{202e}\nExit code: 2\n",
            "before\r\nbad\r\nExit code: 2\n",
            "before\n\u{1b}[1A\nExit code: 2\n",
            &format!("{}Exit code: 2\n", "row\n".repeat(41)),
            &format!("{}\nExit code: 2\n", "X".repeat(PER_FAILURE)),
        ] {
            let mut out = vec![];
            stream
                .shell_failure(&mut out, value, 2, Some(&guard))
                .unwrap();
            assert_eq!(out, b"  [shell output omitted]\n");
        }
        let mut out = vec![];
        stream
            .shell_failure(&mut out, "failed\nExit code: 2\n", 2, None)
            .unwrap();
        assert_eq!(out, b"  [shell output omitted]\n");
        stream.remaining = 21;
        let mut out = vec![];
        for _ in 0..2 {
            stream
                .shell_failure(&mut out, "failed\nExit code: 2\n", 2, Some(&guard))
                .unwrap();
        }
        assert_eq!(out, b"  | failed\n  [shell output omitted]\n");
    }
}
