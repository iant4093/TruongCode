//! Private transcript footer. Do not split a token count across rows.
use super::{AppState, Line, Theme};
use crate::tui::{display::TurnTokens, usage::turns::Turn};

fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result
}

pub(super) fn append(
    out: &mut Vec<Line<'static>>,
    turn: &Turn,
    state: &AppState,
    width: usize,
    theme: &Theme,
) {
    let ascii = state.ascii_mini();
    let marker = if !turn.partial {
        ""
    } else if ascii {
        ">="
    } else {
        "≥"
    };
    let mut label = format!("Tokens {marker}{}", grouped(turn.total));
    if label.chars().count() > width {
        return;
    }
    let separator = if ascii { " - " } else { " · " };
    let mut add = |suffix: &str| {
        if label.chars().count() + separator.chars().count() + suffix.chars().count() <= width {
            label.push_str(separator);
            label.push_str(suffix);
        }
    };
    let steps = if turn.count == 1 { "step" } else { "steps" };
    add(&format!("{} {steps}", turn.count));
    if let Some(rate) = &turn.rate {
        add(&format!("last step {rate}"));
    }
    if let Some(hit) = turn
        .recent
        .back()
        .filter(|_| !turn.partial)
        .and_then(|sample| sample.hit())
    {
        add(&format!("{hit} cached on last step"));
    }
    if turn.partial {
        add("incomplete");
    }
    out.push(Line::styled(label, theme.muted_style()));
    if state.view.turn_tokens != TurnTokens::Verbose {
        return;
    }
    let dash = if ascii { "-" } else { "—" };
    let skipped = turn.count.saturating_sub(turn.recent.len());
    let mut table = vec![["Step", "Input", "Output", "Cached", "Hit", "Total"].map(str::to_owned)];
    for (i, sample) in turn.recent.iter().enumerate() {
        table.push([
            (skipped + i + 1).to_string(),
            grouped(sample.input),
            grouped(sample.output),
            sample.cached.map_or_else(|| dash.to_owned(), grouped),
            sample.hit().unwrap_or_else(|| dash.to_owned()),
            grouped(sample.input + sample.output),
        ]);
    }
    let mut sizes = [0; 6];
    for row in &table {
        for (size, item) in sizes.iter_mut().zip(row) {
            *size = (*size).max(item.chars().count());
        }
    }
    // Prefer the complete breakdown. Narrow terminals can still show
    // input/output/total without incomplete digits or clipped headings.
    let columns: &[usize] = if sizes.iter().sum::<usize>() + 10 <= width {
        &[0, 1, 2, 3, 4, 5]
    } else if sizes[0] + sizes[1] + sizes[2] + sizes[5] + 6 <= width {
        &[0, 1, 2, 5]
    } else {
        return;
    };
    if skipped != 0 {
        let note = format!("Last {} of {} steps", turn.recent.len(), turn.count);
        if note.len() <= width {
            out.push(Line::styled(note, theme.muted_style()));
        }
    }
    for row in table {
        let line = columns
            .iter()
            .map(|&index| format!("{:>size$}", row[index], size = sizes[index]))
            .collect::<Vec<_>>()
            .join("  ");
        out.push(Line::styled(line, theme.muted_style()));
    }
}
