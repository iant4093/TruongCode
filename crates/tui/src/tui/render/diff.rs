//! One file or a continuous review of the same authorized rows. Both layouts
//! keep the cursor on the same source row across resize and view changes.
use super::{
    modal_block, truncate_display, Block, Clear, Frame, Line, Modifier, Paragraph, Rect, Span,
    Style, Theme,
};
use crate::tui::{
    display::DiffLayout,
    keymap::Keymap,
    state::diff::{
        files::{Filter, Painted},
        wrap, File, Kind, Menu, Row,
    },
};
use opencode_storage::review::ReviewSource;

#[path = "diff/image.rs"]
pub(super) mod image;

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
    let (split, tree, page) = layout(area, menu);
    menu.side_by_side = split;
    menu.page = page;
    let width = if page == 0 {
        0
    } else {
        usize::from(area.width).saturating_sub(tree + 4)
    };
    if page > 0 {
        menu.fit_find(width, split);
    }
    if let std::borrow::Cow::Owned(flow) = menu.reflow(width, split) {
        menu.flow = flow;
    }
    menu.visible_choice = menu.choice.filter(|s| {
        menu.bases.is_none()
            && menu.page != 0
            && (idle || (*s == menu.source && menu.last_turn == menu.choosing_turn))
    });
}

/// Keep whole display clusters when panning through tabs or wide characters.
fn window(text: &str, offset: usize, width: usize) -> String {
    visible_window(text, offset, width).0
}

// Keep source byte coordinates separate from the gutter, clipping
// ellipsis and padding. A search never highlights those decorations.
fn visible_window(text: &str, offset: usize, width: usize) -> (String, std::ops::Range<usize>) {
    if width == 0 {
        return (String::new(), 0..0);
    }
    let span = Span::raw(text);
    let mut output = String::new();
    let mut remaining = width;
    let mut pieces = span.styled_graphemes(Style::new()).peekable();
    let start = pieces
        .by_ref()
        .take(offset)
        .map(|p| p.symbol.len())
        .sum::<usize>();
    let mut end = start;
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
        end += piece.symbol.len();
    }
    (output, start..end)
}

struct PatchCells<'a> {
    spans: &'a mut Vec<Span<'static>>,
    painted: &'a mut Painted,
    theme: &'a Theme,
    fragment: Option<&'a wrap::Line>,
}

impl PatchCells<'_> {
    fn push(
        &mut self,
        row: Option<&Row>,
        width: usize,
        offset: usize,
        before: bool,
        hit: Option<&std::ops::Range<usize>>,
    ) {
        let theme = self.theme;
        let blank = || Span::raw(" ".repeat(width));
        let Some(row) = row else {
            return self.spans.push(blank());
        };
        let style = match row.kind {
            Kind::Hunk => Style::new().fg(theme.diff_hunk).bg(theme.diff_hunk_bg),
            Kind::Add => Style::new().fg(theme.diff_add).bg(theme.diff_add_bg),
            Kind::Remove => Style::new().fg(theme.diff_remove).bg(theme.diff_remove_bg),
            Kind::Context => Style::new().fg(theme.code_fg),
        };
        let mut label = row.gutter(width, before);
        let gutter = label.len();
        let visible = if let Some(line) = self.fragment {
            let part = if before { &line.before } else { &line.after };
            let Some(part) = part else {
                return self.spans.push(blank());
            };
            let Some(text) = row.text.get(part.bytes.clone()) else {
                return self.spans.push(blank());
            };
            if part.bytes.start > 0 {
                // Show each line number and edit marker exactly once.
                label = " ".repeat(label.len());
            }
            label.push_str(text);
            part.bytes.clone()
        } else {
            let offset = if row.kind == Kind::Hunk { 0 } else { offset };
            let (text, range) = visible_window(&row.text, offset, width.saturating_sub(gutter));
            label.push_str(&text);
            range
        };
        label.push_str(&" ".repeat(width.saturating_sub(Span::raw(&label).width())));
        if let Some(hit) = hit
            .filter(|hit| hit.start < visible.end && hit.end > visible.start && !visible.is_empty())
        {
            self.painted.hit = true;
            let end = gutter + hit.end.min(visible.end) - visible.start;
            let start = gutter + hit.start.saturating_sub(visible.start);
            let suffix = label.split_off(end);
            let matched = label.split_off(start);
            self.spans.extend([
                Span::styled(label, style),
                Span::styled(
                    matched,
                    style.add_modifier(Modifier::REVERSED | Modifier::BOLD | Modifier::UNDERLINED),
                ),
                Span::styled(suffix, style),
            ]);
        } else {
            self.spans.push(Span::styled(label, style));
        }
    }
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

