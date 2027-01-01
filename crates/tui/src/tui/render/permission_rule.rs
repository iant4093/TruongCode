//! Read-only view of the exact, escaped project rule. No choice, pointer
//! target, reviewed rows or approval can be carried through this view.
use super::*;
use opencode_core::permission::engine::allow_always_pattern;

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    bounds: Rect,
    state: &AppState,
    request: &PermissionRequest,
    theme: &Theme,
    chrome: compact_prompts::Chrome,
) -> PermissionViewport {
    let width = usize::from(bounds.width.saturating_sub(2));
    let mut lines = render_text_block(
        "Future matches in this project can run without asking.",
        width,
        Style::new().fg(theme.muted),
        &[],
    );
    lines.push(Line::styled(
        "Pattern (escaped)",
        Style::new().fg(theme.secondary),
    ));
    // Quote the entire escaped literal, retaining spaces and making
    // control characters distinct from the surrounding terminal UI.
    let pattern = allow_always_pattern(&request.target);
    lines.extend(permission_path(
        &format!("{pattern:?}"),
        width,
        Style::new().fg(theme.text),
    ));
    let rect = if state.permission_fullscreen() {
        bounds
    } else {
        let height = u16::try_from(lines.len().saturating_add(2)).unwrap_or(u16::MAX);
        centered_rect(area, bounds.width, bounds.height.min(height.max(5)))
    };
    let title = format!("Project rule · {}", request.action.as_str());
    let title = if title.chars().count() + 2 > width {
        format!("Rule · {}", request.action.as_str())
    } else {
        title
    };
    let block = chrome.block(chrome.label(&title), theme.warning, theme);
    let inner = block.inner(rect);
    let rows = usize::from(inner.height);
    let max = lines.len().saturating_sub(rows);
    let offset = state
        .permission_view
        .filter(|view| view.id == request.id)
        .map(|view| (view.offset, view.max))
        .or_else(|| state.permission_anchor())
        .map_or(0, |(offset, end)| {
            if end > 0 && offset == end {
                max
            } else {
                offset.min(max)
            }
        });
    let mut footer = String::from(" Esc Back ");
    if max > 0 {
        footer.push_str("· PgUp/Dn ");
        let position = format!("{}/{} ", offset + 1, max + 1);
        if footer.chars().count() + position.len() <= width {
            footer.push_str(&position);
        }
    }
    if let Some(key) = state.keymap.permission_hint() {
        let toggle = if state.permission_fullscreen() {
            "Restore"
        } else {
            "Full screen"
        };
        let hint = format!("· {key} {toggle} ");
        if footer.chars().count() + hint.chars().count() <= width {
            footer.push_str(&hint);
        }
    }
    frame.render_widget(Clear, rect);
    frame.render_widget(
        block.title_bottom(Line::styled(chrome.label(&footer), theme.warning)),
        rect,
    );
    let visible = lines
        .into_iter()
        .skip(offset)
        .take(rows)
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(Text::from(visible)), inner);
    PermissionViewport {
        id: request.id,
        menu: None,
        step_reads: false,
        choices: None,
        press: None,
        width: inner.width,
        reviewed: 0,
        review_complete: false,
        offset,
        max,
        page: rows.saturating_sub(1).max(1),
    }
}
