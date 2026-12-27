use super::*;
use crate::tui::checkout::remove::Prompt;

fn review_lines(outer: Rect, prompt: &Prompt, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let plan = &prompt.review.as_ref()?.plan;
    let width = usize::from(outer.width.saturating_sub(2));
    let body = Style::new().fg(theme.text);
    let warning = Style::new().fg(theme.warning);
    if width < 46 {
        return None;
    }
    let mut lines = path_rows("Repository", plan.repo_root(), width, body);
    lines.extend(path_rows("Remove", plan.destination(), width, warning));
    lines.extend(path_rows("Branch", &plan.entry().branch, width, body));
    lines.extend(path_rows("Commit", &plan.entry().head, width, body));
    lines.push(Line::default());
    lines.extend(render_text_block("Only this clean worktree will be removed. Its branch and commits will be kept. This cannot be undone.",width,body,&[]));
    lines.push(Line::styled(
        "Ctrl+D again to confirm · Esc Cancel",
        warning,
    ));
    (lines.len() <= usize::from(outer.height.saturating_sub(2))
        && lines.iter().all(|line| line.width() <= width))
    .then_some(lines)
}

pub(in crate::tui::render) fn fits(area: Rect, prompt: &Prompt) -> bool {
    review_lines(bounds(area), prompt, &Theme::default()).is_some()
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    prompt: &Prompt,
    error: Option<&'static str>,
    theme: &Theme,
) {
    let outer = bounds(area);
    let width = usize::from(outer.width.saturating_sub(2)).max(1);
    let height = usize::from(outer.height.saturating_sub(2));
    let warning = Style::new().fg(theme.warning);
    let (title, lines) = if let Some(message) = error {
        let mut rows = render_text_block(message, width, warning, &[]);
        for file in &prompt.examples {
            let next = path_rows("Change", file, width, Style::new().fg(theme.text));
            if rows.len() + next.len() + 1 > height {
                break;
            }
            rows.extend(next);
        }
        rows.push(Line::styled("Esc Return to worktrees", theme.muted_style()));
        ("Worktree kept", rows)
    } else if let Some(rows) = review_lines(outer, prompt, theme) {
        ("Remove worktree?", rows)
    } else {
        (
            "Worktree",
            vec![
                Line::styled("Enlarge to review", warning),
                Line::raw("Esc Cancel"),
            ],
        )
    };
    let rect = centered_rect(outer, outer.width, outer.height.min(lines.len() as u16 + 2));
    let block = modal_block(title.to_owned(), theme.warning, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(lines), inner);
}
