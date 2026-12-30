use super::{labels, Activity, Diagram, Edge, Head, Sequence, Shape, Step, Stroke, MAX_NODES};

const MAX_DEPTH: usize = 12;

struct Block {
    kind: &'static str,
    start: usize,
    entry: Activity,
    exit: Option<Activity>,
    default_branch: bool,
}

struct Parser<'a> {
    graph: &'a mut Diagram,
    steps: Vec<Step>,
    blocks: Vec<Block>,
    group: Option<(String, Vec<usize>)>,
    numbers: Option<(u64, u64)>,
    active: Activity,
}

pub(super) fn parse(graph: &mut Diagram, rows: &[&str]) -> Option<Sequence> {
    let mut parser = Parser {
        graph,
        steps: Vec::new(),
        blocks: Vec::new(),
        group: None,
        numbers: None,
        active: [0; MAX_NODES],
    };
    for &row in rows {
        parser.statement(row)?;
    }
    if !parser.blocks.is_empty() || parser.group.is_some() || parser.active != [0; MAX_NODES] {
        return None;
    }
    Some(Sequence {
        steps: parser.steps,
    })
}

fn word(row: &str) -> (&str, &str) {
    row.split_once(char::is_whitespace)
        .map_or((row, ""), |(name, rest)| (name, rest.trim_start()))
}

fn identifier(raw: &str) -> Option<&str> {
    let mut rest = raw.trim();
    let id = labels::identifier(&mut rest)?;
    rest.is_empty().then_some(id)
}

fn numbering(raw: &str) -> Option<(u64, u64)> {
    let mut values = raw.split_whitespace();
    let mut next = || match values.next() {
        Some(value) if value.bytes().all(|b| b.is_ascii_digit()) => value.parse::<u64>().ok(),
        Some(_) => None,
        None => Some(1),
    };
    let start = next()?;
    let increment = next()?;
    (increment != 0 && values.next().is_none()).then_some((start, increment))
}

