use super::{
    labels,
    layout::{cells, ink, pad, wrap},
    Diagram, Edge, Head, Shape, Stroke, Theme,
};
use ratatui::text::Line;

pub(super) fn parse(graph: &mut Diagram, rows: &[&str]) -> Option<()> {
    let mut numbered = false;
    for &row in rows {
        if row == "autonumber" && graph.edges.is_empty() && !numbered {
            numbered = true;
            continue;
        }
        if let Some((kind @ ("participant" | "actor"), rest)) = row.split_once(' ') {
            let mut rest = rest.trim_start();
            let name = labels::identifier(&mut rest)?;
            let title = if rest.is_empty() {
                name.to_owned()
            } else {
                labels::label(rest.strip_prefix("as ")?)?
            };
            let shape = if kind == "actor" {
                Shape::Actor
            } else {
                Shape::Box
            };
            graph.intern(name, Some((title, shape)))?;
            continue;
        }
        let (route, caption) = row.split_once(':')?;
        let (left, right, stroke, head) = [
            ("<<-->>", Stroke::Dotted, Head::Both),
            ("<<->>", Stroke::Solid, Head::Both),
            ("-->>", Stroke::Dotted, Head::Forward),
            ("->>", Stroke::Solid, Head::Forward),
            ("-->", Stroke::Dotted, Head::Open),
            ("->", Stroke::Solid, Head::Open),
            ("--)", Stroke::Dotted, Head::Open),
            ("-)", Stroke::Solid, Head::Open),
            ("--x", Stroke::Dotted, Head::Cross),
            ("-x", Stroke::Solid, Head::Cross),
        ]
        .into_iter()
        .find_map(|(token, stroke, head)| {
            route.split_once(token).map(|(a, b)| (a, b, stroke, head))
        })?;
        let mut source = left.trim();
        let mut target = right.trim();
        let from = labels::identifier(&mut source)?;
        let to = labels::identifier(&mut target)?;
        if !source.is_empty() || !target.is_empty() {
            return None;
        }
        let from = graph.intern(from, None)?;
        let to = graph.intern(to, None)?;
        let caption = labels::label(caption)?;
        let label = if numbered {
            format!("{}. {caption}", graph.edges.len() + 1)
        } else {
            caption
        };
        graph.link(Edge {
            from,
            to,
            label: Some(label),
            stroke,
            head,
        })?;
    }
    Some(())
}

fn arrow(edge: &Edge, tracks: &[char], from: usize, to: usize) -> Vec<String> {
    let rule = edge.rule();
    let mut top = tracks.to_vec();
    if from == to {
        let mut bottom = tracks.to_vec();
        if from + 3 < tracks.len() && !tracks[from + 1..=from + 3].contains(&'│') {
            top[from..=from + 3].copy_from_slice(&['├', rule, rule, '┐']);
            if edge.head == Head::Both {
                top[from + 1] = edge.tip(true);
            }
            bottom[from + 1..=from + 3].copy_from_slice(&[edge.tip(true), rule, '┘']);
        } else {
            top[from - 3..=from].copy_from_slice(&['┌', rule, rule, '┤']);
            if edge.head == Head::Both {
                top[from - 1] = edge.tip(false);
            }
            bottom[from - 3..from].copy_from_slice(&['└', rule, edge.tip(false)]);
        }
        return vec![top.into_iter().collect(), bottom.into_iter().collect()];
    }
    let low = from.min(to);
    let high = from.max(to);
    for cell in &mut top[low + 1..high] {
        *cell = if *cell == '│' { '┼' } else { rule };
    }
    top[from] = if from < to { '├' } else { '┤' };
    if from < to || edge.head == Head::Both {
        top[high - 1] = edge.tip(false);
    }
    if from > to || edge.head == Head::Both {
        top[low + 1] = edge.tip(true);
    }
    vec![top.into_iter().collect()]
}

pub(super) fn render(graph: &Diagram, width: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let count = graph.nodes.len();
    let frames: Vec<_> = graph.nodes.iter().map(|node| node.frame(theme)).collect();
    let occupied = frames.iter().map(|frame| frame[0].width()).sum::<usize>();
    let spare = width.checked_sub(occupied)?;
    let gap = if count > 1 {
        (spare / (count - 1)).min(16)
    } else {
        0
    };
    if count > 1 && gap < 2 {
        return None;
    }
    let mut at = 0;
    let mut out = vec![Line::default(); 3];
    let mut positions = Vec::new();
    for frame in frames {
        let size = frame[0].width();
        positions.push(at + size / 2);
        for (line, node) in out.iter_mut().zip(frame) {
            if at != 0 {
                line.spans.push(pad(gap));
            }
            line.spans.extend(node.spans);
        }
        at += size + gap;
    }
    let end = if count == 1 {
        width.min(occupied + 18)
    } else {
        at - gap
    };
    let mut tracks = vec![' '; end];
    for &column in &positions {
        tracks[column] = '│';
    }
    for edge in &graph.edges {
        let from = positions[edge.from];
        let to = positions[edge.to];
        let (left, right) = if from == to {
            if from < 3 && from + 3 >= end {
                return None;
            }
            let start = edge.from.checked_sub(1).map_or(0, |i| positions[i] + 1);
            (start, positions.get(edge.from + 1).copied().unwrap_or(end))
        } else {
            (from.min(to) + 1, from.max(to))
        };
        for part in wrap(edge.label.as_deref()?, right - left) {
            let length = cells(&part);
            let start = left + (right - left).checked_sub(length)? / 2;
            out.push(Line::from(vec![
                ink(tracks[..start].iter().collect::<String>(), theme.muted),
                ink(part, theme.text),
                ink(
                    tracks[start + length..].iter().collect::<String>(),
                    theme.muted,
                ),
            ]));
        }
        for row in arrow(edge, &tracks, from, to) {
            out.push(Line::from(ink(row, theme.secondary)));
        }
    }
    out.push(Line::from(ink(
        tracks.into_iter().collect::<String>(),
        theme.muted,
    )));
    Some(out)
}
