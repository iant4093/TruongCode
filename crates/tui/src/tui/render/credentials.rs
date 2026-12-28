//! Only form metadata and a bounded mask reach the terminal buffer.
use opencode_integrations::env_secrets::EnvSecretScope;
use ratatui::{
    style::{Modifier, Style},
    text::Line,
    widgets::{Clear, Paragraph},
};

use crate::tui::credentials::{Form, Page, Target};

use super::{centered_rect, modal_block, render_text_block, truncate_display, Frame, Rect, Theme};

pub(in crate::tui) struct Startup<'a> {
    pub model: &'a str,
    pub switch_model: bool,
    pub review_model: bool,
    pub automatic: bool,
    pub prompt: bool,
    pub default: Option<(&'a std::path::Path, bool)>,
}

fn content(
    area: Rect,
    form: &Form,
    theme: &Theme,
    startup: Option<&Startup<'_>>,
) -> Vec<Line<'static>> {
    let width = usize::from(area.width.saturating_sub(4).clamp(1, 78));
    let accent = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    let normal = Style::new().fg(theme.text);
    let quiet = theme.muted_style();
    let mut lines = Vec::new();
    let mut add = |text: &str, style| lines.extend(render_text_block(text, width, style, &[]));
    if let Some(launch) = startup {
        if launch.review_model {
            add(
                "Requested model unavailable. Choose a model for this chat.",
                Style::new().fg(theme.warning),
            );
        }
        add(
            &format!(
                "Workspace · {}",
                opencode_core::normalize_path(&form.workspace).escape_debug()
            ),
            quiet,
        );
        add(&format!("Model · {}", launch.model), accent);
        if let Some((path, enabled)) = launch.default {
            if enabled {
                add(
                    &format!(
                        "Save global default · {}",
                        opencode_core::normalize_path(&crate::runtime::strip_verbatim_prefix(
                            path.to_owned()
                        ))
                        .escape_debug()
                    ),
                    normal,
                );
                if !form.entering_value {
                    add("Tab Use for this chat only", quiet);
                }
            } else if !form.entering_value {
                add("This chat only    Tab Remember as global default", quiet);
            }
        }
        if launch.prompt {
            add(
                "Your startup prompt will be submitted after setup.",
                Style::new().fg(theme.warning),
            );
        }
        if launch.automatic {
            add(
                "Automatic approval is enabled for this launch.",
                Style::new().fg(theme.warning),
            );
        }
    }
    if let (Some(page), Target::Providers { rows, selected }) = (&form.page, &form.target) {
        let Some(provider) = rows.get(*selected) else {
            return vec![];
        };
        add(
            &format!("Provider · {} · {}", provider.id, provider.origin),
            accent,
        );
        let count = usize::from(area.height.saturating_sub(13)).clamp(1, 8);
        match page {
            Page::Profiles {
                selected,
                review: true,
            } => {
                let Some(name) = provider.profiles.get(*selected) else {
                    return vec![];
                };
                add(&format!("Current · {}", provider.profile), normal);
                add(&format!("Switch to · {name}"), accent);
                add("Changes this provider’s saved account in global auth.toml for all projects. No key is replaced.", normal);
                add(
                    "The running provider keeps its current key until /reload.",
                    quiet,
                );
                add("Enter Switch profile    Esc Back", accent);
            }
            Page::Profiles {
                selected,
                review: false,
            } => {
                if provider.environment {
                    add(
                        "An environment key takes precedence. Profile switching is unavailable.",
                        Style::new().fg(theme.warning),
                    );
                }
                if !provider.stored {
                    add(
                        "No key is stored. Press Esc to return and Enter to add a key.",
                        quiet,
                    );
                } else {
                    add(
                        &format!("Active saved profile · {}", provider.profile),
                        normal,
                    );
                    let start = selected
                        .saturating_sub(count / 2)
                        .min(provider.profiles.len().saturating_sub(count));
                    for (index, name) in
                        provider.profiles.iter().enumerate().skip(start).take(count)
                    {
                        let marker = if index == *selected { "›" } else { " " };
                        let active = if name == &provider.profile {
                            " · active"
                        } else {
                            ""
                        };
                        add(
                            &truncate_display(&format!("{marker} {name}{active}"), width),
                            if index == *selected { accent } else { normal },
                        );
                    }
                }
                if !provider.environment && provider.stored && provider.profiles.len() > 1 {
                    add("↑ ↓ Choose    Enter Review switch    Esc Back", quiet);
                } else {
                    add("Esc Back", quiet);
                }
            }
            Page::Models(menu) => {
                add(menu.notice, normal);
                add("Your chat and model are unchanged.", quiet);
                let start = menu
                    .selected
                    .saturating_sub(count / 2)
                    .min(menu.models.len().saturating_sub(count));
                for (index, model) in menu.models.iter().enumerate().skip(start).take(count) {
                    let current = index == menu.selected;
                    let marker = if current { "›" } else { " " };
                    add(
                        &truncate_display(&format!("{marker} {}", model.id), width),
                        if current { accent } else { normal },
                    );
                }
                if let Some(model) = menu.models.get(menu.selected) {
                    add(
                        &format!(
                            "{} · {} context · {} output",
                            model.id, model.context, model.output
                        ),
                        quiet,
                    );
                }
                add(
                    if form.return_to_models.is_some() {
                        "↑ ↓ Browse    M Open in model picker    Esc Previous models"
                    } else {
                        "↑ ↓ Browse    M Open in model picker    Esc Done"
                    },
                    accent,
                );
            }
        }
        return lines;
    }
    match &form.target {
        Target::Providers { rows, selected } if !form.entering_value => {
            let count = if startup.is_some() {
                let Some(row) = rows.get(*selected) else {
                    return vec![];
                };
                add(&format!("Provider · {} · {}", row.id, row.origin), normal);
                if row.env_only && !row.environment {
                    add(
                        "Set the environment key and restart, or choose another provider.",
                        quiet,
                    );
                } else if row.stored || row.environment {
                    add("A key is configured. No new key is needed.", quiet);
                } else {
                    add(
                        "This model needs an API key. No test request is made.",
                        quiet,
                    );
                }
                usize::from(area.height.saturating_sub(16)).clamp(1, 6)
            } else {
                add(
                    "Select an API key destination. No test request is made.",
                    quiet,
                );
                usize::from(area.height.saturating_sub(9)).clamp(1, 8)
            };
            let start = selected
                .saturating_sub(count / 2)
                .min(rows.len().saturating_sub(count));
            for (i, row) in rows.iter().enumerate().skip(start).take(count) {
                let current = i == *selected;
                let status = if row.env_only {
                    if row.environment {
                        "env only · ready"
                    } else {
                        "env only · missing"
                    }
                } else if row.environment {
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
            let env_only = rows.get(*selected).is_some_and(|row| row.env_only);
            if let Some(launch) = startup {
                if rows.len() > 1 || launch.switch_model {
                    let providers = if rows.len() > 1 {
                        "↑ ↓ Provider"
                    } else {
                        ""
                    };
                    let models = if launch.switch_model {
                        "← → Model"
                    } else {
                        ""
                    };
                    add(format!("{providers}    {models}").trim(), quiet);
                }
                let configured = rows
                    .get(*selected)
                    .is_some_and(|row| row.stored || row.environment);
                add(
                    if configured {
                        if matches!(launch.default, Some((_, true))) {
                            "Enter Save and start    Esc Cancel"
                        } else {
                            "Enter Start chat    Esc Cancel"
                        }
                    } else if env_only {
                        "Environment only    Esc Cancel"
                    } else {
                        "Enter Continue    Esc Cancel"
                    },
                    quiet,
                );
            } else if env_only {
                add("Environment only. Saved profiles are unused.", quiet);
                add(
                    if form.return_to_models.is_some() {
                        "↑ ↓ Select    Esc Models"
                    } else {
                        "↑ ↓ Select    Esc Cancel"
                    },
                    quiet,
                );
            } else {
                add(
                    if form.return_to_models.is_some() {
                        "↑ ↓ Select    Enter Add or replace key    P Profiles    Esc Models"
                    } else {
                        "↑ ↓ Select    Enter Add or replace key    P Profiles    Esc Cancel"
                    },
                    quiet,
                );
            }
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
            } else if startup.is_none() {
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
        if startup.is_some() {
            "Enter Save and start    Esc Cancel"
        } else if form.return_to_models.is_some() && form.entering_value {
            "Enter Save locally    Esc Discard and return to models"
        } else if form.entering_value {
            "Enter Save locally    Esc Cancel"
        } else {
            "Enter Continue    Esc Cancel"
        },
        quiet,
    );
    lines
}

fn visible(area: Rect, lines: &[Line<'_>]) -> bool {
    area.width >= 32 && !lines.is_empty() && lines.len() + 4 <= usize::from(area.height)
}

pub(super) fn fits(area: Rect, form: &Form) -> bool {
    visible(area, &content(area, form, &Theme::default(), None))
}

pub(in crate::tui) fn draw_startup(frame: &mut Frame, form: &mut Form, startup: Startup<'_>) {
    let theme = Theme::default();
    let area = frame.area();
    let lines = content(area, form, &theme, Some(&startup));
    form.visible = visible(area, &lines);
    let title = if startup.review_model {
        "Choose a model"
    } else {
        "Set up TruongCode"
    };
    draw_dialog(frame, area, title, lines, &theme);
}

pub(super) fn draw(frame: &mut Frame, area: Rect, form: &Form, theme: &Theme) {
    let title = match (&form.target, &form.page) {
        (_, Some(Page::Profiles { review: true, .. })) => "Switch saved profile?",
        (_, Some(Page::Profiles { .. })) => "Saved profiles",
        (_, Some(Page::Models(_))) => "Available models",
        (Target::Providers { .. }, _) => "Connect a provider",
        (Target::Secret { .. }, _) => "Save a shell secret",
    };
    draw_dialog(frame, area, title, content(area, form, theme, None), theme);
}

fn draw_dialog(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    mut lines: Vec<Line<'static>>,
    theme: &Theme,
) {
    if !visible(area, &lines) {
        lines = vec![Line::raw("Enlarge window · Esc Cancel")];
    }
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
