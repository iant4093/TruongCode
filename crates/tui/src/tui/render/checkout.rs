//! The confirmation requires every path, the branch, source commit and
//! action to fit on one screen. Reuse the move dialog's lossless path wrap.
use super::{
    centered_rect, modal_block, move_session::path_rows, render_text_block, Clear, Frame, Line,
    Paragraph, Rect, Style, Theme,
};
use crate::tui::checkout::{Form, Review};
pub(super) mod remove;

fn bounds(area: Rect) -> Rect {
    centered_rect(
        area,
        area.width.saturating_sub(2).min(120),
        area.height.saturating_sub(2),
    )
}

fn review_lines(area: Rect, review: &Review, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let width = usize::from(area.width.saturating_sub(2));
    if width < 38 {
        return None;
    }
    let body = Style::new().fg(theme.text);
    let accent = Style::new().fg(theme.accent);
    let mut rows = path_rows("From", &review.source.workspace_path, width, body);
    rows.extend(path_rows(
        "Source",
        &review.source_branch,
        width,
        theme.muted_style(),
    ));
    rows.extend(path_rows(
        "Commit",
        review.plan.head(),
        width,
        theme.muted_style(),
    ));
    rows.extend(path_rows("Branch", review.plan.branch(), width, accent));
    rows.extend(path_rows("To", review.plan.destination(), width, body));
    rows.push(Line::default());
    rows.extend(render_text_block(
        "Opens a new chat with committed files only. Your current chat and edits stay here. No startup script or hook runs.\nIf no model is configured there, this chat’s model will be used.",
        width, body, &[],
    ));
    rows.push(Line::styled(
        if review.draft.is_some() {
            "Enter Create and open"
        } else {
            "Enter Create and open · Esc Cancel"
        },
        accent,
    ));
    if let Some(draft) = &review.draft {
        rows.extend(render_text_block(
            &format!(
                "First message · {} characters · stays unsent for review in the new chat.",
                draft.chars().count()
            ),
            width,
            body,
            &[],
        ));
        rows.push(Line::styled(
            "Esc or Backspace Edit draft",
            theme.muted_style(),
        ));
    } else {
        rows.push(Line::styled("Backspace Edit name", theme.muted_style()));
    }
    (rows.len() <= usize::from(area.height.saturating_sub(2))
        && rows.iter().all(|line| line.width() <= width))
    .then_some(rows)
}

pub(super) fn fits(area: Rect, review: &Review) -> bool {
    review_lines(bounds(area), review, &Theme::default()).is_some()
}

fn draft_lines(
    outer: Rect,
    width: usize,
    form: &Form,
    text: &str,
    caret: usize,
    theme: &Theme,
) -> Option<Vec<Line<'static>>> {
    use crate::tui::markdown::{wrap_line, WrapMode};
    use ratatui::{style::Modifier, text::Span};

    if width < 38 {
        return None;
    }
    let accent = Style::new().fg(theme.accent);
    let body = Style::new().fg(theme.text);
    let mut rows = path_rows(
        "Branch",
        &crate::worktrees::worktree_branch_name(&form.name),
        width,
        accent,
    );
    rows.push(Line::styled(
        "First message · draft only",
        theme.muted_style(),
    ));
    let mut footer = Vec::new();
    if let Some(error) = form.error {
        footer.extend(render_text_block(
            error,
            width,
            Style::new().fg(theme.warning),
            &[],
        ));
    }
    footer.extend(render_text_block(
        "Enter Review · Tab Name · Ctrl+U Clear · Esc Cancel",
        width,
        accent,
        &[],
    ));
    let space = usize::from(outer.height).checked_sub(2 + rows.len() + footer.len())?;
    if space == 0 {
        return None;
    }
    let mut lines = Vec::new();
    let mut offset = 0;
    for row in text.split('\n') {
        let line = if (offset..=offset + row.len()).contains(&caret) {
            let (left, right) = row.split_at(caret - offset);
            Line::from(vec![
                Span::styled(left.to_owned(), body),
                Span::styled("▏", accent.add_modifier(Modifier::REVERSED)),
                Span::styled(right.to_owned(), body),
            ])
        } else {
            Line::styled(row.to_owned(), body)
        };
        lines.extend(wrap_line(line, width, WrapMode::Hard, &[]));
        offset += row.len() + 1;
    }
    let position = lines.iter().position(|line| {
        line.spans
            .iter()
            .any(|span| span.style.add_modifier.contains(Modifier::REVERSED))
    })?;
    let start = position
        .saturating_sub(space / 2)
        .min(lines.len().saturating_sub(space));
    rows.extend(lines.into_iter().skip(start).take(space));
    rows.extend(footer);
    Some(rows)
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    form: &Form,
    theme: &Theme,
    keymap: &crate::tui::keymap::Keymap,
) {
    if let Some(prompt) = &form.removal {
        remove::draw(frame, area, prompt, form.error, theme);
        return;
    }
    let outer = bounds(area);
    let width = usize::from(outer.width.saturating_sub(2)).max(1);
    let (title, content) = if let Some(review) = &form.review {
        (
            "Create and open worktree?",
            review_lines(outer, review, theme),
        )
    } else if let Some(stage) = form.stage.as_ref().filter(|stage| stage.editing) {
        (
            "First message (new worktree)",
            draft_lines(outer, width, form, &stage.text, stage.caret, theme),
        )
    } else {
        let accent = Style::new().fg(theme.accent);
        let mut rows = render_text_block(&format!("Name  {}▌", form.name), width, accent, &[]);
        rows.extend(render_text_block(
            if form.stage.is_some() {
                "Use a short name like My Spike. The branch will use lowercase letters, digits and dashes. Leave blank for a generated name."
            } else {
                "Leave blank for a generated name. Use up to 64 letters, digits, dots, dashes or underscores."
            },
            width, theme.muted_style(), &[],
        ));
        if let Some(error) = form.error {
            rows.extend(render_text_block(
                error,
                width,
                Style::new().fg(theme.warning),
                &[],
            ));
        }
        if let Some(generate) = keymap.modal_hint(crate::tui::keymap::Action::WorktreeGenerate) {
            let restore = if form.original_name.is_some() {
                " · Shift+Tab Restore"
            } else {
                ""
            };
            rows.push(Line::styled(
                format!("{generate} Suggest name{restore}"),
                theme.muted_style(),
            ));
        }
        rows.push(Line::styled(
            if form.stage.is_some() {
                "Enter Stage · Ctrl+U Clear · Esc Cancel"
            } else {
                "Enter Review · Ctrl+U Clear · Esc Cancel"
            },
            accent,
        ));
        let fits = rows.len() <= usize::from(outer.height.saturating_sub(2)) && width >= 40;
        (
            if form.stage.is_some() {
                "Name worktree"
            } else {
                "New worktree"
            },
            fits.then_some(rows),
        )
    };
    let title = if content.is_none() { "Worktree" } else { title };
    let rows = content.unwrap_or_else(|| {
        vec![
            Line::styled("Enlarge to review", Style::new().fg(theme.warning)),
            Line::raw(if form.review.is_some() && form.stage.is_some() {
                "Esc Edit draft"
            } else {
                "Esc Cancel"
            }),
        ]
    });
    let rect = centered_rect(outer, outer.width, rows.len() as u16 + 2);
    let block = modal_block(title.to_owned(), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(rows), inner);
}
