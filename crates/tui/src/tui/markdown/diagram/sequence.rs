//! Preserve the source order of messages and annotations in every projection.
//! Participants remain indices until display so a later alias replaces the ID
//! in notes, activation labels and Find as well as the participant header.
mod parser;
#[cfg(test)]
mod tests;

use super::{
    labels,
    layout::{cells, ink, pad, wrap as graphemes},
    Diagram, Edge, Head, Shape, Stroke, Theme, MAX_BYTES, MAX_NODES,
};
use crate::tui::markdown::{wrap_line, WrapMode};
use ratatui::text::Line;

#[derive(Default)]
pub(super) struct Sequence {
    steps: Vec<Step>,
}

type Activity = [u8; MAX_NODES];

enum Step {
    Message {
        edge: usize,
        active: Activity,
    },
    Fragment {
        depth: usize,
        marker: char,
        label: String,
    },
    Note {
        position: &'static str,
        over: Vec<usize>,
        label: String,
    },
    Group {
        label: String,
        members: Vec<usize>,
    },
    Activation {
        participant: usize,
        start: bool,
    },
}

pub(super) fn parse(graph: &mut Diagram, rows: &[&str]) -> Option<Sequence> {
    let sequence = parser::parse(graph, rows)?;
    // A long alias may be referenced by many short notes. Bound the expanded
    // labels before wrapping them, even when the original source was short.
    let mut bytes = 0;
    for label in sequence.labels(graph) {
        bytes += label.len();
        if bytes > MAX_BYTES {
            return None;
        }
    }
    Some(sequence)
}

// Prefer complete words for prose. The diagram wrapper also preserves a
// grapheme wider than the viewport as a lossless sequence of Unicode escapes.
fn wrap(text: &str, width: usize) -> Vec<String> {
    if width < 6 || !text.contains(' ') || cells(text) <= width {
        return graphemes(text, width);
    }
    let rows = wrap_line(Line::raw(text.to_owned()), width, WrapMode::Word, &[]);
    if rows.iter().any(|row| row.width() > width) {
        return graphemes(text, width);
    }
    rows.into_iter().map(|row| row.to_string()).collect()
}

impl Step {
    fn label(&self, graph: &Diagram) -> String {
        let names = |ids: &[usize]| {
            ids.iter()
                .map(|&i| graph.nodes[i].title())
                .collect::<Vec<_>>()
                .join(", ")
        };
        match self {
            Self::Message { edge, .. } => graph.edges[*edge].label.clone().unwrap_or_default(),
            Self::Fragment { label, .. } => label.clone(),
            Self::Group { label, members } => format!("{label}: {}", names(members)),
            Self::Note {
                position,
                over,
                label,
            } => format!("Note {position} {}: {label}", names(over)),
            Self::Activation { participant, start } => {
                let action = if *start { "activate" } else { "deactivate" };
                format!("{action} {}", graph.nodes[*participant].title())
            }
        }
    }

    fn annotation(
        &self,
        graph: &Diagram,
        width: usize,
        theme: &Theme,
        positions: &[usize],
    ) -> Vec<Line<'static>> {
        let (depth, marker, color) = match self {
            Self::Message { .. } => return Vec::new(),
            Self::Fragment { depth, marker, .. } => (*depth, *marker, theme.accent),
            Self::Note { .. } => (0, '◇', theme.secondary),
            Self::Group { .. } => (0, '▤', theme.accent_soft),
            Self::Activation { start, .. } => (0, if *start { '▲' } else { '▽' }, theme.secondary),
        };
        let label = self.label(graph);
        let length = cells(&label) + 2;
        let offset = match self {
            Self::Note { position, over, .. } if !positions.is_empty() => {
                let start = positions[over[0]];
                let finish = positions[over[over.len() - 1]];
                match *position {
                    "right of" => start + 1,
                    "left of" => start.saturating_sub(length + 1),
                    _ => ((start + finish) / 2).saturating_sub(length / 2),
                }
            }
            Self::Activation { participant, .. } if !positions.is_empty() => {
                positions[*participant]
            }
            _ => 0,
        }
        .min(width.saturating_sub(length));
        let margin = offset + depth * 2 + 2;
        if width < margin + 4 {
            return wrap(&label, width)
                .into_iter()
                .map(|s| Line::from(ink(s, color)))
                .collect();
        }
        wrap(&label, width - margin)
            .into_iter()
            .enumerate()
            .map(|(i, part)| {
                let prefix = if i == 0 {
                    ink(
                        format!("{}{}{marker} ", " ".repeat(offset), "│ ".repeat(depth)),
                        color,
                    )
                } else {
                    pad(margin)
                };
                Line::from(vec![prefix, ink(part, color)])
            })
            .collect()
    }
}

