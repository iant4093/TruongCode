//! Only form metadata and a bounded mask reach the terminal buffer.
use opencode_integrations::env_secrets::EnvSecretScope;
use ratatui::{
    style::{Modifier, Style},
    text::Line,
    widgets::{Clear, Paragraph},
};

use crate::tui::credentials::{Form, Target};

use super::{centered_rect, modal_block, render_text_block, truncate_display, Frame, Rect, Theme};

fn content(area: Rect, form: &Form, theme: &Theme) -> Vec<Line<'static>> {
    let width = usize::from(area.width.saturating_sub(4).clamp(1, 78));
    let accent = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    let normal = Style::new().fg(theme.text);
    let quiet = theme.muted_style();
    let mut lines = Vec::new();
    let mut add = |text: &str, style| lines.extend(render_text_block(text, width, style, &[]));
    match &form.target {
        Target::Providers { rows, selected } if !form.entering_value => {
            add(
                "Select an API key destination. No test request is made.",
                quiet,
            );
            let count = usize::from(area.height.saturating_sub(9)).clamp(1, 8);
            let start = selected
                .saturating_sub(count / 2)
                .min(rows.len().saturating_sub(count));
            for (i, row) in rows.iter().enumerate().skip(start).take(count) {
                let current = i == *selected;
                let status = if row.environment {
                    "environment"
                } else if row.stored {
                    "saved"
                } else {
                    "no stored key"
                };
                let label = format!("{} {} · {status}", if current { "›" } else { " " }, row.id);
                add(
                    &truncate_display(&label, width),
                    if current { accent } else { normal },
                );
            }
            add("↑ ↓ Select    Enter Continue    Esc Cancel", quiet);
            return lines;
        }
        Target::Providers { rows, selected } => {
            let Some(row) = rows.get(*selected) else {
                return vec![];
            };
            add(
                &format!("Provider {} · Profile {}", row.id, row.profile),
                accent,
            );
            add(&row.origin, quiet);
            add(
                if row.stored {
                    "Replaces this profile’s key in local auth.toml for all projects."
                } else {
                    "Saves a key in local auth.toml for all projects."
                },
                normal,
            );
            if row.environment {
                add(
                    "An environment key takes precedence over this key.",
                    Style::new().fg(theme.warning),
                );
            } else {
                add(
                    "Use /reload to apply the key to the current provider.",
                    quiet,
                );
            }
        }
        Target::Secret {
            name,
            scope,
            existing,
        } => {
            let project = *scope == EnvSecretScope::Project;
            add(
                if project {
                    "Scope · This project"
                } else {
                    "Scope · All projects"
                },
                accent,
            );
            if project {
                add(
                    &form
                        .workspace
                        .display()
                        .to_string()
                        .escape_debug()
                        .to_string(),
                    normal,
                );
            }
            add(
                "Future shell commands can read this value. Project secrets take precedence.",
                quiet,
            );
            if !form.entering_value {
                add(
                    "Name · A–Z, digits or underscores. Start with a letter.",
                    normal,
                );
                add(&format!("› {name}▏"), accent);
            } else {
                let action = if existing
                    .iter()
                    .any(|row| row.name == *name && row.scope == *scope)
                {
                    "Replace"
                } else {
                    "Save"
                };
                add(&format!("{action} {name}"), accent);
            }
            add("Tab Change scope", quiet);
        }
    }
    if form.entering_value {
        let mask = form.mask();
        if mask.is_empty() {
            add("› Type or paste a masked value", quiet);
        } else {
            add(&format!("› {mask}▏"), accent);
        }
    }
    if let Some(error) = form.error {
        add(error, Style::new().fg(theme.warning));
    }
    add(
        if form.entering_value {
            "Enter Save locally    Esc Cancel"
        } else {
            "Enter Continue    Esc Cancel"
        },
        quiet,
    );
    lines
}

pub(super) fn fits(area: Rect, form: &Form) -> bool {
    let lines = content(area, form, &Theme::default());
    area.width >= 32 && !lines.is_empty() && lines.len() + 4 <= usize::from(area.height)
}

pub(super) fn draw(frame: &mut Frame, area: Rect, form: &Form, theme: &Theme) {
    let title = match &form.target {
        Target::Providers { .. } => "Connect a provider",
        Target::Secret { .. } => "Save a shell secret",
    };
    let lines = if fits(area, form) {
        content(area, form, theme)
    } else {
        vec![Line::raw("Enlarge window · Esc Cancel")]
    };
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(80),
        (lines.len() as u16 + 2).min(area.height),
    );
    let block = modal_block(title.to_owned(), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(lines), inner);
}
