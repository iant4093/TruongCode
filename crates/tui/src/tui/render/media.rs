//! Terminal-native image previews. Use RGB half-block cells over the theme
//! surface rather than handing untrusted input to a terminal graphics protocol.
use super::{
    centered_rect, modal_block, truncate_display, Clear, Color, Frame, Line, Modifier, Paragraph,
    Rect, Span, Style, Text, Theme,
};
use crate::tui::{
    media::{ImageView, MediaViewer, Preview, Source},
    thumbnail::Thumbnail,
};

pub(super) fn fits(area: Rect) -> bool {
    area.width >= 44 && area.height >= 10
}

pub(super) fn browser_area(area: Rect) -> Rect {
    centered_rect(
        area,
        area.width.saturating_sub(2).min(100),
        area.height.saturating_sub(2).min(38),
    )
}

pub(super) fn preview_area(area: Rect) -> Rect {
    if !fits(area) {
        return Rect::default();
    }
    let outer = browser_area(area);
    // One border, two metadata rows above, and one hint below the image.
    Rect::new(outer.x + 1, outer.y + 3, outer.width - 2, outer.height - 5)
}

fn size_label(bytes: Option<usize>) -> String {
    match bytes {
        Some(n) if n >= 1024 * 1024 => format!("{:.1} MiB", n as f64 / 1_048_576.0),
        Some(n) if n >= 1024 => format!("{:.1} KiB", n as f64 / 1024.0),
        Some(n) => format!("{n} bytes"),
        None => "unknown size".to_owned(),
    }
}

pub(super) fn render_browser(
    frame: &mut Frame,
    area: Rect,
    menu: &MediaViewer,
    theme: &Theme,
    mouse: bool,
) {
    let Some(item) = menu.item() else { return };
    let rect = browser_area(area);
    let block = modal_block(
        format!("Attachments · {} of {}", menu.selected + 1, menu.rows.len()),
        theme.accent,
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if !fits(area) {
        frame.render_widget(Paragraph::new("Enlarge to review attachments"), inner);
        return;
    }
    let width = usize::from(inner.width);
    let source = match item.source {
        Source::Staged(index) => format!("Staged #{}", index + 1),
        Source::User(_) => "Your prompt".to_owned(),
        Source::Tool(_, _) => "Tool result".to_owned(),
    };
    let title = format!("{source} · {}", item.name);
    let subtitle = match &menu.preview {
        Preview::Ready(image) => format!(
            "{} · {} · {}×{} · {}",
            menu.view.label(),
            item.mime,
            image.original.0,
            image.original.1,
            size_label(item.bytes)
        ),
        _ => format!("{} · {}", item.mime, size_label(item.bytes)),
    };
    let lines = vec![
        Line::styled(
            truncate_display(&title, width),
            Style::new()
                .fg(theme.accent_soft)
                .add_modifier(Modifier::BOLD),
        ),
        Line::styled(truncate_display(&subtitle, width), theme.muted_style()),
    ];
    frame.render_widget(
        Paragraph::new(Text::from(lines)),
        Rect { height: 2, ..inner },
    );
    let preview = preview_area(area);
    let fallback = match &menu.preview {
        Preview::Ready(image) => {
            render_view(frame, preview, image, theme, menu.view);
            None
        }
        Preview::Pending => Some("Preparing image…"),
        Preview::Metadata if item.mime == "application/pdf" => {
            Some("PDF document · file details only")
        }
        Preview::Metadata if item.mime.starts_with("audio/") => {
            Some("Audio recording · file details only")
        }
        Preview::Metadata if item.mime.starts_with("video/") => {
            Some("Video recording · file details only")
        }
        Preview::Metadata => Some("Image preview unavailable"),
    };
    if let Some(label) = fallback {
        frame.render_widget(
            Paragraph::new(label).centered().style(theme.muted_style()),
            Rect::new(preview.x, preview.y + preview.height / 2, preview.width, 1),
        );
    }
    let (hint, color) = if menu.removing() {
        ("Del again to detach · Esc to keep".into(), theme.warning)
    } else if matches!(menu.preview, Preview::Ready(_)) {
        let action = if matches!(item.source, Source::Staged(_)) {
            "Del to detach"
        } else {
            "Saved · read only"
        };
        let controls = if mouse && width >= 90 {
            "+/- or wheel zoom · F fit/fill · R reset · Shift+arrows or drag pan"
        } else if width >= 70 {
            "+/- zoom · F fit/fill · R reset · Shift+arrows pan"
        } else if width >= 52 {
            "+/- zoom · F fit/fill · ⇧↑↓←→ pan"
        } else {
            "+/- zoom · F fit/fill"
        };
        (format!("{action} · {controls}"), theme.secondary)
    } else if matches!(item.source, Source::Staged(_)) {
        (
            "Del to detach · original file stays intact".into(),
            theme.secondary,
        )
    } else {
        ("Saved attachment · read only".into(), theme.secondary)
    };
    frame.render_widget(
        Paragraph::new(truncate_display(&hint, width)).style(Style::new().fg(color)),
        Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
    );
}

pub(super) fn render_thumbnail(
    frame: &mut Frame,
    area: Rect,
    image: &Thumbnail,
    theme: &Theme,
) -> Rect {
    render_view(frame, area, image, theme, ImageView::default())
}

fn render_view(
    frame: &mut Frame,
    area: Rect,
    image: &Thumbnail,
    theme: &Theme,
    view: ImageView,
) -> Rect {
    let Some(layout) = view.layout(area.as_size(), image.pixels.dimensions()) else {
        return Rect::default();
    };
    let size = layout.size();
    let rect = centered_rect(area, size.width, size.height);
    let Color::Rgb(r, g, b) = theme.surface else {
        return Rect::default();
    };
    let pixel = |x: u16, y: u32| {
        let Some((src_x, src_y)) = layout.pixel(x, y) else {
            return theme.surface;
        };
        let Some(pixel) = image.pixels.get_pixel_checked(src_x, src_y) else {
            return theme.surface;
        };
        let [red, green, blue, a] = pixel.0;
        let alpha = u16::from(a);
        let blend = |value: u8, base: u8| {
            ((u16::from(value) * alpha + u16::from(base) * (255 - alpha) + 127) / 255) as u8
        };
        Color::Rgb(blend(red, r), blend(green, g), blend(blue, b))
    };
    let lines = (0..rect.height)
        .map(|y| {
            let y = u32::from(y);
            let spans = (0..rect.width)
                .map(|x| {
                    Span::styled(
                        "▀",
                        Style::new().fg(pixel(x, y * 2)).bg(pixel(x, y * 2 + 1)),
                    )
                })
                .collect::<Vec<_>>();
            Line::from(spans)
        })
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(Text::from(lines)), rect);
    rect
}