impl Sequence {
    fn labels<'a>(&'a self, graph: &'a Diagram) -> impl Iterator<Item = String> + 'a {
        graph
            .nodes
            .iter()
            .map(|node| node.title().to_owned())
            .chain(self.steps.iter().map(|step| step.label(graph)))
    }

    pub(super) fn text(&self, graph: &Diagram) -> String {
        self.labels(graph).collect::<Vec<_>>().join("\n")
    }

    pub(super) fn render(
        &self,
        graph: &Diagram,
        width: usize,
        theme: &Theme,
    ) -> Vec<Line<'static>> {
        lifelines(graph, &self.steps, width, theme)
            .filter(|lines| lines.iter().all(|row| row.width() <= width))
            .unwrap_or_else(|| self.compact(graph, width, theme))
    }

    fn compact(&self, graph: &Diagram, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        for (i, node) in graph.nodes.iter().enumerate() {
            let icon = if node.shape == Shape::Actor {
                "♙ "
            } else {
                ""
            };
            let label = format!("#{} {icon}{}", i + 1, node.title());
            out.extend(
                wrap(&label, width)
                    .into_iter()
                    .map(|s| Line::from(ink(s, theme.text))),
            );
        }
        for step in &self.steps {
            let Step::Message { edge, .. } = step else {
                out.extend(step.annotation(graph, width, theme, &[]));
                continue;
            };
            let edge = &graph.edges[*edge];
            let reverse = if edge.head == Head::Both { "◀" } else { "" };
            let route = format!(
                "#{} {reverse}{}{} #{} {}",
                edge.from + 1,
                edge.rule(),
                edge.tip(false),
                edge.to + 1,
                step.label(graph)
            );
            out.extend(
                wrap(&route, width)
                    .into_iter()
                    .map(|s| Line::from(ink(s, theme.secondary))),
            );
        }
        out
    }
}

fn arrow(edge: &Edge, tracks: &[char], from: usize, to: usize) -> Vec<String> {
    let rule = edge.rule();
    let mut top = tracks.to_vec();
    if from == to {
        let mut bottom = tracks.to_vec();
        if from + 3 < tracks.len() && tracks[from + 1..=from + 3].iter().all(|&c| c == ' ') {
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
        *cell = if *cell == ' ' { rule } else { '┼' };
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

fn lifelines(
    graph: &Diagram,
    steps: &[Step],
    width: usize,
    theme: &Theme,
) -> Option<Vec<Line<'static>>> {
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
    for step in steps {
        let Step::Message { edge, active } = step else {
            out.extend(step.annotation(graph, width, theme, &positions));
            continue;
        };
        for (&column, &level) in positions.iter().zip(active) {
            tracks[column] = if level == 0 { '│' } else { '┃' };
        }
        let edge = &graph.edges[*edge];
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
    for &column in &positions {
        tracks[column] = '│';
    }
    out.push(Line::from(ink(
        tracks.into_iter().collect::<String>(),
        theme.muted,
    )));
    Some(out)
}
