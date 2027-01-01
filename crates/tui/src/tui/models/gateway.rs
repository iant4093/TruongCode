//! A nested view of the model picker. Neither search terms nor chat
//! contents are part of a request to the public model listing.
use super::{
    efforts::PickerOwner, AppState, Effect, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, Overlay,
    Uuid,
};
use crate::gateway_models::Review;
use crate::tui::keymap::Action;
use opencode_integrations::config::{
    gateway_models::{Candidate, Gateway},
    AuthRevision,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::tui) enum Page {
    Providers,
    Fetching,
    Models,
    Confirm,
}

pub(in crate::tui) struct Menu {
    owner: PickerOwner,
    pub(in crate::tui) provider: Gateway,
    pub(in crate::tui) page: Page,
    pub(in crate::tui) query: String,
    pub(in crate::tui) index: usize,
    pub(in crate::tui) matches: Vec<usize>,
    pub(in crate::tui) notice: Option<&'static str>,
    pub(in crate::tui) review: Option<Review>,
    pub(in crate::tui) ticket: Option<Uuid>,
    pub(in crate::tui) connected: bool,
    pub(in crate::tui) profiles: [Option<AuthRevision>; 2],
    pub(in crate::tui) pending: Option<tokio::task::AbortHandle>,
}

impl std::fmt::Debug for Menu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Menu")
            .field("provider", &self.provider)
            .field("page", &self.page)
            .finish_non_exhaustive()
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        if let Some(job) = self.pending.take() {
            job.abort()
        }
    }
}

impl Menu {
    pub(in crate::tui) fn current(&self, state: &AppState) -> bool {
        matches!(state.overlay, Overlay::Model { .. })
            && state.prompt_available()
            && state.picker_owner().as_ref() == Some(&self.owner)
    }

    pub(in crate::tui) fn clear(&mut self, notice: Option<&'static str>) {
        if let Some(job) = self.pending.take() {
            job.abort()
        }
        self.page = Page::Providers;
        self.notice = notice;
        self.query.clear();
        self.review = None;
        self.profiles = Default::default();
        self.connected = false;
        self.index = 0;
        self.ticket = None;
        self.matches.clear();
    }

    pub(in crate::tui) fn result(&self, at: usize) -> Option<&Candidate> {
        self.review.as_ref()?.models().get(*self.matches.get(at)?)
    }

    pub(in crate::tui) fn filter(&mut self) {
        self.index = 0;
        self.notice = None;
        self.matches.clear();
        let Some(review) = &self.review else { return };
        let text = self.query.trim().to_ascii_lowercase();
        let terms = text.split_ascii_whitespace().collect::<Vec<_>>();
        for (i, row) in review.models().iter().enumerate() {
            let name = row.local_id().to_ascii_lowercase();
            let id = row.model().id.to_ascii_lowercase();
            if terms.iter().all(|w| name.contains(w) || id.contains(w)) {
                self.matches.push(i);
                if name == text || id == text {
                    self.index = self.matches.len() - 1;
                }
            }
        }
    }
}

impl AppState {
    pub(in crate::tui) fn gateway_shortcut(&self) -> Option<KeyCode> {
        // Let configured favorites, navigation and connection shortcuts win.
        (7..=10).map(KeyCode::F).find(|&code| {
            let key = KeyEvent::from(code);
            !self.keymap.model_favorite_shortcut(key)
                && !self.keymap.modal_shortcut(Action::ModelConnect, key)
                && !self.keymap.modal_shortcut(Action::PickerSubmit, key)
                && self.picker_navigation(key) == Some(key)
        })
    }

    pub(super) fn open_gateway_menu(&mut self) {
        self.suppress_repeat = true;
        if !self.model_menu.visible
            || self.model_menu.screen.is_none()
            || self.model_menu.pending.is_some()
            || self.model_input_pending()
            || !self.pointer_model_ready()
        {
            return;
        }
        let provider = match self.selected_model().map(|row| row.provider.as_str()) {
            Some("vercel") => Gateway::Vercel,
            _ => Gateway::OpenRouter,
        };
        self.model_menu.invalidate();
        let Some(owner) = self.picker_owner() else {
            return;
        };
        self.model_menu.gateway = Some(Box::new(Menu {
            owner,
            provider,
            page: Page::Providers,
            query: String::new(),
            index: 0,
            matches: Vec::new(),
            notice: None,
            review: None,
            ticket: None,
            connected: false,
            profiles: Default::default(),
            pending: None,
        }));
    }

