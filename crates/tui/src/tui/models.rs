//! The model picker orders favorites before workspace recents. Selection,
//! rendering, filtering and favorite actions all use exactly the same rows.
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::{model::ModelSpec, PdfInput, ReasoningEffort, RecordingInput};
use uuid::Uuid;

use super::state::{AppState, Effect, NoticeKind, Overlay};

mod efforts;
pub(super) mod gateway;
mod groups;
pub(super) use efforts::ModelEffort;
pub(super) use groups::{Expansion, PickerRow};

const FILTER_LIMIT: usize = 128;

// A human label can collide with another release's exact ID. Keep the
// route a user typed ahead of labels, even when the alias is a favorite.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Match {
    Exact,
    Qualified,
    CaseInsensitive,
    Literal,
    Approximate,
}

fn model_match(model: &ModelSpec, raw: &str, query: &str) -> Option<(Match, usize, i64)> {
    if query.is_empty() {
        return Some((Match::Literal, 0, 0));
    }
    if model.id == raw {
        return Some((Match::Exact, 0, 0));
    }
    let route = raw
        .contains('/')
        .then(|| format!("{}/{}", model.provider, model.id));
    if route.as_deref() == Some(raw) {
        return Some((Match::Qualified, 0, 0));
    }
    let id = model.id.to_lowercase();
    let route = route.map(|s| s.to_lowercase());
    if id == query || route.as_deref() == Some(query) {
        return Some((Match::CaseInsensitive, 0, 0));
    }
    let release = model.release.as_ref();
    let fields = [
        id,
        model.provider.to_lowercase(),
        crate::runtime::provider_name(&model.provider).to_lowercase(),
        route.unwrap_or_default(),
        release.map(|r| r.name.to_lowercase()).unwrap_or_default(),
        release
            .and_then(|r| r.family.as_ref())
            .map(|s| s.to_lowercase())
            .unwrap_or_default(),
    ];
    let mut approximate = 0;
    let mut score = 0;
    for word in query.split_whitespace() {
        if release.is_some_and(|r| r.released.contains(word))
            || fields.iter().any(|field| field.contains(word))
        {
            continue;
        }
        // Keep dates and version numbers literal. Fuzzy matching stays
        // within each field, with a cap on work for long custom IDs.
        if !word.chars().any(char::is_alphabetic) {
            return None;
        }
        score += fields
            .iter()
            .filter(|field| field.len() <= 512 && field.len() >= word.len())
            .filter_map(|field| super::completions::fuzzy_match(word, field).map(|hit| hit.score))
            .max()?;
        approximate += 1;
    }
    let rank = if approximate == 0 {
        Match::Literal
    } else {
        Match::Approximate
    };
    Some((rank, approximate, score))
}

// Search terms are opt-in. A custom route, including a route named
// "is:pdf" or a route ending in a reasoning level, always wins.
fn literal_route(raw: &str, catalog: &[ModelSpec]) -> bool {
    catalog.iter().any(|model| {
        model.retired_replacement.is_none()
            && (model.id.eq_ignore_ascii_case(raw)
                || raw.split_once('/').is_some_and(|(provider, id)| {
                    model.provider.eq_ignore_ascii_case(provider)
                        && model.id.eq_ignore_ascii_case(id)
                }))
    })
}

#[derive(Clone, Copy)]
enum Capability {
    Image,
    Pdf,
    Audio,
    Video,
    Free,
}

impl Capability {
    fn terms<'a>(raw: &'a str, catalog: &[ModelSpec]) -> (std::borrow::Cow<'a, str>, Vec<Self>) {
        let mut filters = Vec::new();
        if !raw.contains(':') || literal_route(raw, catalog) {
            return (raw.into(), filters);
        }
        let mut text = Vec::new();
        for word in raw.split_whitespace() {
            match word.to_ascii_lowercase().as_str() {
                "is:image" => filters.push(Self::Image),
                "is:pdf" => filters.push(Self::Pdf),
                "is:audio" => filters.push(Self::Audio),
                "is:video" => filters.push(Self::Video),
                "is:free" => filters.push(Self::Free),
                _ => text.push(word),
            }
        }
        if filters.is_empty() {
            (raw.into(), filters)
        } else {
            (text.join(" ").into(), filters)
        }
    }

    fn accepts(self, state: &AppState, model: &ModelSpec) -> bool {
        let input = model.input_media.as_ref();
        match self {
            Self::Image => input
                .and_then(|m| m.images.as_ref())
                .is_some_and(|formats| !formats.is_empty()),
            Self::Pdf => input
                .and_then(|m| m.pdf)
                .is_some_and(|pdf| pdf != PdfInput::Unsupported),
            Self::Audio => input.and_then(|m| m.recordings).is_some(),
            Self::Video => input.and_then(|m| m.recordings) == Some(RecordingInput::AudioVideo),
            Self::Free => state.free_model(model),
        }
    }
}

