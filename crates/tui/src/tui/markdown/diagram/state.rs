//! State machines reuse the flow renderer. Distinguish the two [*]
//! endpoints and qualify nested state labels with their containing state.
use super::{flow::Direction, labels, Diagram, Edge, Head, Shape, Stroke};
use std::collections::{BTreeMap, BTreeSet};

fn id(mut name: &str) -> Option<&str> {
    let key = labels::identifier(&mut name)?;
    name.is_empty().then_some(key)
}

fn declaration(graph: &mut Diagram, body: &str, composite: bool) -> Option<usize> {
    if let Some(quoted) = body.strip_prefix('"') {
        let (name, tail) = quoted.split_once('"')?;
        let (keyword, key) = tail.trim().split_once(char::is_whitespace)?;
        if !keyword.eq_ignore_ascii_case("as") {
            return None;
        }
        return graph.intern(
            id(key.trim())?,
            Some((labels::label(name)?, Shape::Rounded)),
        );
    }
    if !composite {
        if let Some(key) = body.strip_suffix("<<choice>>") {
            let key = id(key.trim())?;
            return graph.intern(key, Some((key.into(), Shape::Decision)));
        }
    }
    graph.intern(id(body)?, None)
}

fn marker(parent: Option<usize>, start: bool) -> String {
    format!(
        "@{}:{}",
        parent.map_or(0, |index| index + 1),
        if start { "start" } else { "end" }
    )
}

fn endpoint(graph: &mut Diagram, raw: &str, parent: Option<usize>, start: bool) -> Option<usize> {
    if raw == "[*]" {
        let text = if start { "●" } else { "◎" };
        graph.intern(&marker(parent, start), Some((text.into(), Shape::Rounded)))
    } else {
        graph.intern(id(raw)?, None)
    }
}

fn note<'a>(body: &str, rows: &mut impl Iterator<Item = &'a str>) -> Option<(String, String)> {
    let (head, line) = body
        .split_once(':')
        .map_or((body, None), |(head, s)| (head, Some(s)));
    let mut words = head.split_whitespace();
    if !matches!(
        words.next()?.to_ascii_lowercase().as_str(),
        "left" | "right"
    ) || !words.next()?.eq_ignore_ascii_case("of")
    {
        return None;
    }
    let name = id(words.next()?)?;
    if words.next().is_some() {
        return None;
    }
    let text = if let Some(s) = line {
        labels::label(s)?
    } else {
        let mut lines = Vec::new();
        loop {
            let row = rows.next()?;
            if row.eq_ignore_ascii_case("end note") {
                break;
            }
            lines.push(labels::label(row)?);
        }
        labels::label(&lines.join(" · "))?
    };
    Some((name.into(), text))
}

#[derive(Default)]
struct Groups {
    opened: Vec<usize>,
    containers: BTreeSet<usize>,
    parents: BTreeMap<usize, usize>,
}

impl Groups {
    fn record(&mut self, node: usize) -> Option<()> {
        if let Some(&parent) = self.opened.last() {
            if self.opened.contains(&node)
                || self
                    .parents
                    .insert(node, parent)
                    .is_some_and(|old| old != parent)
            {
                return None;
            }
        }
        Some(())
    }

    fn finish(self, graph: &mut Diagram) -> Option<()> {
        if !self.opened.is_empty() {
            return None;
        }
        // In a narrow terminal spell out containment on each child instead of
        // drawing a box around an arbitrarily large flow. Never silently
        // substitute a group label for a specific inner start or end.
        let mut titles = Vec::new();
        for (&node, &parent) in &self.parents {
            let mut parts = vec![graph.nodes[node].title()];
            let mut next = Some(parent);
            while let Some(index) = next {
                if parts.len() > self.containers.len() {
                    return None;
                }
                parts.push(graph.nodes[index].title());
                next = self.parents.get(&index).copied();
            }
            parts.reverse();
            titles.push((node, parts.join(" › ")));
        }
        for (index, title) in titles {
            graph.nodes[index].label = Some(title);
        }
        for group in self.containers {
            if !self.parents.values().any(|&p| p == group) {
                return None;
            }
            graph.nodes[group].shape = Shape::Process;
            let start = graph
                .nodes
                .iter()
                .position(|n| n.id == marker(Some(group), true));
            let end = graph
                .nodes
                .iter()
                .position(|n| n.id == marker(Some(group), false));
            for edge in &mut graph.edges {
                if edge.from == group {
                    edge.from = end.unwrap_or(group);
                }
                if edge.to == group {
                    edge.to = start.unwrap_or(group);
                }
            }
        }
        Some(())
    }
}

pub(super) fn parse(graph: &mut Diagram, rows: &[&str]) -> Option<Direction> {
    let mut direction = None;
    let mut notes = Vec::new();
    let mut groups = Groups::default();
    let mut rows = rows.iter().copied();
    // Without any state syntax a tightly joined arrow is ambiguous with
    // flowchart shorthand. Keep those fences as source.
    let mut explicit = false;
    while let Some(row) = rows.next() {
        let (keyword, body) = row.split_once(char::is_whitespace).unwrap_or((row, ""));
        let body = body.trim();
        match keyword.to_ascii_lowercase().as_str() {
            "direction" if direction.is_none() && groups.opened.is_empty() => {
                direction = Some(match body.to_ascii_uppercase().as_str() {
                    "TB" | "TD" => Direction::Down,
                    "BT" => Direction::Up,
                    "LR" => Direction::Right,
                    "RL" => Direction::Left,
                    _ => return None,
                });
            }
            "note" => notes.push(note(body, &mut rows)?),
            "state" => {
                let composite = body.ends_with('{');
                let body = body.strip_suffix('{').unwrap_or(body).trim();
                let node = declaration(graph, body, composite)?;
                groups.record(node)?;
                if composite {
                    if !groups.containers.insert(node) {
                        return None;
                    }
                    groups.opened.push(node);
                }
                explicit = true;
            }
            "}" if body.is_empty() => {
                groups.opened.pop()?;
            }
            _ => {
                let (route, caption) = match row.split_once(':') {
                    Some((route, label)) => (route.trim(), Some(labels::label(label)?)),
                    None => (row, None),
                };
                if let Some((left, right)) = route.split_once("-->") {
                    let parent = groups.opened.last().copied();
                    explicit |= left.ends_with(char::is_whitespace)
                        || right.starts_with(char::is_whitespace)
                        || left.trim() == "[*]"
                        || right.trim() == "[*]"
                        || caption.is_some();
                    let from = endpoint(graph, left.trim(), parent, true)?;
                    let to = endpoint(graph, right.trim(), parent, false)?;
                    groups.record(from)?;
                    groups.record(to)?;
                    graph.link(Edge {
                        from,
                        to,
                        label: caption,
                        stroke: Stroke::Solid,
                        head: Head::Forward,
                    })?;
                } else {
                    let node = graph.intern(id(route)?, Some((caption?, Shape::Rounded)))?;
                    groups.record(node)?;
                    explicit = true;
                }
            }
        }
    }
    if !explicit {
        return None;
    }
    for (key, caption) in notes {
        let node = graph.nodes.iter_mut().find(|n| n.id == key)?;
        node.label = Some(format!("{} — {caption}", node.title()));
    }
    groups.finish(graph)?;
    Some(direction.unwrap_or(Direction::Down))
}