    pub(super) fn edit_gateway_query(&mut self, text: Option<&str>) {
        self.model_menu.interrupt_effort();
        let Some(menu) = &mut self.model_menu.gateway else {
            return;
        };
        if menu.page != Page::Models {
            return;
        }
        if let Some(text) = text {
            if text.is_empty()
                || menu.query.len() + text.len() > 200
                || !text.bytes().all(|c| c.is_ascii_graphic() || c == b' ')
            {
                menu.notice = Some("Use one line of up to 200 ASCII characters.");
                return;
            }
            menu.query.push_str(text);
        } else {
            menu.query.pop();
        }
        menu.filter();
    }

    pub(in crate::tui) fn gateway_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let press = key.kind == KeyEventKind::Press;
        let Some(menu) = self.model_menu.gateway.as_ref() else {
            return Vec::new();
        };
        let back = press
            && (plain && key.code == KeyCode::Esc
                || ctrl && matches!(key.code, KeyCode::Char('c' | 'C')));
        let current = menu.current(self);
        if !current || (back && (menu.page == Page::Providers || ctrl)) {
            self.model_menu.invalidate();
            self.model_menu.revealing = true;
            self.suppress_repeat = true;
            return Vec::new();
        }
        let ready = self.model_menu.visible && self.model_menu.screen.is_some();
        let page = menu.page;
        if page == Page::Models {
            if let KeyCode::Char(c) = key.code {
                if plain || key.modifiers == KeyModifiers::SHIFT {
                    self.edit_gateway_query(Some(&c.to_string()));
                    return Vec::new();
                }
            }
            if plain && key.code == KeyCode::Backspace {
                self.edit_gateway_query(None);
                return Vec::new();
            }
        }
        self.model_menu.interrupt_effort();
        let Some(menu) = &mut self.model_menu.gateway else {
            return Vec::new();
        };
        if back {
            if page == Page::Confirm {
                menu.page = Page::Models
            } else {
                menu.clear(None)
            }
            self.suppress_repeat = true;
        } else if page == Page::Models && ctrl && matches!(key.code, KeyCode::Char('u' | 'U')) {
            menu.query.clear();
            menu.filter();
        } else if plain
            && page == Page::Providers
            && matches!(key.code, KeyCode::Down | KeyCode::Up | KeyCode::Tab)
        {
            menu.provider = match menu.provider {
                Gateway::Vercel => Gateway::OpenRouter,
                Gateway::OpenRouter => Gateway::Vercel,
            };
            menu.notice = None;
        } else if plain && page == Page::Models && key.code != KeyCode::Enter {
            let end = menu.matches.len().saturating_sub(1);
            menu.index = match key.code {
                KeyCode::Up => menu.index.saturating_sub(1),
                KeyCode::Down => (menu.index + 1).min(end),
                KeyCode::Home => 0,
                KeyCode::End => end,
                KeyCode::PageUp => menu.index.saturating_sub(8),
                KeyCode::PageDown => (menu.index + 8).min(end),
                _ => menu.index,
            };
        } else if ready && press && plain {
            self.suppress_repeat = true;
            match (page, key.code) {
                (Page::Models, KeyCode::Enter)
                    if menu.notice.is_none() && menu.result(menu.index).is_some() =>
                {
                    menu.page = Page::Confirm;
                }
                (Page::Providers, KeyCode::Enter) | (Page::Confirm, KeyCode::Char('a'))
                    if page == Page::Providers || menu.connected =>
                {
                    let ticket = Uuid::new_v4();
                    menu.ticket = Some(ticket);
                    return vec![Effect::GatewayModels(ticket)];
                }
                _ => {}
            }
        }
        Vec::new()
    }
}
