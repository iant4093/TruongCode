use super::{labels, layout, Diagram, Edge, Head, Shape, Stroke, Theme};
use ratatui::text::Line;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Down,
    Up,
    Left,
    Right,
}

pub(super) fn direction(header: &str) -> Option<Direction> {
    let mut words = header.split_whitespace();
    if !matches!(words.next()?, "flowchart" | "graph") {
        return None;
    }
    let value = match words.next().unwrap_or("TB") {
        "TB" | "TD" => Direction::Down,
        "BT" => Direction::Up,
        "LR" => Direction::Right,
        "RL" => Direction::Left,
        _ => return None,
    };
    words.next().is_none().then_some(value)
}

fn node(graph: &mut Diagram, input: &mut &str) -> Option<usize> {
    let name = labels::identifier(input)?;
    if name == "end"
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "subgraph"
                | "direction"
                | "click"
                | "linkstyle"
                | "style"
                | "class"
                | "classdef"
                | "callback"
                | "href"
                | "acctitle"
                | "accdescr"
                | "flowchart"
                | "graph"
        )
    {
        return None;
    }
    for (start, end, shape) in [
        ("([", "])", Shape::Rounded),
        ("((", "))", Shape::Circle),
        ("[(", ")]", Shape::Database),
        ("[[", "]]", Shape::Process),
        ("[", "]", Shape::Box),
        ("(", ")", Shape::Rounded),
        ("{", "}", Shape::Decision),
    ] {
        if let Some(body) = input.strip_prefix(start) {
            let (text, remaining) = body.split_once(end)?;
            if !text.trim().starts_with('"') && text.contains(['[', ']', '(', ')', '{', '}']) {
                return None;
            }
            if start == "[" && (text.starts_with('/') || text.ends_with('/')) {
                return None;
            }
            *input = remaining.trim_start();
            return graph.intern(name, Some((labels::label(text)?, shape)));
        }
    }
    graph.intern(name, None)
}

fn group(graph: &mut Diagram, input: &mut &str) -> Option<Vec<usize>> {
    let mut result = vec![node(graph, input)?];
    while let Some(tail) = input.strip_prefix('&') {
        *input = tail.trim_start();
        let next = node(graph, input)?;
        if result.contains(&next) {
            return None;
        }
        result.push(next);
    }
    Some(result)
}

fn connector(input: &mut &str) -> Option<(Stroke, Head, Option<String>)> {
    use Head::{Both, Forward};
    use Stroke::{Dotted, Heavy, Solid};
    for (symbol, stroke, head) in [
        ("<-->", Solid, Both),
        ("<-.->", Dotted, Both),
        ("<==>", Heavy, Both),
        ("-->", Solid, Forward),
        ("-.->", Dotted, Forward),
        ("==>", Heavy, Forward),
        ("---", Solid, Head::None),
        ("-.-", Dotted, Head::None),
        ("===", Heavy, Head::None),
    ] {
        if let Some(tail) = input.strip_prefix(symbol) {
            // In Mermaid these letters bind to the link as circle/cross
            // markers. Treating them as part of the next ID would invent
            // a node and lose the actual target.
            if head == Head::None && tail.starts_with(['o', 'x']) {
                return None;
            }
            *input = tail.trim_start();
            let caption = if let Some(tail) = input.strip_prefix('|') {
                let (text, tail) = tail.split_once('|')?;
                *input = tail.trim_start();
                Some(labels::label(text)?)
            } else {
                None
            };
            return Some((stroke, head, caption));
        }
    }
    for (start, end, stroke) in [
        ("-- ", " -->", Solid),
        ("-. ", " .->", Dotted),
        ("== ", " ==>", Heavy),
    ] {
        if let Some(tail) = input.strip_prefix(start) {
            let (text, tail) = tail.split_once(end)?;
            *input = tail.trim_start();
            return Some((stroke, Forward, Some(labels::label(text)?)));
        }
    }
    None
}

pub(super) fn parse(graph: &mut Diagram, rows: &[&str]) -> Option<()> {
    let statements = rows.iter().flat_map(|row| row.split(';')).skip(1);
    for statement in statements {
        let mut input = statement.trim();
        if input.is_empty() {
            continue;
        }
        let mut from = group(graph, &mut input)?;
        while !input.is_empty() {
            let (stroke, head, label) = connector(&mut input)?;
            let to = group(graph, &mut input)?;
            for &left in &from {
                for &right in &to {
                    graph.link(Edge {
                        from: left,
                        to: right,
                        label: label.clone(),
                        stroke,
                        head,
                    })?;
                }
            }
            from = to;
        }
    }
    Some(())
}

pub(super) fn render(
    graph: &Diagram,
    direction: Direction,
    width: usize,
    theme: &Theme,
) -> Option<Vec<Line<'static>>> {
    layout::chain(graph, direction, width, theme).or_else(|| layout::branches(graph, width, theme))
}
