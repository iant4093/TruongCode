//! A visible choice binds a single model, reasoning level and primary.
//! Leaving the detail view never changes the parent filter or composer.
use super::{
    AppState, Effect, KeyCode, KeyEvent, KeyEventKind, ModelMenu, ModelSpec, Overlay, Uuid,
};
use crate::tui::tabs::Identity;
use opencode_core::{AgentMode, ReasoningEffort};
use ratatui::layout::Size;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct PickerOwner {
    owner: Identity,
    agent: Option<String>,
    workspace: PathBuf,
    mode: AgentMode,
    epoch: u64,
    original: String,
    base: String,
    revision: Uuid,
    query: String,
    shortcuts: crate::tui::keymap::Keymap,
}

#[derive(Debug, Clone, PartialEq)]
pub(in crate::tui) struct ModelEffort {
    picker: PickerOwner,
    pub(in crate::tui) model: ModelSpec,
    pub(in crate::tui) choices: Vec<Option<ReasoningEffort>>,
    pub(in crate::tui) selected: usize,
}

impl PickerOwner {
    fn current(&self, state: &AppState) -> bool {
        state.tab_idle()
            && state.worker_parent.is_none()
            && !state.selection.active()
            && !state.directory_blurred
            && state.session_id == Some(self.owner.id)
            && state.active_agent == self.agent
            && state.workspace_root == self.workspace
            && state.mode == self.mode
            && state.transcript_epoch == self.epoch
            && state.model_id == self.base
            && state.model_menu.stored_model == self.original
            && state.model_menu.revision == self.revision
            && state.model_menu.query == self.query
            && state.keymap == self.shortcuts
            && !state.followups.running(self.owner.id)
            && state
                .tabs
                .open
                .iter()
                .any(|tab| tab.identity() == self.owner)
    }
}

impl ModelEffort {
    pub(in crate::tui) fn owner_current(&self, state: &AppState) -> bool {
        self.picker.current(state)
            && state
                .catalog_models
                .iter()
                .filter(|row| row.id == self.model.id)
                .eq([&self.model])
    }
    pub(in crate::tui) fn current(&self, state: &AppState) -> bool {
        self.owner_current(state) && state.selected_model() == Some(&self.model)
    }
}

impl ModelMenu {
    pub(in crate::tui) fn interrupt_effort(&mut self) {
        if let Some(menu) = &mut self.gateway {
            if menu.page != super::gateway::Page::Fetching {
                menu.ticket = None;
            }
        }
        self.named = None;
        self.pointer.interrupt();
        self.screen = None;
        self.visible = false;
    }

    pub(in crate::tui) fn check_screen(&mut self, size: Size) {
        if self.screen.is_some_and(|drawn| drawn != size) {
            self.interrupt_effort();
        }
    }

    pub(in crate::tui) fn take_effort(&mut self, ticket: Uuid) -> Option<Box<ModelEffort>> {
        let (id, choice) = self.reviewed.take()?;
        (id == ticket).then_some(choice)
    }
}

impl AppState {
    pub(in crate::tui) fn awaiting_model_effort(&self) -> bool {
        if self.model_menu.gateway.is_some() {
            return self.model_menu.screen.is_none();
        }
        self.model_menu.pointer.waiting()
            || self.model_menu.revealing
            || (self.model_menu.effort.is_some()
                || self.model_menu.requested_effort().is_some()
                || self.selected_group().is_some())
                && self.model_menu.screen.is_none()
    }

    // Only an interactive paint of the whole route and level can offer
    // one-step application. Merely filtering, or rendering a snapshot,
    // leaves Enter inert.
    pub(in crate::tui) fn paint_model_effort(&mut self, size: Size, visible: bool, named: bool) {
        if self.model_menu.gateway.is_some() {
            self.model_menu.visible = visible;
            self.model_menu.screen = visible.then_some(size);
            return;
        }
        if visible {
            self.model_menu.more = self.expansion_offer();
            self.model_menu.revealing = false;
        }
        self.model_menu.visible = visible;
        self.model_menu.screen = visible.then_some(size);
        self.model_menu.named = if visible && named && self.model_menu.effort.is_none() {
            self.effort_offer().map(Box::new)
        } else {
            None
        };
    }

    fn effort_offer(&self) -> Option<ModelEffort> {
        self.model_pick().filter(|choice| choice.choices.len() > 1)
    }

