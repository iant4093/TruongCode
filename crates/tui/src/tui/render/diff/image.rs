//! Full-area image preview. Its only source is the verified, decoded
//! still supplied by the Git worker. There are no terminal escape codes.
use super::{
    modal_block, truncate_display, Block, Clear, Frame, Line, Menu, Painted, Paragraph, Rect,
    Style, Theme,
};
use crate::tui::{media::Preview, render::media::render_view};

pub(in crate::tui::render) fn draw(frame: &mut Frame, menu: &Menu, theme: &Theme) -> Painted {
    let mut painted = Painted::default();
    let area = frame.area();
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(theme.base()), area);
    let Some((window, file)) = menu.preview.as_ref().zip(menu.current()) else {
        return painted;
    };
    let Some(card) = file.raster else {
        return painted;
    };
    let block = modal_block("Image 1 of 1".to_owned(), theme.accent, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 24 || inner.height < 5 {
        frame.render_widget(Paragraph::new("Enlarge · Esc Back"), inner);
        return painted;
    }
    let width = usize::from(inner.width);
    let label = truncate_display(&file.path, width);
    frame.render_widget(
        Line::styled(label, Style::new().fg(theme.accent).bold()),
        inner,
    );
    let row = |line| Rect::new(inner.x, inner.y + line, inner.width, 1);
    let mut keys = "Esc Back";
    let summary = match &window.preview {
        Preview::Pending => "Opening image…".to_owned(),
        Preview::Metadata => "Preview unavailable · Reopen /diff worktree".to_owned(),
        Preview::Ready(image) => {
            let view = Rect::new(inner.x, inner.y + 2, inner.width, inner.height - 3);
            let shown = render_view(frame, view, image, theme, window.view);
            if !shown.is_empty() {
                painted.viewport = Some(view);
            }
            let (w, h) = image.original;
            let note = if image.animation.is_some() {
                " · First frame"
            } else {
                ""
            };
            keys = "Esc Back  +/- Zoom  f Fill  r Reset  Shift+arrows Pan";
            format!("{} · {w}×{h} · {}{note}", window.view.label(), card.size())
        }
    };
    frame.render_widget(
        Line::styled(truncate_display(&summary, width), theme.muted_style()),
        row(1),
    );
    frame.render_widget(
        Line::styled(
            truncate_display(keys, width),
            Style::new().fg(theme.accent_soft),
        ),
        row(inner.height - 1),
    );
    painted
}
