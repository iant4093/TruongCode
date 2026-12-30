//! The empty chat fits the transcript viewport. Keep the heading visible
//! even when following the bottom after a resize or opening a picker.

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

use super::{preview_label, workspace_label, AppState, Overlay, Theme};
use crate::cli::{BIN_NAME, CLI_VERSION};

pub(super) fn lines(
    state: &AppState,
    theme: &Theme,
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    let narrow = width < 44;
    let pad = if narrow { " " } else { "  " };
    let accent = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    let strong = Style::new().fg(theme.text).add_modifier(Modifier::BOLD);
    let title = |s: &str, style| Line::from(Span::styled(format!("{pad}{s}"), style));
    // A zero height is used by the unpaged transcript projection.
    let room = if height == 0 { usize::MAX } else { height };
    let mut rows = Vec::new();
    if narrow && width >= 7 && room >= 2 {
        rows.push(title("Truong", strong));
        rows.push(title("Code", accent));
    } else if width >= pad.len() + 10 {
        rows.push(Line::from(vec![
            Span::styled(format!("{pad}Truong"), strong),
            Span::styled("Code", accent),
        ]));
    } else {
        rows.push(Line::from(Span::styled("◆", accent)));
    }
    let mut extra = room - rows.len();
    if extra == 0 {
        return rows;
    }
    if !narrow && extra >= 6 {
        rows.push(title("local coding workbench", theme.muted_style()));
        extra -= 1;
    }
    let version = format!("{BIN_NAME} {}", workspace_label(CLI_VERSION));
    let version = state
        .mcp_overview
        .as_ref()
        .filter(|summary| summary.workspace == state.workspace_root && summary.connected > 0)
        .map(|summary| format!("{} MCP connected · /mcps · {version}", summary.connected))
        .filter(|label| Span::raw(label).width() + pad.len() <= width)
        .unwrap_or(version);
    let footer = !narrow && extra >= 3 && Span::raw(&version).width() + pad.len() <= width;
    extra -= usize::from(footer);
    let spacer = extra >= 7;
    if spacer {
        rows.push(Line::default());
        extra -= 1;
    }

    let intro = if width >= pad.len() + 38 {
        "Start with a prompt, or try a command"
    } else {
        "Start with a prompt"
    };
    let intro_fits = width >= pad.len() + intro.len();
    extra -= usize::from(intro_fits);
    if extra >= 3 && width >= 20 {
        let conceal = matches!(state.overlay, Overlay::Mcp(_) | Overlay::McpPrompt(_))
            || (state.file_menu.directory && matches!(state.overlay, Overlay::Files { .. }));
        let project = if conceal {
            "workspace root".to_owned()
        } else {
            state.workspace_root.display().to_string()
        };
        let model = if state.model_id.is_empty() {
            "—"
        } else {
            state.agent_labels.detail(&state.model_id)
        };
        let mode = state.mode.as_str().to_uppercase();
        for (name, value, style) in [
            ("workspace", project.as_str(), Style::new().fg(theme.text)),
            ("model", model, Style::new().fg(theme.accent_soft)),
            ("mode", mode.as_str(), accent),
        ] {
            let label = format!("{pad}{name:<9}  ");
            rows.push(Line::from(vec![
                Span::styled(label.clone(), theme.muted_style()),
                Span::styled(
                    preview_label(&workspace_label(value), width - label.len()),
                    style,
                ),
            ]));
        }
        extra -= 3;
        if extra >= 2 {
            rows.push(Line::default());
            extra -= 1;
        }
    }
    if intro_fits {
        rows.push(title(intro, strong));
    }
    for (command, detail) in [
        ("/plan", "switch to read-only PLAN mode"),
        ("/model", "choose a model"),
        ("/sessions", "find and manage saved chats"),
        ("/view", "adjust transcript display"),
        ("@file", "insert a path or line range"),
        ("?", "show the full keymap"),
    ] {
        if extra == 0 {
            break;
        }
        let label = format!("{pad}  {command:<9}  ");
        let line = Line::from(vec![
            Span::styled(label, accent),
            Span::styled(detail, theme.muted_style()),
        ]);
        if line.width() <= width {
            rows.push(line);
            extra -= 1;
        }
    }
    if footer {
        if extra > 0 {
            rows.push(Line::default());
        }
        rows.push(title(&version, theme.muted_style()));
    }
    rows
}