impl AppState {
    pub(super) fn free_model(&self, model: &ModelSpec) -> bool {
        model.input_cost_per_mtok == 0.0
            && model.output_cost_per_mtok == 0.0
            && self.usage.free_routes.get(&model.id) == Some(&model.provider)
    }

    // Advisory only. No file access, payload decoding or provider calls on
    // a hover. Actual submission still runs the full attachment validator.
    pub(super) fn draft_model_warning(
        &self,
        model: &ModelSpec,
    ) -> Option<(String, &'static str, &'static str)> {
        use opencode_core::agent::{validate_model_attachments, UserAttachment};
        if !self.has_files() {
            return None;
        }
        let input = model.input_media.as_ref();
        let mut refused = Vec::new();
        let mut limits = false;
        let mut gateway = false;
        let images = self
            .pending_files
            .iter()
            .filter(|file| matches!(file, UserAttachment::Image(_)));
        if validate_model_attachments(model, images).is_err() {
            if self.pending_files.iter().any(|file| {
                matches!(file,UserAttachment::Image(image)
                if input.is_some_and(|m|!m.permits_image(&image.media_type)))
            }) {
                refused.push("image");
            } else {
                limits = true;
            }
        }
        for file in self.pending_files.iter() {
            let kind = match file {
                UserAttachment::Document(_) => match input.and_then(|m| m.pdf) {
                    Some(PdfInput::Unsupported) => "PDF",
                    Some(PdfInput::Gateway) => {
                        gateway = true;
                        continue;
                    }
                    _ => continue,
                },
                UserAttachment::Recording(recording)
                    if !input.is_some_and(|m| m.permits_recording(&recording.media_type)) =>
                {
                    if recording.media_type.starts_with("video/") {
                        "video"
                    } else {
                        "audio"
                    }
                }
                _ => continue,
            };
            if !refused.contains(&kind) {
                refused.push(kind);
            }
        }
        let mut reasons = Vec::new();
        if !refused.is_empty() {
            reasons.push(format!("Staged {} unsupported", refused.join(", ")));
        }
        if limits {
            reasons.push("Staged images exceed model limits".to_owned());
        }
        let (short, tiny) = match (gateway, reasons.is_empty()) {
            (false, true) => return None,
            (false, false) => ("Files blocked", "File issue"),
            (true, true) => ("PDF may cost extra", "PDF fees?"),
            (true, false) => ("Files blocked · PDF may cost extra", "Check PDF"),
        };
        if gateway {
            reasons.push("PDF parsing may cost extra".to_owned());
        }
        Some((reasons.join(" · "), short, tiny))
    }
}

// Keep the original spelling in the editor. A named effort narrows the
// ordinary ranking to models that actually support the requested level.
#[derive(Debug, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    Plain,
    Named {
        needle: String,
        effort: ReasoningEffort,
    },
    Ambiguous,
    Rejected,
}

