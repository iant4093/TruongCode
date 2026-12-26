//! Prefer framed paths or a branch tree. The compact layout references
//! nodes by position so dense graphs never repeat long labels per edge.
use super::{flow::Direction, Diagram, Edge, Head, Node, Shape, Stroke, Theme};
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};

pub(super) fn cells(value: &str) -> usize {
    Span::raw(value).width()
}

pub(super) fn ink(text: impl Into<String>, color: Color) -> Span<'static> {
    Span::styled(text.into(), Style::new().fg(color))
}

pub(super) fn pad(width: usize) -> Span<'static> {
    Span::raw(" ".repeat(width))
}

/// Break only between graphemes. In a one-cell viewport a double-cell
/// character cannot fit even on its own, so preserve its Unicode values.
pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut part = String::new();
    let mut used = 0;
    for unit in Span::raw(text).styled_graphemes(Style::new()) {
        let size = cells(unit.symbol);
        if used + size > width && !part.is_empty() {
            lines.push(std::mem::take(&mut part));
            used = 0;
        }
        if size > width {
            lines.extend(
                unit.symbol
                    .chars()
                    .flat_map(char::escape_unicode)
                    .map(|ch| ch.to_string()),
            );
        } else {
            part.push_str(unit.symbol);
            used += size;
        }
    }
    if !part.is_empty() {
        lines.push(part);
    }
    lines
}

impl Node {
    fn visible(&self) -> String {
        let marker = match self.shape {
            Shape::Actor => "♙ ",
            Shape::Circle => "◎ ",
            Shape::Decision => "◇ ",
            Shape::Database => "▤ ",
            Shape::Process => "▣ ",
            _ => "",
        };
        format!("{marker}{}", self.title())
    }

    pub(super) fn frame(&self, theme: &Theme) -> [Line<'static>; 3] {
        let visible = self.visible();
        let rule = "─".repeat(cells(&visible) + 2);
        let (tl, tr, bl, br) = match self.shape {
            Shape::Rounded | Shape::Circle | Shape::Actor => ('╭', '╮', '╰', '╯'),
            _ => ('┌', '┐', '└', '┘'),
        };
        let border = if self.shape == Shape::Decision {
            theme.accent
        } else {
            theme.muted
        };
        [
            Line::from(ink(format!("{tl}{rule}{tr}"), border)),
            Line::from(vec![
                ink("│ ", border),
                ink(visible, theme.text),
                ink(" │", border),
            ]),
            Line::from(ink(format!("{bl}{rule}{br}"), border)),
        ]
    }
}

impl Edge {
    pub(super) fn rule(&self) -> char {
        match self.stroke {
            Stroke::Solid => '─',
            Stroke::Dotted => '┄',
            Stroke::Heavy => '━',
        }
    }

    pub(super) fn tip(&self, left: bool) -> char {
        match self.head {
            Head::None => self.rule(),
            Head::Cross => '×',
            Head::Open => {
                if left {
                    '◁'
                } else {
                    '▷'
                }
            }
            _ => {
                if left {
                    '◀'
                } else {
                    '▶'
                }
            }
        }
    }

    fn connector(&self, left: bool) -> String {
        let rule = self.rule();
        let begin = if left || self.head == Head::Both {
            self.tip(true)
        } else {
            rule
        };
        let end = if !left || self.head == Head::Both {
            self.tip(false)
        } else {
            rule
        };
        match &self.label {
            Some(caption) => format!("{begin}{rule} {caption} {rule}{end}"),
            None => format!("{begin}{rule}{rule}{end}"),
        }
    }

    fn vertical(&self, up: bool) -> String {
        let middle = match self.stroke {
            Stroke::Solid => '│',
            Stroke::Dotted => '┆',
            Stroke::Heavy => '┃',
        };
        let point = match self.head {
            Head::None => middle,
            Head::Both => '↕',
            _ if up => '▲',
            _ => '▼',
        };
        match &self.label {
            Some(caption) => format!("{point} {caption}"),
            None => point.to_string(),
        }
    }
}

