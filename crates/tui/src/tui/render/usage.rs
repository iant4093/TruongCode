//! Per-step usage, newest first. Compute context from a single request,
//! including the provider's cache convention, never by summing a session.
use super::{
    centered_rect, modal_block, truncate_display, AppState, Clear, Frame, Line, Modifier,
    Paragraph, Rect, Style, Theme,
};
use crate::tui::{
    state::format_tokens,
    usage::history::{History, Sample},
};

fn bar(sample: &Sample<'_>) -> String {
    const LEN: u64 = 12;
    let Some((used, limit)) = sample.context().zip(sample.window()) else {
        return " ".repeat(LEN as usize);
    };
    let on = used.min(limit).saturating_mul(LEN).div_ceil(limit);
    "━".repeat(on as usize) + &"·".repeat((LEN - on) as usize)
}

fn count(n: Option<u64>) -> String {
    n.map_or_else(|| "—".into(), |v| v.to_string())
}

pub(super) fn draw(frame: &mut Frame, area: Rect, view: &History, state: &AppState, theme: &Theme) {
    if !view.valid(state) {
        return;
    }
    let total = view.len();
    let position = if total == 0 {
        String::new()
    } else {
        format!(" · {} / {total}", view.selected + 1)
    };
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(94),
        area.height.min(9 + total.min(16) as u16),
    );
    let block = modal_block(format!("Step usage{position}"), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let width = usize::from(inner.width);
    let height = usize::from(inner.height);
    if total == 0 {
        frame.render_widget(
            Paragraph::new("No usage reported for visible steps."),
            inner,
        );
        return;
    }
    if width < 21 || height < 3 {
        frame.render_widget(Paragraph::new("Resize for usage"), inner);
        return;
    }
    let muted = theme.muted_style();
    let selected = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    let Some(current) = view.sample(state, view.selected) else {
        return;
    };
    let (input, output, read, write) = current.usage();
    let mut details = vec![
        format!("{} · {}", current.cost(), current.label()),
        format!("In {} · Out {output}", count(input)),
        format!("Cache {read} read · {write} written"),
        format!(
            "Context {} / {}",
            count(current.context()),
            count(current.window())
        ),
    ];
    if width >= 58 {
        details = vec![
            format!(
                "In {} · Out {output} · Cache {read} read / {write} written",
                count(input)
            ),
            format!(
                "Context {} / {} · {} · {}",
                count(current.context()),
                count(current.window()),
                current.cost(),
                current.label()
            ),
        ];
    }
    if height >= 8 {
        details.insert(0, String::new());
        details.push(
            if width >= 60 {
                "Visible steps · newest first · Enter to jump · Esc to close"
            } else {
                "Enter jump · Esc close"
            }
            .into(),
        );
    }
    details.truncate(height.saturating_sub(2));
    let capacity = (height - 1 - details.len()).min(total);
    let start = view
        .selected
        .saturating_sub(capacity / 2)
        .min(total - capacity);
    let wide = width >= 58;
    let title = if wide {
        "  Context   Used  Window              Cost  Model"
    } else if width >= 33 {
        "  Context   Used      Cost  Model"
    } else {
        "  Context   Used"
    };
    let mut lines = vec![Line::styled(title, muted)];
    for row in start..start + capacity {
        let Some(sample) = view.sample(state, row) else {
            continue;
        };
        let (cursor, style) = if row == view.selected {
            ("›", selected)
        } else {
            (" ", Style::new().fg(theme.text))
        };
        let tokens = sample.context().map_or_else(|| "—".into(), format_tokens);
        let mut text = format!("{cursor} {tokens:>7} {:>6}", sample.rate());
        if wide {
            text.push_str(&format!("  {}", bar(&sample)));
        }
        if width >= 33 {
            text.push_str(&format!(" {:>9}  {}", sample.cost(), sample.label()));
        }
        lines.push(Line::styled(truncate_display(&text, width), style));
    }
    for detail in details {
        lines.push(Line::styled(truncate_display(&detail, width), muted));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}
