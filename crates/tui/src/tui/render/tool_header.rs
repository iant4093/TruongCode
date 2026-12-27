//! Prefer a readable name and a complete outcome over a partial time or
//! return code. The glyph still identifies the status in the tightest panes.
use super::{Span, ToolCard, ToolStatus};

pub(super) fn fit(
    full: String,
    card: &ToolCard,
    worker: bool,
    heading: &str,
    available: usize,
    separator: &str,
) -> String {
    let room = available.saturating_sub(heading.len().min(4));
    let width = Span::raw(full.as_str()).width();
    // Tool headings contain only checked ASCII. Keep samples and durations
    // whenever the tool can still be identified at a glance.
    if width + heading.len().min(16) <= available {
        return full;
    }
    let short = match card.status {
        ToolStatus::Running => "running",
        ToolStatus::Unknown => "unknown",
        ToolStatus::Cancelled => "cancelled",
        ToolStatus::Completed if worker => "active",
        ToolStatus::Error | ToolStatus::Completed if card.exit_code.is_some() && width <= room => {
            // The caller already shortened this to keep the exact code.
            return full;
        }
        ToolStatus::Error => "failed",
        ToolStatus::Completed => return String::new(),
    };
    let compact = format!("{separator}{short}");
    if Span::raw(compact.as_str()).width() <= room {
        compact
    } else {
        String::new()
    }
}
