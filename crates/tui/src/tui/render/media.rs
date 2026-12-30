//! RGB cell previews over the theme surface. Private Kitty rendering can
//! replace a completed rectangle with bounded pixels after all overlays paint.
pub(super) mod pip;
use super::{
    centered_rect, modal_block, truncate_display, Clear, Color, Frame, Line, Modifier, Paragraph,
    Rect, Span, Style, Text, Theme,
};
use crate::tui::{
    media::{strip, ImageView, Item, MediaViewer, Panel, PanelFrame, Preview, Source},
    state::AppState,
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

fn source_label(item: &Item) -> String {
    match item.source {
        Source::Staged(index) => format!("Staged #{}", index + 1),
        Source::User(_) => "Your prompt".to_owned(),
        Source::Tool(_, _) => "Tool result".to_owned(),
    }
}

fn panel_rows(
    menu: &MediaViewer,
    item: &Item,
    panel: Panel,
    mouse: bool,
) -> Vec<(&'static str, String)> {
    if panel == Panel::Details {
        let mut rows = vec![
            ("Name", item.name.clone()),
            ("Source", source_label(item)),
            ("Type", item.mime.to_owned()),
            (
                "Size",
                item.bytes
                    .map_or_else(|| "Unknown".to_owned(), |n| format!("{n} bytes")),
            ),
        ];
        match &menu.preview {
            Preview::Ready(image) => {
                let (width, height) = image.original;
                rows.push(("Original", format!("{width}×{height} px")));
                let (width, height) = image.pixels.dimensions();
                rows.push(("Preview", format!("{width}×{height} px")));
                rows.push(("View", menu.view.label()));
            }
            Preview::Pending => rows.push(("Preview", "Preparing image…".to_owned())),
            Preview::Metadata => rows.push(("Preview", "File details only".to_owned())),
        }
        return rows;
    }
    let mut rows = vec![
        ("←  [  PgUp", "Previous item".to_owned()),
        ("→  ]  PgDn", "Next item".to_owned()),
        ("Home / End", "First or last item".to_owned()),
    ];
    if menu.video() {
        rows.extend([
            ("Space", "Play or pause video (starts muted)".to_owned()),
            ("P", "Picture in picture after playback starts".to_owned()),
            ("Shift+← →", "Seek five seconds in Fit view".to_owned()),
            ("0 – 9", "Jump to 0 – 90%".to_owned()),
            ("L", "Toggle repeat".to_owned()),
            (",  .", "Step back or forward and pause".to_owned()),
        ]);
        if menu.motion.has_audio() {
            rows.extend([
                ("M", "Mute or unmute locally".to_owned()),
                ("↑  ↓", "Clip volume in Fit view".to_owned()),
            ]);
        }
    }
    if matches!(menu.preview, Preview::Ready(_)) {
        rows.extend([
            ("+  =  -", "Zoom in or out".to_owned()),
            ("F", "Fit or fill the window".to_owned()),
            ("R", "Reset zoom and pan".to_owned()),
            ("Shift+arrows", "Pan a zoomed image".to_owned()),
        ]);
        if menu.still_id().is_some() {
            rows.push(("A", "Actual size · one pixel per half cell".to_owned()));
        }
        if menu.animation_id().is_some() {
            rows.push(("Space", "Play or pause animation".to_owned()));
            rows.push((",  .", "Previous or next frame while paused".to_owned()));
        }
        if mouse {
            rows.push(("Wheel", "Zoom at the pointer".to_owned()));
            rows.push(("Drag", "Pan a zoomed image".to_owned()));
        }
    }
    if matches!(item.source, Source::Staged(_)) {
        rows.push(("Del / Ctrl+D", "Review removal".to_owned()));
    }
    rows.extend([
        ("I", "Attachment details".to_owned()),
        ("?", "Viewer controls".to_owned()),
        ("Esc / Enter", "Back or close viewer".to_owned()),
    ]);
    rows
}

pub(super) fn render_browser(
    frame: &mut Frame,
    area: Rect,
    menu: &MediaViewer,
    theme: &Theme,
    state: &AppState,
    dock: bool,
) -> Option<PanelFrame> {
    let item = menu.item()?;
    let mouse = state.view.mouse_capture;
    let rect = browser_area(area);
    let name = match menu.panel {
        Some(Panel::Details) => "Attachment details",
        Some(Panel::Keys) => "Viewer controls",
        None => "Attachments",
    };
    let block = modal_block(
        format!("{name} · {} of {}", menu.selected + 1, menu.rows.len()),
        theme.accent,
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if !fits(area) {
        frame.render_widget(Paragraph::new("Enlarge to review attachments"), inner);
        return None;
    }
    let width = usize::from(inner.width);
    let mut page = PanelFrame {
        screen: frame.area().as_size(),
        dock: dock && menu.video() && menu.motion.frame().is_some(),
        dialog: rect,
        page: usize::from(inner.height - 1),
        last: 0,
        strip: None,
    };
    if let Some(panel) = menu.panel {
        if !state.media_visible() {
            frame.render_widget(Paragraph::new("Return to the attachment viewer"), inner);
            return None;
        }
        let rows = panel_rows(menu, item, panel, mouse);
        let count = rows.len();
        page.last = count.saturating_sub(page.page);
        let top = menu.panel_top.min(page.last);
        let mut lines: Vec<_> = rows
            .into_iter()
            .skip(top)
            .take(page.page)
            .map(|(key, text)| {
                Line::from(vec![
                    Span::styled(format!("{key:<14}"), Style::new().fg(theme.accent_soft)),
                    Span::raw(truncate_display(&text, width.saturating_sub(14))),
                ])
            })
            .collect();
        lines.resize(page.page, Line::default());
        let hint = if page.last == 0 {
            "Esc back · I details · ? controls".to_owned()
        } else {
            format!("↑↓ {}–{} of {count} · Esc back", top + 1, top + page.page)
        };
        lines.push(Line::styled(hint, theme.muted_style()));
        frame.render_widget(Paragraph::new(Text::from(lines)), inner);
        return Some(page);
    }
    let source = source_label(item);
    let title = format!("{source} · {}", item.name);
    let subtitle = match &menu.preview {
        Preview::Ready(image) => format!(
            "{} · {} · {}×{} · {}",
            match menu.detail {
                crate::tui::media::detail::Detail::Idle => menu.view.label(),
                crate::tui::media::detail::Detail::Pending(_) => "Loading pixels…".into(),
                crate::tui::media::detail::Detail::Failed => "Pixels unavailable · A retry".into(),
            },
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
    let used = lines.iter().map(Line::width).max().unwrap_or_default();
    frame.render_widget(
        Paragraph::new(Text::from(lines)),
        Rect { height: 2, ..inner },
    );
    if strip::visible(state, menu) {
        page.strip = strip::Strip::new(inner, used, menu.selected, menu.rows.len());
        if let Some(strip) = page.strip {
            render_strip(frame, state, menu, strip, theme);
        }
    }
    let preview = preview_area(area);
    let fallback = match &menu.preview {
        Preview::Ready(image) => {
            let frame_image = menu.motion.frame().unwrap_or(image);
            render_view(frame, preview, frame_image, theme, menu.view);
            None
        }
        Preview::Pending if menu.removing() => Some("Review staged attachment"),
        Preview::Pending => Some("Preparing image…"),
        Preview::Metadata if item.mime == "application/pdf" => {
            Some("PDF document · file details only")
        }
        Preview::Metadata if item.mime.starts_with("audio/") => {
            Some("Audio recording · file details only")
        }
        Preview::Metadata if menu.video() => Some("Video recording · Silent H.264 preview"),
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
    } else if menu.video() {
        let label = menu.motion.video_label();
        let hint = if matches!(menu.preview, Preview::Ready(_)) {
            let dock = if page.dock { "P PiP · " } else { "" };
            format!("{label} · {dock}0–9 jump · , . step · ? controls")
        } else {
            let action = if matches!(item.source, Source::Staged(_)) {
                "Del to detach"
            } else {
                "Saved · read only"
            };
            format!("{label} · ? controls · {action}")
        };
        (hint, theme.secondary)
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
        if menu.animation_id().is_some() {
            (
                format!("{} · , . step · ? controls · {action}", menu.motion.label()),
                theme.secondary,
            )
        } else {
            let pixel = if menu.still_id().is_some() && width >= 60 {
                "A 1:1 · "
            } else {
                ""
            };
            (format!("{action} · {pixel}{controls}"), theme.secondary)
        }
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
    Some(page)
}

fn render_strip(
    frame: &mut Frame,
    state: &AppState,
    menu: &MediaViewer,
    strip: strip::Strip,
    theme: &Theme,
) {
    for (index, area) in strip.cards() {
        let item = &menu.rows[index];
        let label = format!(" #{} {}", index + 1, strip::kind(item.mime));
        let (marker, style) = if index == menu.selected {
            (
                " Selected",
                Style::new()
                    .fg(theme.accent_soft)
                    .bg(theme.selection_bg)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            let source = match item.source {
                Source::Staged(_) => " Staged",
                Source::User(_) => " Prompt",
                Source::Tool(_, _) => " Tool",
            };
            (
                source,
                Style::new().fg(theme.secondary).bg(theme.surface_alt),
            )
        };
        frame.render_widget(
            Paragraph::new(vec![Line::raw(label), Line::raw(marker)]).style(style),
            area,
        );
        if area.width >= 16 {
            if let Some(image) = strip::cached(state, menu, index) {
                render_thumbnail(
                    frame,
                    Rect::new(area.right() - 5, area.y, 4, 2),
                    image,
                    theme,
                );
            }
        }
    }
}

pub(super) fn render_thumbnail(
    frame: &mut Frame,
    area: Rect,
    image: &Thumbnail,
    theme: &Theme,
) -> Rect {
    render_view(frame, area, image, theme, ImageView::default())
}

pub(super) fn render_view(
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