impl Filter {
    fn classify(query: &str, catalog: &[ModelSpec]) -> Self {
        let raw = query.trim();
        let mut words = raw.split_whitespace().collect::<Vec<_>>();
        if words.len() < 2 {
            return Self::Plain;
        }
        let mut levels = words
            .iter()
            .enumerate()
            .filter_map(|(index, word)| ReasoningEffort::parse(word).map(|effort| (index, effort)));
        let Some((at, effort)) = levels.next() else {
            return Self::Plain;
        };
        // Custom model IDs can themselves end in a level name. A complete
        // literal route must continue to work as an ordinary model search.
        if literal_route(raw, catalog) {
            return Self::Plain;
        }
        if levels.next().is_some() {
            return Self::Ambiguous;
        }
        words.remove(at);
        Self::Named {
            needle: words.join(" "),
            effort,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct ModelMenu {
    pub(super) pointer: super::app::model_pointer::Pointer,
    filter: Filter,
    pub(super) expanded: std::collections::HashSet<String>,
    more: Option<Box<Expansion>>,
    pub(super) revealing: bool,
    named: Option<Box<ModelEffort>>,
    pub(super) query: String,
    pub(super) notice: Option<&'static str>,
    pub(super) show_favorite_tip: bool,
    pub(super) load_failed: bool,
    /// Historical rows can name a model no longer available in the catalog.
    /// Preserve the loaded id so an explicit selection can repair that row
    /// without overwriting a different terminal's more recent change.
    pub(super) stored_model: String,
    pub(super) pending: Option<(Uuid, String)>,
    revision: Uuid,
    pub(super) visible: bool,
    pub(super) effort: Option<Box<ModelEffort>>,
    pub(super) current_effort: Option<opencode_core::ReasoningEffort>,
    reviewed: Option<(Uuid, Box<ModelEffort>)>,
    screen: Option<ratatui::layout::Size>,
    connection: Option<Connection>,
    pub(super) gateway: Option<Box<gateway::Menu>>,
}

/// Remember identity, never an ordinal in the sorted and filtered list.
/// The query stays in ModelMenu. Credential contents stay in the form.
#[derive(Debug)]
struct Connection {
    session: Uuid,
    workspace: std::path::PathBuf,
    id: String,
    provider: String,
}

impl ModelMenu {
    pub(super) fn reset_query(&mut self) {
        self.query.clear();
        self.expanded.clear();
        self.revealing = false;
        self.filter = Filter::Plain;
    }

    pub(super) fn requested_effort(&self) -> Option<ReasoningEffort> {
        match self.filter {
            Filter::Named { effort, .. } => Some(effort),
            _ => None,
        }
    }

    pub(super) fn search_warning(&self) -> Option<&'static str> {
        match self.filter {
            Filter::Rejected => Some("Use one line of up to 128 characters. Backspace to edit."),
            Filter::Ambiguous => Some("Choose only one reasoning effort."),
            _ => None,
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.revision = Uuid::new_v4();
        self.notice = None;
        self.show_favorite_tip = false;
        self.pending = None;
        self.effort = None;
        self.reviewed = None;
        self.more = None;
        self.pointer = Default::default();
        self.interrupt_effort();
        self.connection = None;
        self.gateway = None;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum FavoriteAction {
    Refresh,
    Set {
        shortcut: KeyEvent,
        provider: String,
        id: String,
        enabled: bool,
    },
}

/// An explicit action from the currently displayed model picker.
#[derive(Debug, Clone, PartialEq)]
pub struct FavoriteRequest {
    pub(super) session: Uuid,
    pub(super) action: FavoriteAction,
    revision: Uuid,
}

impl AppState {
    pub(super) fn load_favorites(&mut self, directory: &std::path::Path) -> bool {
        let result = super::favorites::Favorites::load(directory, &self.catalog_models);
        self.model_menu.load_failed = result.is_err();
        if let Ok(favorites) = result {
            self.favorites = favorites;
            true
        } else {
            self.favorites.retain_catalog(&self.catalog_models);
            false
        }
    }

    /// Record the active model after a successful runtime rebuild.
    pub fn set_model(&mut self, model_id: &str) {
        self.model_id = model_id.to_owned();
        self.remember_model(model_id);
    }

    pub(super) fn remember_model(&mut self, id: &str) {
        if !self
            .catalog_models
            .iter()
            .any(|model| model.id == id && model.retired_replacement.is_none())
        {
            return;
        }
        self.recent_models.retain(|previous| previous != id);
        self.recent_models.insert(0, id.to_owned());
        self.recent_models.truncate(10);
    }

    pub(super) fn model_picker_rows(&self) -> Vec<&ModelSpec> {
        let (raw, level) = match &self.model_menu.filter {
            Filter::Plain => (self.model_menu.query.trim(), None),
            Filter::Named { needle, effort } => (needle.as_str(), Some(*effort)),
            Filter::Rejected | Filter::Ambiguous => return Vec::new(),
        };
        let (raw, capabilities) = Capability::terms(raw, &self.catalog_models);
        let query = raw.to_lowercase();
        let mut rows: Vec<_> = self
            .catalog_models
            .iter()
            .filter(|model| model.retired_replacement.is_none())
            .filter(|model| capabilities.iter().all(|cap| cap.accepts(self, model)))
            .filter_map(|model| Some((model, model_match(model, &raw, &query)?)))
            .filter(|(model, _)| {
                level.is_none_or(|level| model.reasoning_efforts().contains(&level))
            })
            .collect();
        rows.sort_by_cached_key(|(model, (rank, words, score))| {
            let priority = if let Some(i) = self.favorites.position(model) {
                (0, i)
            } else if let Some(i) = self.recent_models.iter().position(|id| *id == model.id) {
                (1, i)
            } else {
                (2, 0)
            };
            (*rank, priority, *words, std::cmp::Reverse(*score))
        });
        rows.into_iter().map(|(model, _)| model).collect()
    }

    /// Open the model picker with the effective agent model highlighted.
    pub fn open_models(&mut self) {
        self.reset_interrupt();
        if self.worker_parent.is_some() {
            self.worker_notice();
            return;
        }
        if !self.tab_idle() || self.overlay.is_modal() {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for this turn to finish before switching models.",
            );
            return;
        }
        self.model_menu.reset_query();
        self.model_menu.invalidate();
        let rows = self.model_picker_entries();
        if rows.is_empty() {
            self.push_notice(
                NoticeKind::Warning,
                "No models are available in the loaded catalog",
            );
            return;
        }
        let selected = rows
            .iter()
            .position(|row| {
                row.model()
                    .is_some_and(|model| model.id == self.displayed_model())
            })
            .unwrap_or(0);
        self.overlay = Overlay::Model { selected };
    }

    pub(super) fn edit_model_query(&mut self, text: Option<&str>) {
        if self.model_menu.gateway.is_some() {
            self.edit_gateway_query(text);
            return;
        }
        if self.model_menu.effort.is_some() {
            self.model_menu.interrupt_effort();
            return;
        }
        let Overlay::Model { selected } = &mut self.overlay else {
            return;
        };
        self.model_menu.invalidate();
        if let Some(text) = text {
            if text.is_empty()
                || text.len() > FILTER_LIMIT * 4
                || !text.chars().all(super::find::safe_character)
                || text.chars().count() + self.model_menu.query.chars().count() > FILTER_LIMIT
            {
                self.model_menu.filter = Filter::Rejected;
                *selected = 0;
                return;
            }
            self.model_menu.query.push_str(text);
        } else if self.model_menu.filter != Filter::Rejected {
            let query = &mut self.model_menu.query;
            let end = ratatui::text::Span::raw(query.as_str())
                .styled_graphemes(ratatui::style::Style::new())
                .last()
                .map_or(0, |cluster| query.len() - cluster.symbol.len());
            query.truncate(end);
        }
        self.model_menu.filter = Filter::classify(&self.model_menu.query, &self.catalog_models);
        *selected = 0;
    }

    pub(super) fn selected_model(&self) -> Option<&ModelSpec> {
        let Overlay::Model { selected } = self.overlay else {
            return None;
        };
        self.model_picker_entries().get(selected)?.model()
    }

    pub(super) fn consume_favorite_request(&mut self, request: &FavoriteRequest) -> bool {
        if !matches!(self.overlay, Overlay::Model { .. })
            || self.model_menu.revision != request.revision
            || self.model_menu.effort.is_some()
            || self.model_menu.pending.is_some()
            || self.model_menu.connection.is_some()
            || self.session_id != Some(request.session)
        {
            return false;
        }
        self.model_menu.invalidate();
        match &request.action {
            FavoriteAction::Refresh => true,
            FavoriteAction::Set {
                shortcut,
                provider,
                id,
                enabled,
            } => self.selected_model().is_some_and(|model| {
                self.keymap.model_favorite_shortcut(*shortcut)
                    && &model.provider == provider
                    && &model.id == id
                    && self.favorites.position(model).is_none() == *enabled
            }),
        }
    }

    pub(super) fn cycle_favorite_request(&mut self, reverse: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        if self.worker_parent.is_some() {
            self.worker_notice();
        } else if !self.tab_idle() {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for this turn to finish before switching models.",
            );
        } else if let Some(session) = self.session_id {
            return vec![Effect::CycleFavorite { session, reverse }];
        }
        Vec::new()
    }

    fn request_model_connection(&mut self) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return vec![];
        };
        if !self.model_menu.visible
            || !self.tab_idle()
            || self.worker_parent.is_some()
            || self.followups.running(session)
            || self.model_menu.pending.is_some()
        {
            return vec![];
        }
        let Some(model) = self.selected_model() else {
            return vec![];
        };
        let entry = Connection {
            session,
            workspace: self.workspace_root.clone(),
            id: model.id.clone(),
            provider: model.provider.clone(),
        };
        self.model_menu.invalidate();
        self.model_menu.connection = Some(entry);
        vec![Effect::ConnectModel(self.model_menu.revision)]
    }

    pub(super) fn model_connection(&self, ticket: Uuid) -> Option<(Uuid, &ModelSpec)> {
        let entry = self.model_menu.connection.as_ref()?;
        if self.model_menu.revision != ticket
            || self.session_id != Some(entry.session)
            || self.workspace_root != entry.workspace
            || self.worker_parent.is_some()
            || !self.tab_idle()
            || self.followups.running(entry.session)
        {
            return None;
        }
        let model = self.catalog_models.iter().find(|model| {
            model.retired_replacement.is_none()
                && model.id == entry.id
                && model.provider == entry.provider
        })?;
        Some((entry.session, model))
    }

    /// Called only after dropping the credential form and its zeroizing buffer.
    pub(super) fn resume_models(&mut self, ticket: Uuid, notice: Option<&'static str>) {
        if !self.overlay.is_none() {
            return;
        }
        let Some((_, model)) = self.model_connection(ticket) else {
            return;
        };
        let Some(selected) = self
            .model_picker_entries()
            .iter()
            .position(|row| row.model() == Some(model))
        else {
            return;
        };
        self.model_menu.invalidate();
        self.model_menu.notice = notice;
        self.overlay = Overlay::Model { selected };
    }

    pub(super) fn handle_model_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if self.model_menu.effort.is_some() {
            return self.effort_key(key);
        }
        let connect = self
            .keymap
            .modal_shortcut(super::keymap::Action::ModelConnect, key);
        // An expansion can put a different route under the highlight.
        // Drain buffered actions until that row has actually been shown.
        if self.model_input_pending()
            && (matches!(key.code, KeyCode::Enter | KeyCode::Tab | KeyCode::Right)
                || key.modifiers == KeyModifiers::CONTROL
                || connect
                || self.keymap.model_favorite_shortcut(key))
        {
            self.suppress_repeat = true;
            return Vec::new();
        }
        if key.code == KeyCode::Right && key.modifiers.is_empty() && key.kind == KeyEventKind::Press
        {
            self.open_model_efforts();
            return Vec::new();
        }
        let press = key.kind == KeyEventKind::Press;
        let plain = key.modifiers.is_empty();
        if connect {
            return self.request_model_connection();
        }
        if press && plain && Some(key.code) == self.gateway_shortcut() {
            self.open_gateway_menu();
            return Vec::new();
        }
        let star = self.keymap.model_favorite_shortcut(key);
        if press && (star || (plain && key.code == KeyCode::F(5))) {
            let Some(session) = self.session_id else {
                return Vec::new();
            };
            let action = if star {
                let Some(model) = self.selected_model() else {
                    return Vec::new();
                };
                FavoriteAction::Set {
                    shortcut: key,
                    provider: model.provider.clone(),
                    id: model.id.clone(),
                    enabled: self.favorites.position(model).is_none(),
                }
            } else {
                FavoriteAction::Refresh
            };
            self.suppress_repeat = true;
            return vec![Effect::FavoriteModel(FavoriteRequest {
                session,
                action,
                revision: self.model_menu.revision,
            })];
        }
        if let KeyCode::Char(c) = key.code {
            if (plain || key.modifiers == KeyModifiers::SHIFT) && !c.is_control() {
                self.edit_model_query(Some(&c.to_string()));
            }
        } else if plain {
            match key.code {
                KeyCode::Esc => {
                    self.close_overlay();
                    self.refresh_completion_overlay();
                    self.suppress_repeat = true;
                }
                KeyCode::Enter | KeyCode::Tab if press => {
                    self.suppress_repeat = true;
                    if key.code == KeyCode::Tab
                        && (self.model_menu.requested_effort().is_some()
                            || self.model_menu.pointer.reviewing()
                            || self.selected_group().is_some())
                    {
                        return Vec::new();
                    }
                    return self.commit_model_choice();
                }
                KeyCode::Backspace => self.edit_model_query(None),
                KeyCode::Up => self.move_overlay_selection(-1),
                KeyCode::Down => self.move_overlay_selection(1),
                KeyCode::PageUp | KeyCode::PageDown | KeyCode::Home | KeyCode::End => {
                    let last = self.model_picker_entries().len().saturating_sub(1);
                    if let Overlay::Model { selected } = &mut self.overlay {
                        *selected = match key.code {
                            KeyCode::Home => 0,
                            KeyCode::End => last,
                            KeyCode::PageUp => selected.saturating_sub(8),
                            _ => selected.saturating_add(8).min(last),
                        };
                        self.model_menu.invalidate();
                    }
                }
                _ => {}
            }
        }
        Vec::new()
    }
}