/// Adjacent paths in reversed component order determine the shortest
/// unambiguous parent suffix. Never inspect a file outside this review.
fn shared_names(menu: &Menu) -> Vec<usize> {
    let mut order: Vec<_> = (0..menu.files.len()).collect();
    order.sort_unstable_by(|&a, &b| {
        menu.files[a]
            .path
            .rsplit('/')
            .cmp(menu.files[b].path.rsplit('/'))
    });
    let mut count = vec![0; order.len()];
    for pair in order.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let common = menu.files[a]
            .path
            .rsplit('/')
            .zip(menu.files[b].path.rsplit('/'))
            .take_while(|(left, right)| left == right)
            .count();
        count[a] = count[a].max(common);
        count[b] = count[b].max(common);
    }
    count
}

fn sidebar(
    menu: &Menu,
    line: usize,
    width: usize,
    shared: &[usize],
    theme: &Theme,
) -> Span<'static> {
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
        let depth = shared[line];
        let suffix = file
            .path
            .rmatch_indices('/')
            .nth(depth)
            .map_or(file.path.as_str(), |(offset, _)| &file.path[offset + 1..]);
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
        let available = width.saturating_sub(7 + counts.len());
        let label = if depth != 0
            && (depth > file.path.matches('/').count() || Span::raw(suffix).width() > available)
        {
            format!("{} {suffix}", line + 1)
        } else {
            suffix.to_owned()
        };
        text = format!("{prefix}{} {}", marker(file), window(&label, 0, available));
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
fn viewport<'a>(
    menu: &'a Menu,
    flow: &'a wrap::Flow,
    split: bool,
    current: usize,
    page: usize,
) -> impl Iterator<Item = (usize, Option<usize>)> + 'a {
    let header = usize::from(menu.continuous);
    let files = menu
        .files
        .iter()
        .enumerate()
        .filter(move |(section, _)| menu.continuous || *section == menu.selected);
    let mut focus = current + header;
    let mut total = 0;
    for (section, file) in files.clone() {
        let count = header + flow.len(section, file, split);
        total += count;
        if section < menu.selected {
            focus += count;
        }
    }
    let before = if menu.continuous { page / 2 } else { 1 };
    let mut start = focus.saturating_sub(before).min(total.saturating_sub(page));
    files
        .flat_map(move |(section, file)| {
            let count = header + flow.len(section, file, split);
            // Jump past whole earlier sections without walking every
            // wrapped continuation while rendering near the end.
            let offset = start.min(count);
            start -= offset;
            (offset..count).map(move |line| (section, line.checked_sub(header)))
        })
        .take(page)
}

