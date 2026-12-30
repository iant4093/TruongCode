//! Per-step usage, newest first. Compute context from a single request,
//! including the provider's cache convention, never by summing a session.
use super::{
    centered_rect, modal_block, truncate_display, AppState, Clear, Frame, Line, Modifier,
    Paragraph, Rect, Style, Theme,
};
use crate::tui::{
    state::format_tokens,
    usage::{
        history::{History, Sample},
        window_space,
    },
};

fn bar(sample: &Sample<'_>) -> String {
    const LEN: u64 = 12;
    let Some((used, limit)) = sample.context().zip(sample.window()) else {
        return " ".repeat(LEN as usize);
    };
    // Round to the nearest cell, reserving empty and full for the endpoints.
    // Below the limit the numerator is bounded by the model's u32 window.
    let on = if used == 0 {
        0
    } else if used >= limit {
        LEN
    } else {
        ((used * LEN + limit / 2) / limit).clamp(1, LEN - 1)
    };
    "━".repeat(on as usize) + &"·".repeat((LEN - on) as usize)
}

fn count(n: Option<u64>) -> String {
    n.map_or_else(|| "—".into(), |v| v.to_string())
}

fn context_detail(sample: &Sample<'_>, width: usize) -> (String, Option<String>) {
    let used = sample.context();
    let limit = sample.window();
    let space = used.zip(limit).map(|(n, w)| window_space(n, w));
    let (used, limit) = (count(used), count(limit));
    let mut context = format!("Context {used} / {limit}");
    if context.chars().count() > width {
        context = format!("{used}/{limit}");
        if context.chars().count() + 4 <= width {
            context.insert_str(0, "Ctx ");
        } else if context.chars().count() > width {
            // Even the two unlabelled counters can exceed 21 columns.
            return (format!("Window {limit}"), Some(format!("Used {used}")));
        }
    }
    if let Some(space) = &space {
        if context.chars().count() + 3 + space.len() <= width {
            return (format!("{context} · {space}"), None);
        }
    }
    (context, space)
}

pub(super) fn draw(frame: &mut Frame, area: Rect, view: &History, state: &AppState, theme: &Theme) {
    if !view.valid(state) {
        return;
    }
    let estimate = view.estimate(state);
    if let Some(estimate) = estimate.filter(|_| view.estimate_open) {
        draw_estimate(frame, area, estimate, theme);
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
    let title = if estimate.is_some() {
        if rect.width >= 46 {
            format!("Step usage{position} · Tab for estimate")
        } else {
            "Usage · Tab estimate".to_owned()
        }
    } else {
        format!("Step usage{position}")
    };
    let block = modal_block(title, theme.accent, theme);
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
    let (context, extra) = context_detail(&current, width);
    let mut details = if width >= 58 {
        let cost = current.cost();
        let summary = if context.chars().count() + 3 + cost.chars().count() <= width {
            format!("{context} · {cost} · {}", current.label())
        } else {
            context
        };
        vec![
            format!(
                "In {} · Out {output} · Cache {read} read / {write} written",
                count(input)
            ),
            summary,
        ]
    } else {
        vec![
            format!("{} · {}", current.cost(), current.label()),
            format!("In {} · Out {output}", count(input)),
            format!("Cache {read} read · {write} written"),
            context,
        ]
    };
    // Use the spacer for a second context line on narrow terminals without
    // taking a row from the scrollable step list.
    if let Some(line) = extra {
        if height >= 8 || height > details.len() + total + 1 {
            details.push(line);
        }
    } else if height >= 8 {
        details.insert(0, String::new());
    }
    if height >= 8 {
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

fn draw_estimate(
    frame: &mut Frame,
    area: Rect,
    estimate: opencode_core::agent::ContextEstimate,
    theme: &Theme,
) {
    // On short terminals retain the original nine rows rather than
    // cutting off the total when a request contains every source.
    let rows_for = |mut e: opencode_core::agent::ContextEstimate, grouped: bool| {
        if grouped {
            e.conversation = e
                .conversation
                .saturating_add(std::mem::take(&mut e.reasoning));
            for part in [
                &mut e.shell_results,
                &mut e.web_results,
                &mut e.skill_results,
                &mut e.resource_results,
            ] {
                e.tool_results = e.tool_results.saturating_add(std::mem::take(part));
            }
        }
        [
            ("Instructions", e.instructions),
            ("Tool schemas", e.tool_definitions),
            ("Conversation", e.conversation),
            ("Reasoning", e.reasoning),
            ("Tool inputs", e.tool_inputs),
            ("File results", e.file_results),
            ("Worker results", e.worker_results),
            ("Shell output", e.shell_results),
            ("Web results", e.web_results),
            ("Skills", e.skill_results),
            ("MCP resources", e.resource_results),
            ("Other tools", e.tool_results),
            ("Media", e.media),
            ("Summaries", e.summaries),
        ]
    };
    let mut rows = rows_for(estimate, false);
    let grouped = rows.iter().filter(|(_, n)| *n > 0).count() + 4 > usize::from(area.height);
    if grouped {
        rows = rows_for(estimate, true);
    }
    let used = rows.iter().filter(|(_, n)| *n != 0).count();
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(56),
        area.height.min(used as u16 + 6),
    );
    let title = if grouped && rect.width >= 31 {
        "Estimated input · grouped"
    } else {
        "Estimated input"
    };
    let block = modal_block(title.to_owned(), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let width = usize::from(inner.width);
    let height = usize::from(inner.height);
    if width < 21 || height < used + 2 {
        frame.render_widget(Paragraph::new("Resize · Tab back"), inner);
        return;
    }
    let label_width = if width >= 25 { 14 } else { 12 };
    let mut lines = Vec::new();
    let accent = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    for (label, value) in rows
        .into_iter()
        .filter(|(_, v)| *v > 0)
        .chain([("Total", estimate.total())])
    {
        let label = match label {
            "Worker results" if width < 25 => "Workers",
            "MCP resources" if width < 25 => "MCP data",
            _ => label,
        };
        let mut count = value.to_string();
        if count.len() + label_width + 1 > width {
            count = format_tokens(value);
            if count.len() + label_width + 1 > width {
                count = format!("{:.1e}", value as f64);
            }
        }
        let bar_width = width.saturating_sub(26);
        let bar = if label != "Total" && bar_width >= 4 && estimate.total() > 0 {
            let filled = (u128::from(value) * bar_width as u128)
                .div_ceil(u128::from(estimate.total())) as usize;
            format!("  {}", "━".repeat(filled.min(bar_width)))
        } else {
            String::new()
        };
        let text = format!("{label:<label_width$} {count:>7}{bar}");
        lines.push(Line::styled(
            truncate_display(&text, width),
            if label == "Total" {
                accent
            } else {
                Style::new().fg(theme.text)
            },
        ));
    }
    if height >= used + 3 && width >= 37 {
        lines.push(Line::styled(
            "Input estimate only · excludes output",
            theme.muted_style(),
        ));
    }
    lines.push(Line::styled(
        if width >= 34 {
            "Tab usage · Enter jump · Esc close"
        } else {
            "Tab usage · Esc close"
        },
        theme.muted_style(),
    ));
    frame.render_widget(Paragraph::new(lines), inner);
}
