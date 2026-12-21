//! One file or a continuous review of the same authorized rows. Both layouts
//! keep the cursor on the same source row across resize and view changes.
use super::{
    modal_block, truncate_display, Block, Clear, Frame, Line, Modifier, Paragraph, Rect, Span,
    Style, Theme,
};
use crate::tui::{
    display::DiffLayout,
    state::diff::{File, Kind, Menu, Row},
};
use opencode_storage::review::ReviewSource;

fn layout(area: Rect, menu: &Menu) -> (bool, usize, usize) {
    let width = usize::from(area.width.saturating_sub(2));
    // Auto keeps the requested file list at intermediate widths. An
    // explicit split gives the code columns priority over that list.
    const SPLIT: usize = 82;
    const WITH_TREE: usize = 110;
    let split = match menu.layout {
        DiffLayout::Unified => false,
        DiffLayout::Auto if menu.tree => width >= WITH_TREE,
        DiffLayout::Auto | DiffLayout::Split => width >= SPLIT,
    };
    let sidebar = if menu.tree && width >= if split { WITH_TREE } else { 78 } {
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

pub(super) fn prepare(area: Rect, menu: &mut Menu, idle: bool) {
    (menu.side_by_side, _, menu.page) = layout(area, menu);
    menu.visible_choice = menu
        .choice
        .filter(|s| menu.page != 0 && (idle || *s == menu.source));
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
        let counts =
            if menu.source != ReviewSource::Session && (file.added != 0 || file.removed != 0) {
                let counts = format!(" +{} -{}", file.added, file.removed);
                if width >= counts.len() + 16 {
                    counts
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
        text = format!(
            "{prefix}{} {}",
            marker(file),
            window(label, 0, width.saturating_sub(7 + counts.len()))
        );
        if !counts.is_empty() {
            text.push_str(
                &" ".repeat(width.saturating_sub(2 + counts.len() + Span::raw(&text).width())),
            );
            text.push_str(&counts);
        }
    }
    text.push_str(&" ".repeat(width.saturating_sub(1 + Span::raw(&text).width())));
    text.push('│');
    Span::styled(text, style)
}

/// Use the original source row as the anchor. Files without text get a
/// selectable placeholder, headers get no cursor, and no patches are copied.
fn viewport(
    menu: &Menu,
    split: bool,
    current: usize,
    page: usize,
) -> impl Iterator<Item = (usize, Option<usize>)> + '_ {
    let header = usize::from(menu.continuous);
    let files = menu
        .files
        .iter()
        .enumerate()
        .filter(move |(section, _)| menu.continuous || *section == menu.selected);
    let mut focus = current + header;
    let mut total = 0;
    for (section, file) in files.clone() {
        let count = header + file.length(split).max(1);
        total += count;
        if section < menu.selected {
            focus += count;
        }
    }
    let before = if menu.continuous { page / 2 } else { 1 };
    let start = focus.saturating_sub(before).min(total.saturating_sub(page));
    files
        .flat_map(move |(section, file)| {
            let count = header + file.length(split).max(1);
            (0..count).map(move |line| (section, line.checked_sub(header)))
        })
        .skip(start)
        .take(page)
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
    let mut rows = viewport(menu, split, current, page);
    let first = menu
        .selected
        .saturating_sub(page / 2)
        .min(menu.files.len().saturating_sub(page));
    let content = width.saturating_sub(tree + 2);
    let mut lines = Vec::with_capacity(page);
    for i in 0..page {
        let mut spans = vec![];
        if tree != 0 {
            spans.push(sidebar(menu, first + i, tree, theme));
        }
        let Some((section, index)) = rows.next() else {
            lines.push(Line::from(spans));
            continue;
        };
        let file = &menu.files[section];
        // A clipped tail above the selection must still be attributable.
        let Some(index) = index.filter(|_| i != 0 || section == menu.selected) else {
            let title = format!(
                "{}/{} {} {}  {}",
                section + 1,
                menu.files.len(),
                marker(file),
                file.source,
                file.path
            );
            spans.push(Span::styled(
                window(&title, 0, content + 2),
                Style::new().fg(theme.secondary).bold(),
            ));
            lines.push(Line::from(spans));
            continue;
        };
        let focus = section == menu.selected && index == current;
        let offset = if section == menu.selected {
            menu.offset
        } else {
            0
        };
        spans.push(Span::styled(
            if focus { "› " } else { "  " },
            Style::new().fg(theme.accent),
        ));
        if file.rows.is_empty() {
            spans.push(Span::styled(
                if matches!(file.operation, "created" | "deleted") {
                    "Empty file"
                } else {
                    "No text changes"
                },
                theme.muted_style(),
            ));
        } else if split {
            if let Some(&(a, b)) = file.pairs.get(index) {
                let old = a.and_then(|n| file.rows.get(n));
                let new = b.and_then(|n| file.rows.get(n));
                if old.is_some_and(|row| row.kind == Kind::Hunk) {
                    spans.push(cell(old, content, 0, true, theme));
                } else {
                    let half = content.saturating_sub(1) / 2;
                    spans.push(cell(old, half, offset, true, theme));
                    spans.push(Span::styled("│", theme.muted_style()));
                    spans.push(cell(
                        new,
                        content.saturating_sub(1 + half),
                        offset,
                        false,
                        theme,
                    ));
                }
            }
        } else if let Some(row) = file.rows.get(index) {
            spans.push(cell(Some(row), content, offset, false, theme));
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn help(frame: &mut Frame, inner: Rect, theme: &Theme, git: bool) {
    let lines = [
        if git {
            "Git changes · keyboard shortcuts"
        } else {
            "Live changes · keyboard shortcuts"
        },
        "↑ ↓ or k j        Move one row",
        "PgUp PgDn         Page up or down · Ctrl+B / Ctrl+F",
        "Ctrl+U / Ctrl+D   Half page",
        "Home End          First / last line · gg / G",
        "← →               Pan long lines",
        "[ ]               Previous / next hunk",
        "p n               Previous / next file · Alt+↑ / Alt+↓",
        "v                 Split or unified · narrow windows use unified",
        "b                 File list · save defaults in /settings diff",
        "s                 Single file / all files",
        "d                 Choose session, worktree or branch",
        "m                 Toggle reviewed for this change until close",
        "F7                Hide tool details and close",
        "? or Esc          Back to changes",
        if git {
            "Read-only Git snapshot. Reopen the same comparison to refresh."
        } else {
            "Only verified, completed edits from this chat in this terminal."
        },
        if git {
            "Secret paths, denied files and unsupported formats are hidden."
        } else {
            "Each occurrence is separate. Saved chats do not retain diffs."
        },
        "Errors, partial patches and unverified results are omitted.",
        if git {
            "Hidden lines prevent a review mark."
        } else {
            "Hidden lines prevent a review mark. Reopen /diff to refresh."
        },
    ];
    let compact = [
        "Keys · Esc Back",
        "n p   Next / previous file",
        "[ ]   Prev / next hunk",
        "m     Mark reviewed",
        "v b   Layout / list",
        "s One/all  d Source",
        "↑↓ Move  ←→ Pan  F7 Hide",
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

fn sources(
    frame: &mut Frame,
    inner: Rect,
    menu: &Menu,
    choice: ReviewSource,
    idle: bool,
    theme: &Theme,
) {
    let mut lines = vec![Line::styled(
        "Change diff source",
        Style::new().fg(theme.accent).bold(),
    )];
    for source in Menu::SOURCES {
        let (label, info) = match source {
            ReviewSource::Session => ("Session", "Completed edits in this chat"),
            ReviewSource::Uncommitted => ("Worktree", "Local changes against HEAD"),
            ReviewSource::Branch => ("Branch", "Branch and local changes since the merge base"),
        };
        let mut name = format!("{} {label}", if source == choice { "›" } else { " " });
        if source == menu.source {
            name.push_str(" · current");
        }
        if inner.width >= 52 {
            name.push_str("   ");
            name.push_str(info);
        }
        let style = if source == choice {
            Style::new().fg(theme.accent).bg(theme.selection_bg).bold()
        } else {
            theme.base()
        };
        lines.push(Line::styled(name, style));
    }
    let marked = menu.files.iter().any(|file| file.reviewed);
    let note = if !idle {
        "Git waits for idle"
    } else if marked {
        "Switch clears marks"
    } else {
        "Read-only review"
    };
    lines.push(Line::styled(
        note,
        if marked || !idle {
            Style::new().fg(theme.warning)
        } else {
            theme.muted_style()
        },
    ));
    lines.push(Line::styled(
        "↑↓ Move  Enter Open",
        Style::new().fg(theme.accent_soft),
    ));
    lines.push(Line::styled("Esc Back", Style::new().fg(theme.accent_soft)));
    frame.render_widget(Paragraph::new(lines), inner);
}

pub(super) fn draw(frame: &mut Frame, menu: &Menu, theme: &Theme, idle: bool) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(theme.base()), area);
    let (title, summary, refresh) = match menu.source {
        ReviewSource::Session => (
            "Live file changes",
            "This chat · live snapshot · newest first · repeated edits shown separately",
            "Live edits only · saved chats have no diffs · reopen /diff to refresh",
        ),
        ReviewSource::Uncommitted => (
            "Git worktree changes",
            "Working tree against HEAD · staged, unstaged and untracked files",
            "Read-only · filtered files hidden · reopen /diff worktree to refresh",
        ),
        ReviewSource::Branch => (
            "Git branch changes",
            "Changes since the merge base · includes local edits and untracked files",
            "Read-only · filtered files hidden · reopen /diff branch to refresh",
        ),
    };
    let git = menu.source != ReviewSource::Session;
    let block = modal_block(title.to_owned(), theme.accent, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let (split, tree, page) = layout(area, menu);
    let width = usize::from(inner.width);
    if page == 0 {
        frame.render_widget(Paragraph::new("Enlarge window · Esc"), inner);
        return;
    }
    if let Some(choice) = menu.choice {
        return sources(frame, inner, menu, choice, idle, theme);
    }
    if menu.help {
        return help(frame, inner, theme, git);
    }
    if git && (menu.pending.is_some() || menu.loading.is_some()) {
        frame.render_widget(Paragraph::new("Reading Git changes… · Esc Cancel"), inner);
        return;
    }
    let mode = if split {
        "Split · before / after"
    } else if menu.layout == DiffLayout::Split {
        "Unified · narrow"
    } else {
        "Unified"
    };
    let active = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    let summary = if git && !menu.files.is_empty() {
        let count = menu.files.len();
        let noun = if count == 1 { "file" } else { "files" };
        let added: usize = menu.files.iter().map(|file| file.added).sum();
        let removed: usize = menu.files.iter().map(|file| file.removed).sum();
        format!("{count} {noun} · +{added} -{removed} · {summary}")
    } else {
        summary.to_owned()
    };
    let mut content = vec![Line::styled(summary, theme.muted_style())];
    let mut issues = vec![];
    if menu.limited {
        issues.push("limit reached".to_owned());
    }
    if menu.omitted > 0 {
        if git {
            issues.push("binary, incomplete or unsupported patches omitted".into());
        } else {
            issues.push(format!(
                "{} incomplete or unavailable calls omitted",
                menu.omitted
            ));
        }
    }
    if let Some(file) = menu.current() {
        let reviewed = menu.files.iter().filter(|f| f.reviewed).count();
        let position = file.position(split, menu.cursor) + 1;
        let total = file.length(split).max(1);
        let scope = if menu.continuous { "All files · " } else { "" };
        let name = format!(
            "{scope}{}/{} {} {}  {}",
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
        if git {
            content.push(Line::styled("No reviewable changes", active));
            content.push(Line::raw(
                "Only permitted files with supported patches appear here.",
            ));
        } else {
            content.push(Line::styled("No live changes", active));
            content.push(Line::raw(
                "New edit, write and apply_patch diffs will appear on the next review.",
            ));
        }
        content.resize_with(page + 3, Line::default);
    }
    let status = if issues.is_empty() {
        Line::styled(refresh, theme.muted_style())
    } else {
        Line::styled(
            truncate_display(&format!("Partial · {}", issues.join(" · ")), width),
            Style::new().fg(theme.warning),
        )
    };
    content.push(status);
    let hint = if width < 45 {
        "Esc ? s One/all d Menu"
    } else if width < 85 {
        "Esc Close  ? Help  s One/all  d Source  n p File"
    } else {
        "n p File  [ ] Hunk  s One/all  d Source  v View  m Review  b List  ? Help  Esc Close"
    };
    content.push(Line::styled(hint, Style::new().fg(theme.accent_soft)));
    frame.render_widget(Paragraph::new(content), inner);
}
