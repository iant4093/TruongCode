//! A file-at-a-time review. Both layouts point to the same source row on
//! resize. Titles and body content have already passed through the filter.
use super::{
    modal_block, truncate_display, Block, Clear, Frame, Line, Modifier, Paragraph, Rect, Span,
    Style, Theme,
};
use crate::tui::state::diff::{File, Kind, Menu, Row};

fn layout(area: Rect, menu: &Menu) -> (bool, usize, usize) {
    let width = usize::from(area.width.saturating_sub(2));
    let split = menu.split && width >= 82;
    let sidebar = if menu.tree && width >= if split { 110 } else { 78 } {
        (width / 4).clamp(20, 30)
    } else {
        0
    };
    let page = if area.width >= 24 && area.height >= 9 {
        usize::from(area.height - 7)
    } else {
        0
    };
    (split, sidebar, page)
}

pub(super) fn prepare(area: Rect, menu: &mut Menu) {
    (menu.side_by_side, _, menu.page) = layout(area, menu);
}

/// Keep whole display clusters when panning through tabs or wide characters.
fn window(text: &str, offset: usize, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let span = Span::raw(text);
    let mut output = String::new();
    let mut remaining = width;
    let mut pieces = span.styled_graphemes(Style::new()).skip(offset).peekable();
    while let Some(piece) = pieces.next() {
        let length = Span::raw(piece.symbol).width();
        if length > remaining || length == remaining && pieces.peek().is_some() {
            if remaining > 0 {
                output.push('…');
            }
            break;
        }
        remaining -= length;
        output.push_str(piece.symbol);
    }
    output
}

fn cell(
    row: Option<&Row>,
    width: usize,
    offset: usize,
    before: bool,
    theme: &Theme,
) -> Span<'static> {
    let Some(row) = row else {
        return Span::raw(" ".repeat(width));
    };
    let (tag, style) = match row.kind {
        Kind::Hunk => (' ', Style::new().fg(theme.diff_hunk).bg(theme.diff_hunk_bg)),
        Kind::Add => ('+', Style::new().fg(theme.diff_add).bg(theme.diff_add_bg)),
        Kind::Remove => (
            '-',
            Style::new().fg(theme.diff_remove).bg(theme.diff_remove_bg),
        ),
        Kind::Context => (' ', Style::new().fg(theme.code_fg)),
    };
    let line = if before { row.old } else { row.new.or(row.old) };
    let mut label = match line {
        Some(n) if width >= 24 => format!("{n:>4} {tag} "),
        Some(_) => format!("{tag} "),
        None => String::new(),
    };
    let offset = if row.kind == Kind::Hunk { 0 } else { offset };
    label.push_str(&window(
        &row.text,
        offset,
        width.saturating_sub(label.len()),
    ));
    label.push_str(&" ".repeat(width.saturating_sub(Span::raw(&label).width())));
    Span::styled(label, style)
}

fn marker(file: &File) -> &'static str {
    if file.hidden != 0 {
        "[!]"
    } else if file.reviewed {
        "[x]"
    } else {
        "[ ]"
    }
}

fn sidebar(menu: &Menu, line: usize, width: usize, theme: &Theme) -> Span<'static> {
    let mut text = String::new();
    let mut style = theme.muted_style();
    if let Some(file) = menu.files.get(line) {
        let selected = line == menu.selected;
        if selected {
            style = Style::new()
                .fg(theme.accent)
                .bg(theme.selection_bg)
                .add_modifier(Modifier::BOLD);
        }
        let prefix = if selected { "›" } else { " " };
        let label = file.path.rsplit('/').next().unwrap_or(&file.path);
        text = format!(
            "{prefix}{} {}",
            marker(file),
            window(label, 0, width.saturating_sub(7))
        );
    }
    text.push_str(&" ".repeat(width.saturating_sub(1 + Span::raw(&text).width())));
    text.push('│');
    Span::styled(text, style)
}