    pub(super) fn picker_owner(&self) -> Option<PickerOwner> {
        let tab = self
            .tabs
            .open
            .iter()
            .find(|t| Some(t.id) == self.session_id && t.parent.is_none())?;
        let picker = PickerOwner {
            owner: tab.identity(),
            agent: self.active_agent.clone(),
            workspace: self.workspace_root.clone(),
            mode: self.mode,
            epoch: self.transcript_epoch,
            original: self.model_menu.stored_model.clone(),
            base: self.model_id.clone(),
            revision: self.model_menu.revision,
            query: self.model_menu.query.clone(),
            shortcuts: self.keymap.clone(),
        };
        picker.current(self).then_some(picker)
    }

    pub(in crate::tui) fn model_pick(&self) -> Option<ModelEffort> {
        let model = self.selected_model()?;
        let efforts = model.reasoning_efforts();
        let choices = std::iter::once(None)
            .chain(efforts.into_iter().map(Some))
            .collect::<Vec<_>>();
        let selected = if let Some(level) = self.model_menu.requested_effort() {
            choices.iter().position(|&c| c == Some(level))?
        } else if model.id == self.displayed_model() {
            choices
                .iter()
                .position(|&c| c == self.model_menu.current_effort)
                .unwrap_or_default()
        } else {
            0
        };
        let offer = ModelEffort {
            picker: self.picker_owner()?,
            model: model.clone(),
            choices,
            selected,
        };
        offer.owner_current(self).then_some(offer)
    }

    pub(super) fn open_model_efforts(&mut self) {
        self.suppress_repeat = true;
        if !self.model_menu.visible || self.model_menu.screen.is_none() {
            return;
        }
        if let Some(offer) = self.effort_offer() {
            self.model_menu.pointer = Default::default();
            self.model_menu.interrupt_effort();
            self.model_menu.effort = Some(Box::new(offer));
        } else if self
            .selected_model()
            .is_some_and(|model| model.reasoning_efforts().is_empty())
        {
            self.model_menu.notice = Some("This model has no adjustable reasoning effort.");
        }
    }

    pub(in crate::tui) fn commit_model_choice(&mut self) -> Vec<Effect> {
        if !self.pointer_model_ready() {
            return Vec::new();
        }
        if self.model_menu.effort.is_some() {
            if !self.model_menu.visible || self.model_menu.screen.is_none() {
                return Vec::new();
            }
            let Some(menu) = self.model_menu.effort.take() else {
                return Vec::new();
            };
            if !menu.current(self) {
                self.close_overlay();
                return Vec::new();
            }
            return self.review_model_effort(menu);
        }
        if self.model_menu.more.is_some() || self.selected_group().is_some() {
            self.expand_models();
            return Vec::new();
        }
        let Some(level) = self.model_menu.requested_effort() else {
            return self.accept_overlay_selection();
        };
        let Some(menu) = self.model_menu.named.take() else {
            return Vec::new();
        };
        if !menu.current(self) || menu.choices.get(menu.selected).copied().flatten() != Some(level)
        {
            self.model_menu.interrupt_effort();
            return Vec::new();
        }
        self.review_model_effort(menu)
    }

    fn review_model_effort(&mut self, menu: Box<ModelEffort>) -> Vec<Effect> {
        let ticket = Uuid::new_v4();
        self.model_menu.pointer = Default::default();
        self.model_menu.interrupt_effort();
        self.model_menu.reviewed = Some((ticket, menu));
        self.overlay = Overlay::None;
        vec![Effect::ApplyModelEffort(ticket)]
    }

    pub(super) fn effort_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        self.suppress_repeat = true;
        if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
            return Vec::new();
        }
        if matches!(key.code, KeyCode::Esc | KeyCode::Left) {
            self.model_menu.invalidate();
            return Vec::new();
        }
        if key.code == KeyCode::Enter {
            return self.commit_model_choice();
        }
        self.model_menu.pointer = Default::default();
        let Some(mut menu) = self.model_menu.effort.take() else {
            return Vec::new();
        };
        if !menu.current(self) {
            self.close_overlay();
            return Vec::new();
        }
        let end = menu.choices.len() - 1;
        match key.code {
            KeyCode::Home | KeyCode::PageUp => menu.selected = 0,
            KeyCode::End | KeyCode::PageDown => menu.selected = end,
            KeyCode::Up => menu.selected = menu.selected.checked_sub(1).unwrap_or(end),
            KeyCode::Down => menu.selected = (menu.selected + 1) % menu.choices.len(),
            _ => {}
        }
        self.model_menu.interrupt_effort();
        self.model_menu.effort = Some(menu);
        Vec::new()
    }
}
