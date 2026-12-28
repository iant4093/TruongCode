//! A pending prompt is never part of the saved transcript or the native
//! Mini surface. Require contiguous review before a physical action.
use super::{modal_block, timeline, AppState, Clear, Frame, Line, Paragraph, Style, Theme};
use crate::tui::find::timeline::Page;

pub(super) fn draw(frame: &mut Frame, state: &AppState) -> Option<Page> {
    let area = frame.area();
    let theme = Theme::default();
    frame.render_widget(Clear, area);
    let warning = Style::new().fg(theme.warning);
    let blocked = |frame: &mut Frame, text: &'static str| {
        frame.render_widget(
            Paragraph::new(text)
                .style(warning)
                .wrap(ratatui::widgets::Wrap { trim: true }),
            area,
        );
        None
    };
    let Some((menu, row, prompt)) = state.pending_steer_view() else {
        return blocked(frame, "Pending steer changed. Check delivery. Esc close");
    };
    const SMALL: &str = "Enlarge to review pending steer · Esc close";
    if area.width < 44 || area.height < 11 {
        return blocked(frame, SMALL);
    }
    let width = usize::from(area.width - 2);
    let reserve = menu.restart.is_some() && area.height >= 12;
    let size = usize::from(area.height) - 8 - usize::from(reserve);
    let Some((rows, page)) = timeline::prompt_page(prompt, width, size, &menu.page, &theme) else {
        return blocked(frame, SMALL);
    };
    let (index, count) = menu.position();
    let panel = modal_block(
        format!("Pending steer {index} of {count}"),
        theme.accent,
        &theme,
    );
    let inner = panel.inner(area);
    let mut body = vec![
        Line::styled(
            if row.queued {
                "From queue · original stays paused"
            } else {
                "Direct prompt · withdraw before delivery"
            },
            theme.muted_style(),
        ),
        Line::styled(
            format!(
                "Rows {}–{} of {}",
                page.top + 1,
                (page.top + size).min(page.total),
                page.total
            ),
            theme.muted_style(),
        ),
    ];
    body.extend(rows.into_iter().skip(page.top).take(size));
    body.resize(2 + size, Line::default());
    let detail = if !page.complete() {
        "PgDn to review the rest"
    } else if menu.deleting {
        "Del again to discard this prompt"
    } else if row.queued {
        "Ctrl+Q / F8 Withdraw and keep paused"
    } else {
        "Ctrl+U Restore to draft · Del Discard"
    };
    let park = if !page.complete() || row.queued || menu.deleting {
        ""
    } else if row.park {
        "Ctrl+Q / F8 Move to paused queue"
    } else {
        "Move unavailable for this prompt"
    };
    body.push(Line::styled(
        "Shells already moved stay in background.",
        theme.muted_style(),
    ));
    body.push(Line::styled(
        detail,
        if menu.deleting {
            warning
        } else {
            Style::new().fg(theme.accent_soft)
        },
    ));
    body.push(Line::styled(park, theme.muted_style()));
    if reserve {
        let hint = if menu.can_restart(&page, area.as_size()) {
            "Ctrl+Y Stop and run this steer · paid turn"
        } else {
            ""
        };
        body.push(Line::styled(hint, warning));
    }
    body.push(Line::styled(
        "↑↓ Select · PgUp/Dn Read · Esc Close",
        theme.muted_style(),
    ));
    if body.iter().any(|line| line.width() > width) {
        return blocked(frame, SMALL);
    }
    frame.render_widget(panel, area);
    frame.render_widget(Paragraph::new(body), inner);
    Some(page)
}
