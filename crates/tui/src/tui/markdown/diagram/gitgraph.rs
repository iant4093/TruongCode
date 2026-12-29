//! A complete, explicit history in authored order. This is only a
//! projection of the message. No generated IDs, checkout or Git access.
use super::{layout::ink, Diagram, Shape, Theme, MAX_NODES};
use ratatui::text::Line;
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
struct Tip<'a> {
    author: &'a str,
    node: usize,
    // Includes this commit. Bounded unions avoid a recursive history walk
    // and reject already-integrated heads, including through older merges.
    history: [bool; MAX_NODES],
}

fn name(value: &str) -> Option<&str> {
    let value = match value.strip_prefix('"') {
        Some(rest) => rest.strip_suffix('"')?,
        None => value,
    };
    // Reserve the separators used in the drawing. No escapes, command
    // fragments, hidden direction changes, empty path segments or dot refs.
    (value.len() <= 64
        && value.split('/').all(|part| {
            part.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                && !part.contains("..")
                && !part.ends_with('.')
                && part
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-'))
        }))
    .then_some(value)
}

pub(super) fn parse(graph: &mut Diagram, rows: &[&str]) -> Option<()> {
    let mut heads = BTreeMap::<&str, Tip<'_>>::new();
    let mut active = "main";
    for row in rows {
        let (command, args) = row.split_once(char::is_whitespace)?;
        let args = args.trim_start();
        let parent = heads.get(active).copied();
        let (attributes, merged) = match command {
            "branch" => {
                let branch = name(args)?;
                if heads.len() == MAX_NODES || heads.insert(branch, parent?).is_some() {
                    return None;
                }
                active = branch;
                continue;
            }
            "checkout" | "switch" => {
                active = name(args)?;
                heads.get(active)?;
                continue;
            }
            "commit" => (args, None),
            "merge" => {
                let (source, rest) = args.split_once(char::is_whitespace)?;
                let source = name(source)?;
                let other = *heads.get(source)?;
                if source == active || source != other.author || parent?.history[other.node] {
                    return None;
                }
                (rest.trim_start(), Some(other))
            }
            _ => return None,
        };
        let id = name(attributes.strip_prefix("id:")?.trim_start())?;
        if graph.nodes.iter().any(|node| node.id == id) {
            return None;
        }

        let mut label = format!("{active}:{id}");
        let mut history = [false; MAX_NODES];
        for (tip, separator) in [(parent, " ← "), (merged, " + ")] {
            if let Some(tip) = tip {
                label.push_str(separator);
                label.push_str(tip.author);
                label.push(':');
                label.push_str(&graph.nodes.get(tip.node)?.id);
                for (seen, inherited) in history.iter_mut().zip(tip.history) {
                    *seen |= inherited;
                }
            }
        }
        let shape = if merged.is_some() {
            Shape::Decision
        } else {
            Shape::Circle
        };
        let node = graph.intern(id, Some((label, shape)))?;
        history[node] = true;
        heads.insert(
            active,
            Tip {
                author: active,
                node,
                history,
            },
        );
    }

    // Do not hide an unrepresented branch behind another branch's tip.
    if heads.iter().any(|(branch, tip)| *branch != tip.author) {
        return None;
    }
    graph
        .nodes
        .get_mut(heads.get(active)?.node)?
        .label
        .as_mut()?
        .push_str(" [HEAD]");
    Some(())
}

pub(super) fn render(graph: &Diagram, theme: &Theme) -> Vec<Line<'static>> {
    graph
        .nodes
        .iter()
        .map(|node| {
            let mark = if node.shape == Shape::Decision {
                ink("◆ ", theme.accent)
            } else {
                ink("● ", theme.secondary)
            };
            Line::from(vec![mark, ink(node.title(), theme.text)])
        })
        .collect()
}
