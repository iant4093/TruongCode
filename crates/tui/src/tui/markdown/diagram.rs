//! Inert, bounded Markdown diagrams. Accept a complete supported diagram or
//! leave the entire fence to the code renderer, including while streaming.
mod flow;
mod gantt;
mod gitgraph;
mod labels;
mod layout;
mod sequence;
mod state;
mod timeline;

#[cfg(test)]
mod tests;

use crate::tui::theme::Theme;
use ratatui::text::Line;

pub(super) const MAX_BYTES: usize = 8 * 1024;
const MAX_ROWS: usize = 128;
const MAX_NODES: usize = 32;
const MAX_EDGES: usize = 64;
const MAX_COLUMNS: usize = 240;

pub(super) struct Diagram {
    kind: Kind,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

enum Kind {
    Flow(flow::Direction),
    Sequence(sequence::Sequence),
    GitGraph,
    Gantt(gantt::Schedule),
    Timeline(timeline::Timeline),
}

struct Node {
    id: String,
    label: Option<String>,
    shape: Shape,
}

impl Node {
    fn title(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Shape {
    #[default]
    Box,
    Rounded,
    Circle,
    Decision,
    Database,
    Process,
    Actor,
}

struct Edge {
    from: usize,
    to: usize,
    label: Option<String>,
    stroke: Stroke,
    head: Head,
}

#[derive(Clone, Copy)]
enum Stroke {
    Solid,
    Dotted,
    Heavy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Head {
    Forward,
    Open,
    Both,
    None,
    Cross,
}

pub(super) fn parse(body: &str) -> Option<Diagram> {
    if body.len() > MAX_BYTES || !labels::safe_source(body) {
        return None;
    }
    let mut rows = Vec::new();
    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("%% ") {
            continue;
        }
        if line.len() > 1024 || rows.len() == MAX_ROWS {
            return None;
        }
        rows.push(line);
    }
    let header = *rows.first()?;
    let state = header.eq_ignore_ascii_case("stateDiagram")
        || header.eq_ignore_ascii_case("stateDiagram-v2");
    let mut diagram = Diagram {
        kind: if state {
            Kind::Flow(flow::Direction::Down)
        } else if header.eq_ignore_ascii_case("gantt") {
            Kind::Gantt(gantt::parse(&rows[1..])?)
        } else if timeline::header(header) {
            Kind::Timeline(timeline::parse(&rows[1..])?)
        } else if header.eq_ignore_ascii_case("sequenceDiagram") {
            Kind::Sequence(sequence::Sequence::default())
        } else if matches!(header, "gitGraph" | "gitGraph:") {
            Kind::GitGraph
        } else {
            Kind::Flow(flow::direction(header.split(';').next()?)?)
        },
        nodes: Vec::new(),
        edges: Vec::new(),
    };
    match diagram.kind {
        Kind::Flow(_) if state => {
            diagram.kind = Kind::Flow(state::parse(&mut diagram, &rows[1..])?)
        }
        Kind::Flow(_) => flow::parse(&mut diagram, &rows)?,
        Kind::Timeline(_) | Kind::Gantt(_) => return Some(diagram),
        Kind::Sequence(_) => {
            diagram.kind = Kind::Sequence(sequence::parse(&mut diagram, &rows[1..])?)
        }
        Kind::GitGraph => gitgraph::parse(&mut diagram, &rows[1..])?,
    }
    // A single fan-out can multiply a long caption across many links.
    // Bound that expansion too, before any width-dependent layout.
    let visible = diagram.labels().map(str::len).sum::<usize>();
    (!diagram.nodes.is_empty() && visible <= MAX_BYTES).then_some(diagram)
}

impl Diagram {
    fn intern(&mut self, id: &str, explicit: Option<(String, Shape)>) -> Option<usize> {
        if let Some(index) = self.nodes.iter().position(|node| node.id == id) {
            if let Some((label, shape)) = explicit {
                let node = &mut self.nodes[index];
                if node.label.is_some() && (node.title() != label || node.shape != shape) {
                    return None;
                }
                node.label = Some(label);
                node.shape = shape;
            }
            return Some(index);
        }
        if self.nodes.len() == MAX_NODES {
            return None;
        }
        let (label, shape) = match explicit {
            Some((title, shape)) => (Some(title), shape),
            None => (None, Shape::Box),
        };
        self.nodes.push(Node {
            id: id.into(),
            label,
            shape,
        });
        Some(self.nodes.len() - 1)
    }

    fn link(&mut self, edge: Edge) -> Option<()> {
        if self.edges.len() >= MAX_EDGES {
            return None;
        }
        self.edges.push(edge);
        Some(())
    }

    // Find sees only displayed titles and captions. Source identifiers
    // that have been replaced with labels are never added to the index.
    fn labels(&self) -> impl Iterator<Item = &str> {
        self.nodes
            .iter()
            .map(Node::title)
            .chain(self.edges.iter().filter_map(|edge| edge.label.as_deref()))
    }

    pub(super) fn text(&self) -> String {
        match &self.kind {
            Kind::Gantt(schedule) => schedule.text(),
            Kind::Timeline(timeline) => timeline.text(),
            Kind::Sequence(sequence) => sequence.text(self),
            _ => self.labels().collect::<Vec<_>>().join("\n"),
        }
    }

    // A split or clipped parent list can suggest a different merge. Let
    // the ordinary code renderer handle the entire fence in that case.
    pub(super) fn fits(&self, width: usize, intact: bool) -> bool {
        match &self.kind {
            Kind::Gantt(schedule) => intact && schedule.fits(width),
            Kind::Timeline(_) => intact && width >= 6,
            Kind::Sequence(_) => intact,
            Kind::GitGraph => {
                intact
                    && self
                        .labels()
                        .all(|row| layout::cells(row) + 2 <= width.min(MAX_COLUMNS))
            }
            _ => true,
        }
    }

    pub(super) fn render(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let width = width.min(MAX_COLUMNS);
        if width == 0 {
            return Vec::new();
        }
        let lines = match self.kind {
            Kind::Flow(direction) => flow::render(self, direction, width, theme),
            Kind::Sequence(ref sequence) => return sequence.render(self, width, theme),
            Kind::GitGraph => Some(gitgraph::render(self, theme)),
            Kind::Gantt(ref schedule) => return schedule.render(width, theme),
            Kind::Timeline(ref timeline) => return timeline.render(width, theme),
        };
        lines
            .filter(|rows| rows.iter().all(|row| row.width() <= width))
            .unwrap_or_else(|| layout::compact(self, width, theme))
    }
}