fn body(
    menu: &Menu,
    file: &File,
    width: usize,
    split: bool,
    page: usize,
    tree: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let current = file.position(split, menu.cursor);
    let start = current
        .saturating_sub(1)
        .min(file.length(split).saturating_sub(page));
    let first = menu
        .selected
        .saturating_sub(page / 2)
        .min(menu.files.len().saturating_sub(page));
    let content = width.saturating_sub(tree + 2);
    let mut lines = Vec::with_capacity(page);
    for i in 0..page {
        let index = start + i;
        let mut spans = vec![];
        if tree != 0 {
            spans.push(sidebar(menu, first + i, tree, theme));
        }
        let focus = index == current;
        spans.push(Span::styled(
            if focus { "› " } else { "  " },
            Style::new().fg(theme.accent),
        ));
        if file.rows.is_empty() && i == 0 {
            spans.push(Span::styled("Empty file", theme.muted_style()));
        } else if split {
            if let Some(&(a, b)) = file.pairs.get(index) {
                let old = a.and_then(|n| file.rows.get(n));
                let new = b.and_then(|n| file.rows.get(n));
                if old.is_some_and(|row| row.kind == Kind::Hunk) {
                    spans.push(cell(old, content, 0, true, theme));
                } else {
                    let half = content.saturating_sub(1) / 2;
                    spans.push(cell(old, half, menu.offset, true, theme));
                    spans.push(Span::styled("│", theme.muted_style()));
                    spans.push(cell(
                        new,
                        content.saturating_sub(1 + half),
                        menu.offset,
                        false,
                        theme,
                    ));
                }
            }
        } else if let Some(row) = file.rows.get(index) {
            spans.push(cell(Some(row), content, menu.offset, false, theme));
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn help(frame: &mut Frame, inner: Rect, theme: &Theme) {
    let lines = [
        "Live changes · keyboard shortcuts",
        "↑ ↓ or k j        Move one row",
        "PgUp PgDn         Page up or down · Ctrl+B / Ctrl+F",
        "Ctrl+U / Ctrl+D   Half page",
        "Home End          First / last line · gg / G",
        "← →               Pan long lines",
        "[ ]               Previous / next hunk",
        "p n               Previous / next file · Alt+↑ / Alt+↓",
        "v                 Split or unified · narrow windows use unified",
        "b                 File list where space allows",
        "m                 Toggle reviewed for this change until close",
        "F7                Hide tool details and close",
        "? or Esc          Back to changes",
        "",
        "Only verified, completed edits from this chat in this terminal.",
        "Each occurrence is separate. Saved chats do not retain diffs.",
        "Errors, partial patches and unverified results are omitted.",
        "Hidden lines prevent a review mark. Reopen /diff to refresh.",
    ];
    let compact = [
        "Keys · Esc Back",
        "n p   Next / previous file",
        "[ ]   Prev / next hunk",
        "m     Mark reviewed",
        "v b   Layout / list",
        "↑↓ ←→ Scroll / pan",
        "F7    Hide details",
    ];
    let rows = if usize::from(inner.height) < lines.len() || inner.width < 44 {
        compact.as_slice()
    } else {
        lines.as_slice()
    };
    let mut content: Vec<Line<'_>> = rows.iter().map(|row| Line::raw(*row)).collect();
    if let Some(first) = content.first_mut() {
        first.style = Style::new().fg(theme.accent).bold();
    }
    frame.render_widget(Paragraph::new(content), inner);
}

pub(super) fn draw(frame: &mut Frame, menu: &Menu, theme: &Theme) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(theme.base()), area);
    let block = modal_block("Live file changes".to_owned(), theme.accent, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let (split, tree, page) = layout(area, menu);
    let width = usize::from(inner.width);
    if page == 0 {
        frame.render_widget(Paragraph::new("Enlarge window · Esc"), inner);
        return;
    }
    if menu.help {
        return help(frame, inner, theme);
    }
    let mode = if split {
        "Split · before / after"
    } else if menu.split {
        "Unified · narrow"
    } else {
        "Unified"
    };
    let active = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    let mut content = vec![Line::styled(
        "This chat · live snapshot · newest first · repeated edits shown separately",
        theme.muted_style(),
    )];
    let mut issues = vec![];
    if menu.limited {
        issues.push("limit reached".to_owned());
    }
    if menu.omitted > 0 {
        issues.push(format!(
            "{} incomplete or unavailable calls omitted",
            menu.omitted
        ));
    }
    if let Some(file) = menu.current() {
        let reviewed = menu.files.iter().filter(|f| f.reviewed).count();
        let position = file.position(split, menu.cursor) + 1;
        let total = file.length(split).max(1);
        let name = format!(
            "{}/{} {} {}  {}",
            menu.selected + 1,
            menu.files.len(),
            marker(file),
            file.source,
            file.path
        );
        content.push(Line::styled(window(&name, 0, width), active));
        let pan = if menu.offset > 0 {
            format!(" · offset {}", menu.offset)
        } else {
            String::new()
        };
        content.push(Line::styled(
            format!(
                "{mode} · {position}/{total} · {} +{} -{} · {reviewed} reviewed{pan}",
                file.operation, file.added, file.removed
            ),
            Style::new().fg(theme.secondary),
        ));
        content.extend(body(menu, file, width, split, page, tree, theme));
        if file.hidden != 0 {
            issues.insert(
                0,
                format!("{} lines hidden · review unavailable", file.hidden),
            );
        }
    } else {
        content.push(Line::styled("No live changes", active));
        content.push(Line::raw(
            "New edit, write and apply_patch diffs will appear on the next review.",
        ));
        content.resize_with(page + 3, Line::default);
    }
    let status = if issues.is_empty() {
        Line::styled(
            "Live edits only · saved chats have no diffs · reopen /diff to refresh",
            theme.muted_style(),
        )
    } else {
        Line::styled(
            truncate_display(&format!("Partial · {}", issues.join(" · ")), width),
            Style::new().fg(theme.warning),
        )
    };
    content.push(status);
    let hint = if width < 60 {
        "Esc Close  ? Help  n p File  [ ] Hunk  v View"
    } else {
        "n p File  [ ] Hunk  v View  m Review  b List  ? Help  Esc Close"
    };
    content.push(Line::styled(hint, Style::new().fg(theme.accent_soft)));
    frame.render_widget(Paragraph::new(content), inner);
}
