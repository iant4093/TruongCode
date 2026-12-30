//! A server response is untrusted plain text. Keep it separate from the
//! real controls, never parse markup, and show when only a page is visible.
use super::{centered_rect, modal_block, truncate_display, Frame, Rect, Theme};
use crate::tui::{
    markdown::{wrap_line, WrapMode},
    mcp_prompt::{Content, Invocation, List, Panel, Phase},
};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};

fn rect(area: Rect, menu: &Panel) -> Rect {
    // A long command can exceed the ordinary width even when the terminal
    // has room. Never require more space for optional argument hints.
    let width = match &menu.content {
        Content::Browse(list) => list.selection().map_or(106, |binding| {
            let name = Line::raw(binding.info.command.as_str()).width();
            u16::try_from(name.saturating_add(6))
                .unwrap_or(u16::MAX)
                .max(106)
        }),
        Content::Request(_) => 106,
    };
    centered_rect(
        area,
        area.width.saturating_sub(2).min(width),
        area.height.saturating_sub(2).min(23),
    )
}

struct Page {
    header: Vec<Line<'static>>,
    body: Vec<Line<'static>>,
    size: usize,
}

fn request_page(req: &Invocation, width: usize, height: usize) -> Page {
    let info = &req.binding.info;
    let receiver = if matches!(req.phase, Phase::Preview(_)) {
        format!("To model · {}", req.model)
    } else {
        format!("/{} · {} values", info.command, req.supplied)
    };
    let header = [
        format!("Server · {}", info.server),
        format!("Prompt · {}", info.name),
        receiver,
    ]
    .into_iter()
    .flat_map(|text| wrap_line(Line::raw(text), width, WrapMode::Hard, &[]))
    .collect::<Vec<_>>();
    let body = match &req.phase {
        Phase::Confirm => {
            let mut text = vec!["Fetch this template from the server?".to_owned()];
            if req.supplied > 0 {
                text.push("Values from your draft go to the server.".to_owned());
                text.push(info.argument_hint());
            }
            text.push("Review its reply before sending to chat.".to_owned());
            text
        }
        Phase::Loading => vec!["Waiting for the server…".to_owned()],
        Phase::Preview(text) => text.lines().map(str::to_owned).collect(),
    }
    .into_iter()
    .flat_map(|s| wrap_line(Line::raw(s), width.saturating_sub(2), WrapMode::Hard, &[]))
    .collect();
    Page {
        size: height.saturating_sub(header.len() + 1),
        header,
        body,
    }
}

fn dimensions(rect: Rect) -> (usize, usize) {
    (
        rect.width.saturating_sub(2) as usize,
        rect.height.saturating_sub(2) as usize,
    )
}

pub(super) fn prepare(area: Rect, menu: &mut Panel, eligible: bool) {
    let (width, height) = dimensions(rect(area, menu));
    menu.disarm();
    if width < 42 || height < 6 || !eligible || menu.paste_blocked {
        return;
    }
    match &menu.content {
        Content::Browse(list) => {
            menu.page = height - 3;
            if list.selection().is_some_and(|binding| {
                let label = truncate_display(&binding.info.usage(), width.saturating_sub(2));
                label.starts_with(&format!("/{}", binding.info.command))
            }) {
                menu.mark_visible(area.as_size());
            }
        }
        Content::Request(req) => {
            let page = request_page(req, width, height);
            menu.page = page.size;
            menu.max = page.body.len().saturating_sub(menu.page);
            menu.top = menu.top.min(menu.max);
            if menu.page >= 2 {
                menu.mark_visible(area.as_size());
            }
        }
    }
}

fn browse(
    list: &List,
    width: usize,
    height: usize,
    accent: Style,
    ready: bool,
    search_row: Line<'static>,
) -> Vec<Line<'static>> {
    let mut rows = vec![search_row];
    let size = height.saturating_sub(3);
    let top = list
        .selected
        .saturating_sub(size / 2)
        .min(list.matches.len().saturating_sub(size));
    for (n, &i) in list.matches.iter().enumerate().skip(top).take(size) {
        let info = &list.rows[i].info;
        let text = truncate_display(&info.usage(), width.saturating_sub(2));
        rows.push(if n == list.selected {
            Line::styled(format!("› {text}"), accent)
        } else {
            Line::raw(format!("  {text}"))
        });
    }
    if let Some(binding) = list.selection() {
        let info = &binding.info;
        rows.resize(height - 2, Line::default());
        rows.push(Line::raw(truncate_display(
            &format!("{} / {} · {}", info.server, info.name, info.argument_hint()),
            width,
        )));
        rows.push(Line::styled(
            if ready {
                "Enter insert · Quote multi-word values"
            } else {
                "Enlarge or focus to review"
            },
            accent,
        ));
    } else {
        rows.push(Line::raw("No matching connected MCP prompts."));
    }
    rows
}

pub(super) fn draw(frame: &mut Frame, area: Rect, menu: &Panel, theme: &Theme) {
    let rect = rect(area, menu);
    let title = match &menu.content {
        Content::Browse(_) => "MCP prompts",
        Content::Request(req) if matches!(req.phase, Phase::Preview(_)) => {
            "MCP prompt · Review reply"
        }
        _ => "MCP prompt · Review request",
    };
    let (width, height) = dimensions(rect);
    let (block, search_row) = match &menu.content {
        Content::Browse(list)
            if !menu.paste_blocked && !list.filter_rejected && width >= 42 && height >= 6 =>
        {
            super::mcp::search(
                format!("{title} · {} of {}", list.matches.len(), list.total()),
                super::mcp::Search::Prompts(&list.query),
                list.matches.len(),
                width,
                theme,
            )
        }
        _ => (
            modal_block(title.to_owned(), theme.accent, theme),
            Line::default(),
        ),
    };
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let accent = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    let small = || vec![Line::raw("Enlarge to review · Esc cancel")];
    let rows = if menu.paste_blocked {
        vec![
            Line::styled("Paste ignored", accent),
            Line::raw("Esc to return to your draft"),
        ]
    } else if matches!(&menu.content, Content::Browse(list) if list.filter_rejected) {
        vec![
            Line::styled("Filter rejected", Style::new().fg(theme.warning)),
            Line::styled("Ctrl+U clear filter", accent),
        ]
    } else if width < 42 || height < 6 {
        small()
    } else {
        match &menu.content {
            Content::Browse(list) => {
                browse(list, width, height, accent, menu.visible(), search_row)
            }
            Content::Request(req) => {
                let mut page = request_page(req, width, height);
                if page.size < 2 {
                    small()
                } else if !menu.visible() && !matches!(req.phase, Phase::Loading) {
                    vec![Line::raw("Focus to review · Esc cancel")]
                } else {
                    let mut lines = page.header;
                    let total = page.body.len();
                    let first = menu.top.min(total.saturating_sub(page.size));
                    for mut line in page.body.drain(first..).take(page.size) {
                        line.spans.insert(0, Span::styled("│ ", accent));
                        lines.push(line);
                    }
                    lines.resize(height - 1, Line::default());
                    let key = match req.phase {
                        Phase::Confirm => "Ctrl+Y fetch",
                        Phase::Loading => "Esc cancel",
                        Phase::Preview(_) => "Enter send all",
                    };
                    let hint = if total > page.size {
                        format!("{key} · ↑↓ {}–{}/{total}", first + 1, first + page.size)
                    } else {
                        key.to_owned()
                    };
                    lines.push(Line::styled(hint, accent));
                    lines
                }
            }
        }
    };
    frame.render_widget(
        Paragraph::new(rows).style(Style::new().fg(theme.text)),
        inner,
    );
}
