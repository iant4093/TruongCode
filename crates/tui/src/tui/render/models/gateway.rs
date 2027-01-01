//! Draw every field needed for a decision. If it cannot fit, show
//! a resize hint and leave the corresponding key unarmed.
use super::{
    centered_rect, modal_block, truncate_display, visible_window, AppState, Clear, Frame, Line,
    Modifier, Paragraph, Rect, Span, Style, Theme,
};
use crate::tui::models::gateway::{Menu, Page};
use opencode_integrations::config::gateway_models::{Candidate, Gateway};

#[derive(Clone, Copy)]
enum Tone {
    Normal,
    Muted,
    Warning,
    Focus,
    Action,
}
use Tone::{Action, Focus, Muted, Normal, Warning};
type Rows = Vec<(Tone, String)>;

fn number(n: Option<u32>) -> String {
    n.map_or_else(|| "unknown".to_owned(), |n| n.to_string())
}

fn review(rows: &mut Rows, row: &Candidate, width: usize, connected: bool) {
    let model = row.model();
    // Both IDs are ASCII. Wrap without ellipses or hidden suffixes.
    for (label, id) in [("Model", model.id.as_str()), ("Local ID", row.local_id())] {
        if label == "Local ID" && id == model.id {
            continue;
        }
        rows.push((Muted, label.to_owned()));
        let mut tail = id;
        while !tail.is_empty() {
            let (part, next) = tail.split_at(tail.len().min(width));
            rows.push((Focus, part.to_owned()));
            tail = next;
        }
    }
    if model.id.starts_with('~') {
        rows.push((Warning, "Rolling alias. Model and rates can change.".into()));
    }
    rows.push((
        Normal,
        format!(
            "Context {} · Output {}",
            number(model.context_window),
            number(model.max_output)
        ),
    ));
    if let Some(cap) = model.max_input {
        rows.push((
            Normal,
            format!(
                "Input limit {}",
                cap.min(model.context_window.unwrap_or(cap))
            ),
        ));
    }
    if model.max_output.is_some_and(|n| n > 256_000) {
        rows.push((Muted, "TruongCode caps replies at 256,000 tokens.".into()));
    }
    let mut capabilities = "Tools".to_owned();
    if model.vision == Some(true) {
        capabilities.push_str(" · Images")
    }
    if model.pdf == Some(true) {
        capabilities.push_str(" · PDFs")
    }
    if model
        .reasoning
        .unwrap_or_else(|| model.efforts.as_ref().is_some_and(|v| !v.is_empty()))
    {
        capabilities.push_str(" · Reasoning")
    }
    rows.push((Normal, capabilities));

    let rate = |price: Option<f64>| {
        price.map_or_else(
            || "unknown".to_owned(),
            |v| {
                let decimal = format!("${v}");
                // Very small non-zero rates must not display as zero. Rust's
                // shortest lossless exponent form also bounds the review width.
                if decimal.len() > 20 {
                    let exp = format!("${v:e}");
                    if exp.len() < decimal.len() {
                        return exp;
                    }
                }
                decimal
            },
        )
    };
    let input = rate(model.input_cost_per_mtok);
    let output = rate(model.output_cost_per_mtok);
    let both = format!("Per 1M tokens · {input} in · {output} out");
    if Span::raw(&both).width() <= width {
        rows.push((Normal, both));
    } else {
        rows.push((Normal, format!("Per 1M in · {input}")));
        rows.push((Normal, format!("Per 1M out · {output}")));
    }
    rows.push((
        Muted,
        "Saves globally. Keeps this chat and defaults.".into(),
    ));
    if connected {
        rows.push((Action, "a Add model · Esc Back".into()));
    } else {
        rows.push((Warning, "Connect this provider first with /connect.".into()));
        rows.push((Action, "Esc Back".into()));
    }
}

pub(super) fn fits(area: Rect, menu: &Menu) -> bool {
    content(area, menu).is_some()
}

