//! Read-only account labels and model discovery. Only the reviewed profile
//! action issues a save ticket. A model can only be focused in its own picker.
use super::{
    AppState, Effect, Form, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, Overlay, Target, Uuid,
};

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Model {
    pub id: String,
    pub context: u32,
    pub output: u32,
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Discovery {
    pub models: Vec<Model>,
    pub selected: usize,
    pub notice: &'static str,
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) enum Page {
    Profiles { selected: usize, review: bool },
    Models(Discovery),
}

fn navigate(code: KeyCode, index: &mut usize, len: usize) {
    if len == 0 {
        return;
    }
    *index = match code {
        KeyCode::Up => (*index + len - 1) % len,
        KeyCode::Down => (*index + 1) % len,
        KeyCode::Home => 0,
        KeyCode::End => len - 1,
        KeyCode::PageUp => index.saturating_sub(6),
        KeyCode::PageDown => index.saturating_add(6).min(len - 1),
        _ => return,
    };
}

impl Form {
    pub(in crate::tui) fn reviewed_profile(&self) -> Option<&str> {
        let Page::Profiles {
            selected: index,
            review: true,
        } = self.page.as_ref()?
        else {
            return None;
        };
        let Target::Providers { rows, selected } = &self.target else {
            return None;
        };
        let provider = rows.get(*selected)?;
        let target = provider.profiles.get(*index)?;
        (self.visible
            && !self.entering_value
            && provider.stored
            && !provider.env_only
            && !provider.environment
            && provider.profile != *target)
            .then_some(target)
    }
}

impl AppState {
    pub(super) fn connection_key(&mut self, key: KeyEvent) -> Option<Vec<Effect>> {
        let Overlay::Credentials(form) = &mut self.overlay else {
            return None;
        };
        let Target::Providers { rows, selected } = &form.target else {
            return None;
        };
        if form.entering_value || form.ticket.is_some() {
            return None;
        }
        let provider = rows.get(*selected)?;
        if provider.env_only {
            return None;
        }
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        let letter = press && (plain || key.modifiers == KeyModifiers::SHIFT);
        if form.page.is_none() {
            if letter && matches!(key.code, KeyCode::Char('p' | 'P')) && form.visible {
                form.page = Some(Page::Profiles {
                    selected: 0,
                    review: false,
                });
                form.visible = false;
                return Some(vec![]);
            }
            return None;
        }
        if plain && press && key.code == KeyCode::Enter && form.reviewed_profile().is_some() {
            let ticket = Uuid::new_v4();
            form.ticket = Some(ticket);
            return Some(vec![Effect::SaveCredentials(ticket)]);
        }
        match form.page.as_mut()? {
            Page::Profiles { selected, review } => {
                if key.code == KeyCode::Esc {
                    if *review {
                        *review = false;
                    } else {
                        form.page = None;
                    }
                    self.suppress_repeat = true;
                    form.visible = false;
                } else if plain && !*review {
                    if key.code == KeyCode::Enter {
                        if press
                            && form.visible
                            && provider.stored
                            && !provider.environment
                            && provider
                                .profiles
                                .get(*selected)
                                .is_some_and(|name| name != &provider.profile)
                        {
                            *review = true;
                            form.visible = false;
                        }
                    } else {
                        let before = *selected;
                        navigate(key.code, selected, provider.profiles.len());
                        if before != *selected {
                            form.visible = false;
                        }
                    }
                }
            }
            Page::Models(menu) => {
                if key.code == KeyCode::Esc {
                    return None;
                }
                if letter && matches!(key.code, KeyCode::Char('m' | 'M')) && form.visible {
                    let model = menu.models.get(menu.selected)?;
                    let id = model.id.clone();
                    let provider = provider.id.clone();
                    self.close_overlay();
                    self.suppress_repeat = true;
                    self.open_models();
                    if matches!(self.overlay, Overlay::Model { .. }) {
                        self.edit_model_query(Some(&id));
                        let selected = self.model_picker_entries().iter().position(|row| {
                            row.model()
                                .is_some_and(|model| model.provider == provider && model.id == id)
                        });
                        if let Some(selected) = selected {
                            self.overlay = Overlay::Model { selected };
                        } else {
                            self.close_overlay();
                        }
                    }
                } else if plain {
                    let before = menu.selected;
                    navigate(key.code, &mut menu.selected, menu.models.len());
                    if menu.selected != before {
                        form.visible = false;
                    }
                }
            }
        }
        Some(vec![])
    }
}
