//! Synthetic observations use the user transport. A copied envelope can
//! look exactly like one, so this projection grants no authority. It only
//! emits fixed labels, bounded counts, numeric statuses and native IDs.
use super::{AppState, Style, Theme};
use opencode_core::background_shells::is_valid_shell_id;
use serde::Deserialize;

#[derive(Clone, Copy)]
enum Tone {
    Neutral,
    Done,
    Failed,
    Stopped,
}

pub(in crate::tui) struct Report {
    pub(in crate::tui) label: String,
    tone: Tone,
}

impl Report {
    pub(super) fn style(&self, theme: &Theme) -> Style {
        Style::new().fg(match self.tone {
            Tone::Neutral => theme.muted,
            Tone::Done => theme.success,
            Tone::Failed => theme.error,
            Tone::Stopped => theme.warning,
        })
    }
}

/// Find and the transcript must agree on the same displayed label. The
/// checked ID is ASCII and no free-form body text enters this projection.
pub(in crate::tui) fn for_view(state: &AppState, text: &str) -> Report {
    let mut report = describe(text, state.quiet_mini() || state.view.hide_tool_details);
    if state.ascii_mini() {
        report.label = report.label.replace(" · ", " - ");
    }
    report
}

pub(in crate::tui) fn describe(text: &str, private: bool) -> Report {
    let text = text.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}');
    let shell = text.starts_with("<background-result");
    let parsed = if shell {
        shell_report(text, private)
    } else {
        worker_report(text)
    };
    parsed.unwrap_or_else(|| Report {
        label: if shell {
            "Shell report"
        } else {
            "Worker report"
        }
        .into(),
        tone: Tone::Neutral,
    })
}

fn field<'a>(text: &'a str, key: &str) -> Option<(&'a str, &'a str)> {
    text.strip_prefix(key)?.strip_prefix("=\"")?.split_once('"')
}

fn shell_report(text: &str, private: bool) -> Option<Report> {
    if !text.ends_with("</background-result>") {
        return None;
    }
    let header = text.lines().next()?.strip_suffix('>')?;
    if header.len() > 144 {
        return None;
    }
    let (id, rest) = field(header, "<background-result shell_id")?;
    if !is_valid_shell_id(id) {
        return None;
    }
    let (status, attr) = field(rest, " status")?;
    let (detail, failed) = if attr.is_empty() {
        (String::new(), false)
    } else {
        let signal = attr.starts_with(" signal");
        let (value, end) = field(attr, if signal { " signal" } else { " exit_code" })?;
        let code = value.parse::<i32>().ok()?;
        if !end.is_empty() || code.to_string() != value || signal && code <= 0 {
            return None;
        }
        let detail = if signal {
            format!(" · signal {code}")
        } else {
            // The signed wait status carries all 32 bits of a Windows exit.
            format!(" · exit {}", code.cast_unsigned())
        };
        (detail, code != 0)
    };
    let (outcome, tone) = match status {
        "exited" if failed => ("failed", Tone::Failed),
        "exited" => ("finished", Tone::Done),
        "killed" => ("cancelled", Tone::Stopped),
        "timed_out" => ("timed out", Tone::Failed),
        _ => return None,
    };
    let mut label = format!("Shell {outcome}{detail}");
    if !private {
        label.push_str(" · ");
        label.push_str(id);
    }
    Some(Report { label, tone })
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Deserialize)]
struct Worker {
    status: Outcome,
}

fn worker_report(text: &str) -> Option<Report> {
    if text.len() > 512 * 1024 || !opencode_core::agent::starts_with_background_result(text) {
        return None;
    }
    let (_, body) = text.split_once(": ")?;
    let json = if let Some((json, pending)) = body.split_once("\nStill running: ") {
        if pending.contains(['\n', '\r']) {
            return None;
        }
        json
    } else {
        body
    };
    let rows: Vec<Worker> = serde_json::from_str(json).ok()?;
    if rows.is_empty() || rows.len() > 256 {
        return None;
    }
    let mut counts = [0; 3];
    for row in &rows {
        counts[match row.status {
            Outcome::Completed => 0,
            Outcome::Failed => 1,
            Outcome::Cancelled => 2,
        }] += 1;
    }
    let tone = if counts[1] > 0 {
        Tone::Failed
    } else if counts[2] > 0 {
        Tone::Stopped
    } else {
        Tone::Done
    };
    let mut label = String::from(if rows.len() == 1 { "Worker" } else { "Workers" });
    for (total, word) in counts.into_iter().zip(["finished", "failed", "cancelled"]) {
        if total > 0 {
            if rows.len() == 1 {
                label.push(' ')
            } else {
                label.push_str(&format!(" · {total} "));
            }
            label.push_str(word);
        }
    }
    Some(Report { label, tone })
}