fn body(
    menu: &Menu,
    flow: &wrap::Flow,
    inner: Rect,
    layout: (bool, usize, usize),
    theme: &Theme,
    painted: &mut Painted,
) -> Vec<Line<'static>> {
    let (split, tree, page) = layout;
    let width = usize::from(inner.width);
    let shared = if tree != 0 {
        shared_names(menu)
    } else {
        Vec::new()
    };
    let content = width.saturating_sub(tree + 2);
    let current = flow.position(menu, split);
    let mut rows = viewport(menu, flow, split, current, page);
    let first = menu
        .selected
        .saturating_sub(page / 2)
        .min(menu.files.len().saturating_sub(page));
    let mut lines = Vec::with_capacity(page);
    for i in 0..page {
        let mut spans = vec![];
        let y = inner.y + 3 + i as u16;
        if tree != 0 {
            let section = first + i;
            spans.push(sidebar(menu, section, tree, &shared, theme));
            if section < menu.files.len() {
                painted
                    .rows
                    .push((Rect::new(inner.x, y, tree as u16 - 1, 1), section));
            }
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
            let label = Span::styled(
                window(&title, 0, content + 2),
                Style::new().fg(theme.secondary).bold(),
            );
            painted.rows.push((
                Rect::new(inner.x + tree as u16, y, label.width() as u16, 1),
                section,
            ));
            spans.push(label);
            lines.push(Line::from(spans));
            continue;
        };
        let focus = section == menu.selected && index == current;
        let fragment = flow.line(section, index);
        let index = fragment.map_or(index, |row| row.lane);
        let offset = if section == menu.selected {
            menu.offset
        } else {
            0
        };
        spans.push(Span::styled(
            if focus { "› " } else { "  " },
            Style::new().fg(theme.accent),
        ));
        let mut cells = PatchCells {
            spans: &mut spans,
            painted,
            theme,
            fragment,
        };
        if let Some(image) = file.raster {
            let size = image.size();
            let label = format!("{size}  ·  Click to enlarge  ·  Enter");
            let left = inner.x + tree as u16 + 2;
            let label = if Span::raw(label.as_str()).width() <= content {
                label
            } else {
                format!("{size} · Enter")
            };
            let width = Span::raw(label.as_str()).width();
            let complete = Span::raw(&file.path).width() <= usize::from(inner.width);
            if focus
                && menu.find.is_none()
                && menu.confirm.is_none()
                && width <= content
                && complete
            {
                painted.image = Some((Rect::new(left, y, width as u16, 1), section));
            }
            let label = if !complete || width > content {
                "Widen to view image".to_owned()
            } else if !focus {
                size
            } else {
                label
            };
            spans.push(Span::styled(
                window(&label, 0, content),
                Style::new().fg(theme.accent_soft),
            ));
        } else if file.rows.is_empty() {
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
                    cells.push(old, content, 0, true, None);
                } else {
                    let (left, right) = wrap::columns(content);
                    cells.push(old, left, offset, true, menu.highlight(section, a));
                    cells.spans.push(Span::styled("│", theme.muted_style()));
                    cells.push(new, right, offset, false, menu.highlight(section, b));
                }
            }
        } else if let Some(row) = file.rows.get(index) {
            cells.push(
                Some(row),
                content,
                offset,
                false,
                menu.highlight(section, Some(index)),
            );
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn custom_help(
    frame: &mut Frame,
    inner: Rect,
    theme: &Theme,
    menu: &Menu,
    keys: &Keymap,
    git: bool,
) {
    let rows = keys.review_rows();
    let count = rows.len();
    let pos = menu.help_row.min(count.saturating_sub(1));
    let width = usize::from(inner.width);
    let height = usize::from(inner.height);
    let title = if git { "Git changes" } else { "Chat changes" };
    let heading = if width >= 48 {
        format!(
            "{title} · keyboard shortcuts · {} of {count} · ↑↓ select",
            pos + 1
        )
    } else {
        format!("Keys · {} of {count} · ↑↓", pos + 1)
    };
    let mut content = vec![Line::styled(
        truncate_display(&heading, width),
        Style::new().fg(theme.accent).bold(),
    )];
    let details = if height >= 9 { 2 } else { 0 };
    let visible = height.saturating_sub(details + 2).max(1);
    let start = super::visible_window(pos, count, visible);
    for (i, (name, key)) in rows.into_iter().enumerate().skip(start).take(visible) {
        let focus = pos == i;
        let prefix = if focus { "› " } else { "  " };
        let label = if width >= 48 {
            format!("{prefix}{name:<21} {key}")
        } else {
            format!("{prefix}{name} · {key}")
        };
        content.push(Line::styled(
            truncate_display(&label, width),
            if focus {
                Style::new().fg(theme.accent_soft).bold()
            } else {
                theme.base()
            },
        ));
    }
    if details > 0 {
        content.push(Line::styled(
            truncate_display(
                "/ Files · Shift+F Find · B Base · ←→ Pan · Alt+PgUp/PgDn Chat",
                width,
            ),
            theme.muted_style(),
        ));
        let instructions = if git {
            "M Menu · A Draft · hidden lines cannot be marked"
        } else {
            "M Menu · hidden lines cannot be marked"
        };
        content.push(Line::styled(
            truncate_display(instructions, width),
            theme.muted_style(),
        ));
    }
    content.push(Line::styled("Esc Back · F7 Hide", theme.muted_style()));
    frame.render_widget(Paragraph::new(content), inner);
}

fn help(frame: &mut Frame, inner: Rect, theme: &Theme, git: bool) {
    let lines = [
        if git {
            "Git changes · keyboard shortcuts"
        } else {
            "Chat changes · keyboard shortcuts"
        },
        "↑ ↓ or k j        Move one row",
        "PgUp PgDn         Page up or down · Ctrl+B / Ctrl+F",
        "Ctrl+U / Ctrl+D   Half page",
        "Home End          First / last line · gg / G",
        "w                 Wrap long lines · ← → pan when unwrapped",
        "[ ]               Previous / next hunk",
        "p n               Previous / next file · Alt+↑ / Alt+↓",
        "v                 Split or unified · narrow windows use unified",
        "f                 Chat beside diff (120+ columns) · Alt+PgUp/PgDn scroll chat",
        "b                 File list · save defaults in /settings diff",
        "s                 Single file / all files",
        "d                 Choose source · B to compare with a branch",
        "/                 Find files · click a file to jump",
        "Shift+F           Find text in loaded changes",
        if git {
            "m Review · M or right-click menu · A Draft marked file"
        } else {
            "m                 Review · M or right-click for a menu"
        },
        "F7                Hide tool details and close",
        "? or Esc          Back to changes",
        if git {
            "Read-only · use /diff worktree --path <file or folder> to narrow."
        } else {
            "Only verified, completed edits from this chat appear here."
        },
        if git {
            "Secret paths, denied files and unsupported formats are hidden."
        } else {
            "Saved previews expire after 30 days and may be pruned earlier."
        },
        "Errors, partial patches and unverified results are omitted.",
        if git {
            "Hidden lines prevent a review mark."
        } else {
            "Hidden lines prevent a review mark. Reopen /diff to refresh."
        },
    ];
    let compact = [
        "Keys · Esc Back · f Chat",
        "n p File / Find F Text",
        "[ ]   Prev / next hunk",
        if git {
            "m Mark  M Menu  A Draft"
        } else {
            "m Review  M Menu"
        },
        "v View  b List  w Wrap",
        "s All d Source B Base",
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
    for (source, turn) in menu.sources() {
        let chosen = source == choice && turn == menu.choosing_turn;
        let (label, info) = match source {
            ReviewSource::Session if turn => {
                ("Last turn", "Completed edits since the latest prompt")
            }
            ReviewSource::Session => ("Session", "Completed edits in this chat"),
            ReviewSource::Uncommitted => ("Worktree", "Local changes against HEAD"),
            ReviewSource::Branch => ("Branch", "Branch and local changes since the merge base"),
            ReviewSource::Committed => (
                "Committed",
                "Commits since the merge base, excluding local edits",
            ),
        };
        let mut name = format!("{} {label}", if chosen { "›" } else { " " });
        if source == menu.source && turn == menu.last_turn {
            name.push_str(" · current");
        }
        if let Some(base) = menu.base_label().filter(|_| source == menu.source) {
            name.push_str("   Base · ");
            name.push_str(&base);
        } else if inner.width >= 52 {
            name.push_str("   ");
            name.push_str(info);
        }
        let style = if chosen {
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
    if usize::from(inner.height) >= lines.len() + 2 {
        lines.push(Line::styled(
            note,
            if marked || !idle {
                Style::new().fg(theme.warning)
            } else {
                theme.muted_style()
            },
        ));
    }
    if usize::from(inner.height) <= lines.len() + 1 {
        lines.push(Line::styled(
            "↑↓ Enter  Esc Back",
            Style::new().fg(theme.accent_soft),
        ));
    } else {
        lines.push(Line::styled(
            "↑↓ Move  Enter Open",
            Style::new().fg(theme.accent_soft),
        ));
        lines.push(Line::styled(
            "Esc Back  B Base",
            Style::new().fg(theme.accent_soft),
        ));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn filtered_list(
    frame: &mut Frame,
    inner: Rect,
    menu: &Menu,
    filter: &Filter,
    theme: &Theme,
) -> Painted {
    let mut painted = Painted::default();
    let bases = menu.bases.as_ref();
    let reviewed = menu.files.iter().filter(|f| f.reviewed).count();
    let remaining = menu.files.len() - reviewed;
    let toggle = if filter.remaining {
        "Ctrl+R Show all"
    } else {
        "Ctrl+R Show remaining"
    };
    let progress = format!("{reviewed}/{} reviewed", menu.files.len());
    let separate = bases.is_none() && toggle.len() + progress.len() + 3 > usize::from(inner.width);
    let page = usize::from(inner.height.saturating_sub(5 + u16::from(separate)));
    let total = filter.matches.len();
    let start = filter
        .cursor
        .saturating_sub(page / 2)
        .min(total.saturating_sub(page));
    let mut query = filter.query.as_str();
    let width = usize::from(inner.width).saturating_sub(3);
    while Span::raw(query).width() > width {
        let next = Span::raw(query)
            .styled_graphemes(Style::new())
            .next()
            .map_or(query.len(), |g| g.symbol.len());
        query = &query[next..];
    }
    let prefix = if query.len() == filter.query.len() {
        "/ "
    } else {
        "/ …"
    };
    let mut lines = vec![
        Line::styled(
            if let Some(picker) = bases {
                let scope = if menu.requested_source() == ReviewSource::Committed {
                    " · Committed"
                } else {
                    ""
                };
                format!("Compare base · {total}/{}{scope}", picker.items.len())
            } else if filter.remaining {
                format!("Remaining · {total}/{remaining}")
            } else {
                format!("Find file · {total}/{}", menu.files.len())
            },
            Style::new().fg(theme.accent).bold(),
        ),
        Line::styled(format!("{prefix}{query}"), theme.base()),
    ];
    for (i, &index) in filter.matches.iter().skip(start).take(page).enumerate() {
        let selected = start + i == filter.cursor;
        let prefix = if selected { "›" } else { " " };
        let label = if let Some(picker) = bases {
            let row = &picker.items[index];
            let mut label = format!("{prefix} {}", row.label);
            // Keep the exact name selectable at the same widths as before.
            let badge = " · automatic";
            if row.resolved
                && Span::raw(&label).width() + Span::raw(badge).width() <= usize::from(inner.width)
            {
                label.push_str(badge);
            }
            label
        } else {
            let file = &menu.files[index];
            format!("{prefix} {} {} {}", index + 1, marker(file), file.path)
        };
        let text = window(&label, 0, usize::from(inner.width));
        if bases.is_none() {
            painted.rows.push((
                Rect::new(
                    inner.x,
                    inner.y + 2 + i as u16,
                    Span::raw(&text).width() as u16,
                    1,
                ),
                index,
            ));
        }
        if selected && (bases.is_none() || text == label) {
            painted.selected = Some(index);
        }
        lines.push(Line::styled(
            text,
            if selected {
                Style::new().fg(theme.accent).bg(theme.selection_bg).bold()
            } else {
                theme.base()
            },
        ));
    }
    if total == 0 {
        lines.push(Line::styled(
            if bases.is_some() {
                "No matching bases"
            } else if filter.remaining && remaining == 0 {
                "All files reviewed"
            } else if filter.remaining {
                "No remaining matches"
            } else {
                "No matching files"
            },
            theme.muted_style(),
        ));
    }
    lines.resize_with(page + 2, Line::default);
    if bases.is_some() {
        let note = if total != 0 && painted.selected.is_none() {
            "Widen to compare"
        } else if reviewed > 0 {
            "Switch clears marks"
        } else {
            "Local refs · no fetch"
        };
        lines.push(Line::styled(note, theme.muted_style()));
    } else if separate {
        lines.push(Line::styled(progress, theme.muted_style()));
        lines.push(Line::styled(toggle, Style::new().fg(theme.accent_soft)));
    } else {
        lines.push(Line::from(vec![
            Span::styled(toggle, Style::new().fg(theme.accent_soft)),
            Span::styled(format!(" · {progress}"), theme.muted_style()),
        ]));
    }
    lines.push(Line::styled(
        "↑↓ Move  Enter Open",
        Style::new().fg(theme.accent_soft),
    ));
    lines.push(Line::styled("Esc Back  Ctrl+U Clear", theme.muted_style()));
    frame.render_widget(Paragraph::new(lines), inner);
    painted
}

/// Never enable drafting from a truncated path, clipped warning or
/// stale confirmation left over from a different layout.
fn confirm_draft(frame: &mut Frame, inner: Rect, menu: &Menu, theme: &Theme) -> bool {
    use super::{markdown, workspace_paths, WrapMode};
    let Some(file) = menu.review_file().filter(|file| file.reviewed) else {
        frame.render_widget(Paragraph::new("Review unavailable · Esc Back"), inner);
        return false;
    };
    let width = usize::from(inner.width);
    let mut lines = vec![
        Line::styled(
            format!("Draft a {} review?", menu.review_scope()),
            theme.muted_style(),
        ),
        Line::default(),
    ];
    lines.extend(
        markdown::wrap_ranges(&file.path, width, WrapMode::Hard)
            .into_iter()
            .map(|range| workspace_paths::path_line(&file.path[range])),
    );
    lines.extend([
        Line::default(),
        Line::raw(format!(
            "{} · +{} -{}",
            file.operation, file.added, file.removed
        )),
        Line::raw("Only this displayed Git snapshot."),
        Line::raw("Edit the prompt before sending."),
        Line::styled("Sending may cost money.", Style::new().fg(theme.warning)),
        Line::default(),
        Line::styled(
            "D Create draft  ·  Esc Cancel",
            Style::new().fg(theme.accent_soft),
        ),
    ]);
    if lines.len() > usize::from(inner.height) || lines.iter().any(|line| line.width() > width) {
        frame.render_widget(Paragraph::new("Enlarge to draft · Esc Cancel"), inner);
        return false;
    }
    frame.render_widget(Paragraph::new(lines), inner);
    true
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    menu: &Menu,
    theme: &Theme,
    idle: bool,
    keys: &Keymap,
) -> Painted {
    let mut painted = Painted::default();
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(theme.base()), area);
    let (title, summary, refresh) = match menu.source {
        ReviewSource::Session if menu.last_turn => (
            "Last turn changes",
            "Edits since the latest prompt · newest first",
            "Read-only · refreshes when the turn finishes",
        ),
        ReviewSource::Session if menu.saved => (
            "Chat file changes",
            "This chat · includes saved edits · newest first",
            "Saved previews expire · reopen /diff to refresh",
        ),
        ReviewSource::Session => (
            "Live file changes",
            "This chat · live snapshot · newest first · repeated edits shown separately",
            "Live edits · reopen /diff to refresh",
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
        ReviewSource::Committed => (
            "Git committed changes",
            "Commits from the merge base to HEAD · local edits excluded",
            "Read-only · filtered files hidden · reopen /diff committed to refresh",
        ),
    };
    let git = menu.source != ReviewSource::Session;
    let (title, refresh) = if menu.path_filter.is_some() {
        (
            format!("Path filter · {title}"),
            "Read-only · repeat the same --path command to refresh",
        )
    } else {
        (title.to_owned(), refresh)
    };
    let block = modal_block(title, theme.accent, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let (split, tree, page) = layout(area, menu);
    let width = usize::from(inner.width);
    if page == 0 {
        frame.render_widget(Paragraph::new("Enlarge window · Esc"), inner);
        return painted;
    }
    if let Some(ticket) = menu.review_confirmation() {
        if confirm_draft(frame, inner, menu, theme) {
            painted.draft = Some(ticket);
        }
        return painted;
    }
    if let Some(picker) = &menu.bases {
        if menu.loading.is_some() || menu.pending.is_some() {
            frame.render_widget(Paragraph::new("Reading bases… · Esc"), inner);
            return painted;
        }
        return filtered_list(frame, inner, menu, &picker.filter, theme);
    }
    if let Some(choice) = menu.choice {
        sources(frame, inner, menu, choice, idle, theme);
        return painted;
    }
    if menu.help {
        if keys.custom_review_keys() {
            custom_help(frame, inner, theme, menu, keys, git);
        } else {
            help(frame, inner, theme, git);
        }
        return painted;
    }
    if git && (menu.pending.is_some() || menu.loading.is_some()) {
        frame.render_widget(Paragraph::new("Reading Git changes… · Esc Cancel"), inner);
        return painted;
    }
    if menu.failed {
        let mut lines = vec![Line::styled(
            "Could not load diff",
            Style::new().fg(theme.warning).bold(),
        )];
        if menu.source == ReviewSource::Committed && width >= 32 {
            lines.push(Line::styled(
                "Committed comparison unavailable",
                theme.muted_style(),
            ));
        }
        if matches!(menu.source, ReviewSource::Branch | ReviewSource::Committed) {
            lines.push(Line::styled(
                "B Choose base",
                Style::new().fg(theme.accent_soft),
            ));
        }
        lines.push(Line::styled("Esc Close", theme.muted_style()));
        frame.render_widget(Paragraph::new(lines), inner);
        return painted;
    }
    if let Some(filter) = &menu.filter {
        return filtered_list(frame, inner, menu, filter, theme);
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
    let summary = if let Some(base) = menu.base_label() {
        format!("Base · {base} · {summary}")
    } else {
        summary
    };
    let mut content = vec![Line::styled(summary, theme.muted_style())];
    let mut issues = vec![];
    if menu.limited {
        issues.push(if git {
            "limit reached · add --path <file or folder> to narrow".to_owned()
        } else {
            "limit reached".to_owned()
        });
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
        let flow = menu.reflow(width.saturating_sub(tree + 2), split);
        let position = flow.position(menu, split) + 1;
        let total = flow.len(menu.selected, file, split);
        let scope = if menu.continuous { "All files · " } else { "" };
        let name = format!(
            "{scope}{}/{} {} {}  {}",
            menu.selected + 1,
            menu.files.len(),
            marker(file),
            file.source,
            file.path
        );
        let title = if file.raster.is_some() && Span::raw(&name).width() > width {
            &file.path
        } else {
            &name
        };
        content.push(Line::styled(window(title, 0, width), active));
        let wrapping = if menu.wrap { "Wrap · " } else { "" };
        let pan = if !menu.wrap && menu.offset > 0 {
            format!(" · offset {}", menu.offset)
        } else {
            String::new()
        };
        content.push(Line::styled(
            format!(
                "{wrapping}{mode} · {position}/{total} · {} +{} -{} · {reviewed} reviewed{pan}",
                file.operation, file.added, file.removed
            ),
            Style::new().fg(theme.secondary),
        ));
        content.extend(body(
            menu,
            &flow,
            inner,
            (split, tree, page),
            theme,
            &mut painted,
        ));
        if menu.confirm == Some(menu.selected) {
            painted.rows.clear();
            let label = if file.reviewed {
                "Mark incomplete"
            } else {
                "Mark reviewed"
            };
            let visible = file.hidden == 0 && Span::raw(&file.path).width() <= width;
            if visible {
                content[1] = Line::styled(file.path.clone(), active);
                painted.action = Some((
                    Rect::new(inner.x, inner.bottom() - 2, label.len() as u16, 1),
                    menu.selected,
                ));
                content.push(Line::styled(label, active.bg(theme.selection_bg)));
                content.push(Line::styled("Enter Apply  Esc Back", theme.muted_style()));
            } else {
                content.push(Line::styled(
                    "Widen to review",
                    Style::new().fg(theme.warning),
                ));
                content.push(Line::styled("Esc Back", theme.muted_style()));
            }
            frame.render_widget(Paragraph::new(content), inner);
            return painted;
        }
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
        } else if menu.last_turn {
            content.push(Line::styled("No edits this turn", active));
            content.push(Line::raw(
                "Only completed edits after a visible prompt appear here.",
            ));
        } else {
            content.push(Line::styled("No live changes", active));
            content.push(Line::raw(
                "No saved edits are available in this view. Reopen /diff after an edit.",
            ));
        }
        content.resize_with(page + 3, Line::default);
    }
    let status = if issues.is_empty() {
        let refresh = if let Some(file) = menu.review_file() {
            let hint = if file.reviewed {
                painted.review = Some(menu.selected);
                "A Draft review"
            } else {
                "m Mark · A Draft review"
            };
            format!("{hint} · {refresh}")
        } else {
            refresh.into()
        };
        Line::styled(truncate_display(&refresh, width), theme.muted_style())
    } else {
        Line::styled(
            truncate_display(&format!("Partial · {}", issues.join(" · ")), width),
            Style::new().fg(theme.warning),
        )
    };
    content.push(status);
    if let Some(find) = &menu.find {
        let label = if find.query.trim().is_empty() {
            "Find text".to_owned()
        } else if find.count() == 0 {
            "No matches".to_owned()
        } else {
            format!("Find {}/{}", find.number + 1, find.count())
        };
        let room = width.saturating_sub(label.len() + 3);
        let query = super::tail_display(&find.query, room);
        content[0] = Line::styled(format!("{label} › {query}"), active);
        let hint = if width >= 67 {
            "Enter/F3 Next · Shift+F3 Prev · Tab Keep · Ctrl+U Clear · Esc Back"
        } else if width >= 37 {
            "↑↓ Next/prev  Tab Keep  Esc Restore"
        } else {
            "↑↓  Tab Keep  Esc Back"
        };
        content.push(Line::styled(hint, Style::new().fg(theme.accent_soft)));
        painted.rows.clear();
        frame.render_widget(Paragraph::new(content), inner);
        return painted;
    }
    let hint = if keys.custom_review_keys() {
        if width < 44 {
            "Esc Back · F1 Keys"
        } else {
            "Esc Back · F1 Keys · / Files · Shift+F Find · M Menu"
        }
    } else if area.width < frame.area().width {
        "Esc ? / Find F Text w Wrap s One/all d Source B Base v View m Review f Full"
    } else if super::review_chat::available(frame.area()) {
        "/ Find  Shift+F Text  n p File  [ ] Hunk  s One/all  d Source  B Base  v View w Wrap m Review f Chat ? Esc"
    } else if width < 29 {
        "Esc ? / F Text w Wrap"
    } else if width < 46 {
        "Esc ? / Find F Text w Wrap"
    } else if width < 58 {
        "Esc ? / Find F Text w Wrap s All d Source"
    } else if width < 85 {
        "Esc ? / Find Shift+F Text w Wrap s One/all d Source B Base"
    } else {
        "/ Find F Text n p File [] Hunk s One/all d Source B Base v View w Wrap m Review ? Esc"
    };
    content.push(Line::styled(hint, Style::new().fg(theme.accent_soft)));
    frame.render_widget(Paragraph::new(content), inner);
    painted
}