fn content(area: Rect, menu: &Menu) -> Option<Rows> {
    let width = usize::from(area.width.saturating_sub(4).min(90));
    let height = usize::from(area.height.saturating_sub(3).min(22));
    if width < 46 || height < 5 {
        return None;
    }
    let mut rows = Vec::new();
    match menu.page {
        Page::Providers => {
            rows.push((Muted, "Choose a public model list.".into()));
            for (provider, label) in [
                (Gateway::OpenRouter, "OpenRouter · openrouter.ai"),
                (Gateway::Vercel, "Vercel · ai-gateway.vercel.sh"),
            ] {
                rows.push(if provider == menu.provider {
                    (Focus, format!("› {label}"))
                } else {
                    (Normal, format!("  {label}"))
                });
            }
            rows.push((Muted, "No key or chat content is sent.".into()));
            if let Some(error) = menu.notice {
                rows.push((Warning, truncate_display(error, width)));
            }
            rows.push((Action, "↑ ↓ Choose · Enter Fetch · Esc Back".into()));
        }
        Page::Fetching => {
            rows.push((Normal, "Fetching public model information…".into()));
            rows.push((Action, "Esc Cancel".into()));
        }
        Page::Models => {
            let review = menu.review.as_ref()?;
            let count = menu.matches.len();
            let suffix = if review.omitted() > 0 {
                format!(" · {} skipped", review.omitted())
            } else {
                String::new()
            };
            rows.push((
                Muted,
                format!("{} of {} available{}", count, review.models().len(), suffix),
            ));
            let from = menu.query.len().saturating_sub(width.saturating_sub(8));
            rows.push((Action, format!("Find › {}▌", &menu.query[from..])));
            if count == 0 {
                rows.push((
                    Normal,
                    if review.models().is_empty() {
                        "No models to add."
                    } else {
                        "No matching models."
                    }
                    .to_owned(),
                ));
            } else {
                let budget = height.saturating_sub(4).max(1);
                let start = visible_window(menu.index, count, budget);
                for at in start..(start + budget).min(count) {
                    let id = menu.result(at)?.model().id.as_str();
                    let (tone, mark) = if menu.index == at {
                        (Focus, "›")
                    } else {
                        (Normal, " ")
                    };
                    rows.push((tone, format!("{mark} {}", truncate_display(id, width - 2))));
                }
                let m = menu.result(menu.index)?.model();
                rows.push((
                    Muted,
                    format!(
                        "Context {} · Output {}",
                        number(m.context_window),
                        number(m.max_output)
                    ),
                ));
            }
            if let Some(reason) = menu.notice {
                rows.push((Warning, truncate_display(reason, width)));
            } else {
                rows.push((Action, "↑ ↓ Browse · Enter Review · Ctrl+U Clear".into()));
            }
        }
        Page::Confirm => review(&mut rows, menu.result(menu.index)?, width, menu.connected),
    }
    (rows.len() <= height && rows.iter().all(|(_, s)| Span::raw(s).width() <= width))
        .then_some(rows)
}

pub(super) fn draw(frame: &mut Frame, area: Rect, menu: &Menu, state: &AppState, theme: &Theme) {
    let title = match menu.page {
        Page::Providers => "Find gateway models",
        _ if menu.provider == Gateway::OpenRouter => "OpenRouter",
        _ => "Vercel AI Gateway",
    };
    let rows = if !menu.current(state) {
        vec![(Warning, "Chat changed · Esc Back".to_owned())]
    } else {
        content(area, menu)
            .unwrap_or_else(|| vec![(Warning, "Enlarge to review · Esc Back".to_owned())])
    };
    let bounds = centered_rect(
        area,
        area.width.saturating_sub(2).min(92),
        (rows.len() as u16 + 2).min(area.height),
    );
    let lines = rows
        .into_iter()
        .map(|(kind, text)| {
            let style = match kind {
                Normal => theme.base(),
                Muted => theme.muted_style(),
                Warning => Style::new().fg(theme.warning),
                Focus => Style::new()
                    .fg(theme.text)
                    .bg(theme.selection_bg)
                    .add_modifier(Modifier::BOLD),
                Action => Style::new().fg(theme.accent_soft),
            };
            Line::styled(text, style)
        })
        .collect::<Vec<_>>();
    frame.render_widget(Clear, bounds);
    frame.render_widget(
        Paragraph::new(lines).block(modal_block(title.into(), theme.accent, theme)),
        bounds,
    );
}