impl Parser<'_> {
    fn statement(&mut self, row: &str) -> Option<()> {
        let (kind, rest) = word(row);
        // A participant can itself be called Note, Loop or Box.
        if self.group.is_none() && rest.starts_with(['-', '<']) && row.contains(':') {
            return self.message(row);
        }
        let kind = kind.to_ascii_lowercase();
        match kind.as_str() {
            "participant" | "actor" => return self.participant(rest, kind == "actor"),
            "end" if rest.is_empty() => return self.close(),
            _ if self.group.is_some() => return None,
            "box" => {
                if !self.blocks.is_empty() || !self.graph.edges.is_empty() {
                    return None;
                }
                let mut title = "box".to_owned();
                if !rest.is_empty() {
                    title.push(' ');
                    title.push_str(&labels::label(rest)?);
                }
                self.group = Some((title, Vec::new()));
            }
            "autonumber" => {
                if self.numbers.is_some() || !self.graph.edges.is_empty() {
                    return None;
                }
                self.numbers = Some(numbering(rest)?);
            }
            "note" => return self.note(rest),
            "activate" | "deactivate" => {
                let who = self.graph.intern(identifier(rest)?, None)?;
                self.activation(who, kind == "activate")?;
            }
            "alt" => return self.open("alt", rest),
            "opt" => return self.open("opt", rest),
            "loop" => return self.open("loop", rest),
            "else" => return self.alternative(rest),
            _ => return self.message(row),
        }
        Some(())
    }

    fn participant(&mut self, mut rest: &str, actor: bool) -> Option<()> {
        let name = labels::identifier(&mut rest)?;
        let title = if rest.is_empty() {
            name.to_owned()
        } else {
            let (keyword, label) = word(rest);
            if !keyword.eq_ignore_ascii_case("as") {
                return None;
            }
            labels::label(label)?
        };
        let shape = if actor { Shape::Actor } else { Shape::Box };
        let id = self.graph.intern(name, Some((title, shape)))?;
        if let Some((_, members)) = &mut self.group {
            if members.contains(&id)
                || self
                    .steps
                    .iter()
                    .any(|s| matches!(s, Step::Group { members, .. } if members.contains(&id)))
            {
                return None;
            }
            members.push(id);
        }
        Some(())
    }

    fn open(&mut self, kind: &'static str, raw: &str) -> Option<()> {
        let depth = self.blocks.len();
        if depth == MAX_DEPTH {
            return None;
        }
        self.steps.push(Step::Fragment {
            depth,
            marker: '╭',
            label: format!("{kind} {}", labels::label(raw)?),
        });
        self.blocks.push(Block {
            kind,
            start: self.steps.len(),
            entry: self.active,
            exit: None,
            default_branch: false,
        });
        Some(())
    }

    // Each alternative starts with the same lifelines. A branch that leaves
    // different activations open cannot safely share a continuation.
    fn alternative(&mut self, raw: &str) -> Option<()> {
        let depth = self.blocks.len().checked_sub(1)?;
        let block = self.blocks.last_mut()?;
        if block.kind != "alt"
            || block.default_branch
            || block.start == self.steps.len()
            || *block.exit.get_or_insert(self.active) != self.active
        {
            return None;
        }
        self.active = block.entry;
        let label = if raw.is_empty() {
            block.default_branch = true;
            "else".to_owned()
        } else {
            format!("else {}", labels::label(raw)?)
        };
        self.steps.push(Step::Fragment {
            depth,
            marker: '├',
            label,
        });
        block.start = self.steps.len();
        Some(())
    }

    fn close(&mut self) -> Option<()> {
        if let Some((label, members)) = self.group.take() {
            if members.is_empty() {
                return None;
            }
            self.steps.push(Step::Group { label, members });
        } else {
            let block = self.blocks.pop()?;
            if block.start == self.steps.len() || self.active != block.exit.unwrap_or(block.entry) {
                return None;
            }
            self.steps.push(Step::Fragment {
                depth: self.blocks.len(),
                marker: '╰',
                label: format!("end {}", block.kind),
            });
        }
        Some(())
    }

    fn note(&mut self, raw: &str) -> Option<()> {
        let (location, label) = raw.split_once(':')?;
        let (side, rest) = word(location);
        let (position, targets) = if side.eq_ignore_ascii_case("over") {
            ("over", rest)
        } else {
            let (of, targets) = word(rest);
            if !of.eq_ignore_ascii_case("of") {
                return None;
            }
            let position = match side.to_ascii_lowercase().as_str() {
                "left" => "left of",
                "right" => "right of",
                _ => return None,
            };
            (position, targets)
        };
        let mut over = Vec::new();
        for target in targets.split(',') {
            if over.len() == 2 || (!over.is_empty() && position != "over") {
                return None;
            }
            let id = self.graph.intern(identifier(target)?, None)?;
            if over.contains(&id) {
                return None;
            }
            over.push(id);
        }
        self.steps.push(Step::Note {
            position,
            over,
            label: labels::label(label)?,
        });
        Some(())
    }

    fn activation(&mut self, participant: usize, start: bool) -> Option<()> {
        let level = &mut self.active[participant];
        *level = if start {
            level.checked_add(1)?
        } else {
            level.checked_sub(1)?
        };
        self.steps.push(Step::Activation { participant, start });
        Some(())
    }

    fn message(&mut self, row: &str) -> Option<()> {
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
        let from = self.graph.intern(identifier(left)?, None)?;
        let target = right.trim();
        let mark = target.starts_with(['+', '-']);
        let to = self
            .graph
            .intern(identifier(if mark { &target[1..] } else { target })?, None)?;
        let caption = labels::label(caption)?;
        let edge = self.graph.edges.len();
        let label = if let Some((start, increment)) = self.numbers {
            let n = start.checked_add(increment.checked_mul(edge as u64)?)?;
            format!("{n}. {caption}")
        } else {
            caption
        };
        self.graph.link(Edge {
            from,
            to,
            label: Some(label),
            stroke,
            head,
        })?;
        self.steps.push(Step::Message {
            edge,
            active: self.active,
        });
        if mark {
            let start = target.starts_with('+');
            self.activation(if start { to } else { from }, start)?;
        }
        Some(())
    }
}