/// Chains with one source, one sink and no unvisited cycle can be drawn
/// without repeating any nodes. Rotate to vertical if the row is too wide.
pub(super) fn chain(
    graph: &Diagram,
    direction: Direction,
    width: usize,
    theme: &Theme,
) -> Option<Vec<Line<'static>>> {
    let count = graph.nodes.len();
    if graph.edges.len() + 1 != count {
        return None;
    }
    let mut next = vec![None; count];
    let mut roots = vec![true; count];
    for edge in &graph.edges {
        if next[edge.from].replace(edge).is_some() || !roots[edge.to] {
            return None;
        }
        roots[edge.to] = false;
    }
    let mut at = roots.iter().position(|root| *root)?;
    let mut boxes = Vec::with_capacity(count);
    let mut edges = Vec::new();
    for _ in 0..count {
        boxes.push(graph.nodes[at].frame(theme));
        let Some(edge) = next[at] else { break };
        edges.push(edge);
        at = edge.to;
    }
    if boxes.len() != count || edges.len() + 1 != count {
        return None;
    }

    let left = direction == Direction::Left;
    if matches!(direction, Direction::Left | Direction::Right) {
        let links: Vec<_> = edges.iter().map(|e| e.connector(left)).collect();
        let total = boxes.iter().map(|node| node[0].width()).sum::<usize>()
            + links.iter().map(|link| cells(link)).sum::<usize>();
        if total <= width {
            let mut result = vec![Line::default(); 3];
            for i in 0..count {
                let index = if left { count - 1 - i } else { i };
                if i > 0 {
                    let link = &links[if left { index } else { i - 1 }];
                    result[0].spans.push(pad(cells(link)));
                    result[1].spans.push(ink(link, theme.secondary));
                    result[2].spans.push(pad(cells(link)));
                }
                for (row, node) in result.iter_mut().zip(&boxes[index]) {
                    row.spans.extend(node.spans.iter().cloned());
                }
            }
            return Some(result);
        }
    }
    let up = direction == Direction::Up;
    if up {
        boxes.reverse();
        edges.reverse();
    }
    let widest = boxes.iter().map(|node| node[0].width()).max()?;
    if widest > width {
        return None;
    }
    let middle = widest / 2;
    let mut out = Vec::new();
    for (i, node) in boxes.into_iter().enumerate() {
        let offset = middle - node[0].width() / 2;
        for mut row in node {
            row.spans.insert(0, pad(offset));
            out.push(row);
        }
        if let Some(edge) = edges.get(i) {
            let link = edge.vertical(up);
            if middle + cells(&link) > width {
                return None;
            }
            out.push(Line::from(vec![pad(middle), ink(link, theme.secondary)]));
        }
    }
    Some(out)
}

/// Expand a node once. An explicit numbered return link represents every
/// merge, back edge or self-loop, including components without a root.
pub(super) fn branches(graph: &Diagram, width: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let mut outgoing = vec![Vec::new(); graph.nodes.len()];
    let mut incoming = vec![false; graph.nodes.len()];
    for edge in &graph.edges {
        outgoing[edge.from].push(edge);
        incoming[edge.to] = true;
    }
    let mut seen = vec![false; graph.nodes.len()];
    let mut out = Vec::new();
    let all = 0..graph.nodes.len();
    for root in all.clone().filter(|i| !incoming[*i]).chain(all) {
        if seen[root] {
            continue;
        }
        let mut todo = vec![(root, String::new(), None::<&Edge>, true)];
        while let Some((index, mut prefix, incoming, last)) = todo.pop() {
            let mut row: Line<'static> = Line::default();
            if let Some(edge) = incoming {
                let joint = if last { '└' } else { '├' };
                row.spans.push(ink(
                    format!("{prefix}{joint}{} ", edge.connector(false)),
                    theme.secondary,
                ));
                prefix.push_str(if last { "  " } else { "│ " });
            }
            if seen[index] {
                row.spans
                    .push(ink(format!("↩ #{}", index + 1), theme.accent));
            } else {
                row.spans
                    .push(ink(format!("#{} ", index + 1), theme.accent));
                row.spans
                    .push(ink(graph.nodes[index].visible(), theme.text));
                seen[index] = true;
                for (offset, &edge) in outgoing[index].iter().enumerate().rev() {
                    todo.push((
                        edge.to,
                        prefix.clone(),
                        Some(edge),
                        offset + 1 == outgoing[index].len(),
                    ));
                }
            }
            if row.width() > width {
                return None;
            }
            out.push(row);
        }
    }
    Some(out)
}

pub(super) fn compact(graph: &Diagram, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut add = |text: String, color| {
        out.extend(
            wrap(&text, width)
                .into_iter()
                .map(|part| Line::from(ink(part, color))),
        );
    };
    for (i, node) in graph.nodes.iter().enumerate() {
        add(format!("#{} {}", i + 1, node.visible()), theme.text);
    }
    for edge in &graph.edges {
        add(
            format!(
                "#{} {} #{}",
                edge.from + 1,
                edge.connector(false),
                edge.to + 1
            ),
            theme.secondary,
        );
    }
    out
}
