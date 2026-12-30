//! Missing-key onboarding for interactive CLI launches. No runtime, agent,
//! session or tool is active while the credential form owns the terminal.
use super::credentials::catalog::user_destination;
use std::{collections::HashMap, fs, path::PathBuf};

use super::terminal::input::Input;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use opencode_integrations::config::{ConfigError, ConfigPaths, LoadedConfig};
use ratatui::Frame;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    app::workspace_host::directory_id,
    credentials::{catalog, Form, Provider, Target},
    render::credentials::{draw_startup, Startup},
    terminal::{enter_terminal, ExitSignals, TerminalGuard, TuiTerminal},
    workspace::DirectoryId,
};
use crate::{cli::CliError, runtime};

pub(in crate::tui) mod default_model;

#[cfg(test)]
mod tests;

const CHANGED: &str = "The workspace or provider changed. Restart to review setup again.";
const INVALID: &str = "This model has no trusted provider for setup. Check the global catalog.";
const AUTH: &str = "Cannot save this key. Check the local auth store and try again.";

#[derive(Clone, Copy, Default)]
pub(crate) struct Launch {
    pub colors: super::theme::colors::LaunchColors,
    pub alternatives: bool,
    pub review_model: bool,
    pub prompt: bool,
    pub automatic: bool,
}

pub(crate) struct Ready {
    pub model: String,
    pub terminal: Option<(TerminalGuard, TuiTerminal)>,
    pub(super) signals: Option<ExitSignals>,
}

#[derive(PartialEq)]
struct Destination {
    workspace: DirectoryId,
    source: Option<PathBuf>,
    auth: PathBuf,
}

impl Destination {
    fn read(paths: &ConfigPaths) -> Result<Self, &'static str> {
        let auth = user_destination(&paths.auth_file)?;
        if !paths.auth_file.starts_with(&paths.workspace_root)
            && auth.starts_with(fs::canonicalize(&paths.workspace_root).map_err(|_| CHANGED)?)
        {
            return Err(AUTH);
        }
        Ok(Self {
            workspace: directory_id(&paths.workspace_root).map_err(|_| CHANGED)?,
            source: catalog::source(paths)?,
            auth,
        })
    }
}

struct Setup {
    saved_color: super::theme::ColorMode,
    destination: Destination,
    launch: Launch,
    form: Form,
    models: HashMap<String, Vec<String>>,
    model_index: usize,
    blurred: bool,
    default: Option<default_model::Offer>,
}

#[derive(Debug, PartialEq)]
enum Step {
    Redraw,
    Cancel,
    Start,
}

impl Setup {
    fn new(
        loaded: &LoadedConfig,
        requested: Option<&str>,
        launch: Launch,
    ) -> Result<Self, &'static str> {
        let destination = Destination::read(&loaded.paths)?;
        let mut rows = catalog::provider_rows(&loaded.paths, &loaded.catalog)?;
        // Never offer a route the user cannot identify safely. Discard
        // the credential check before the first terminal frame.
        let public = super::state::agent_label_check(&loaded.paths).ok_or(INVALID)?;
        let mut counts = HashMap::new();
        for model in &loaded.catalog.models {
            *counts.entry(model.id.as_str()).or_insert(0usize) += 1;
        }
        let mut models = HashMap::<String, Vec<String>>::new();
        let mut first = None;
        for model in &loaded.catalog.models {
            if (!launch.alternatives && requested.is_some_and(|id| model.id != id))
                || model.retired_replacement.is_some()
                || counts.get(model.id.as_str()) != Some(&1)
                || model.id.is_empty()
                || model.id.len() > 256
                || !model.id.bytes().all(|b| b.is_ascii_graphic())
                || !public(&model.id)
            {
                continue;
            }
            let list = models.entry(model.provider.clone()).or_default();
            if Some(model.id.as_str()) == requested {
                first = Some(model.provider.as_str());
                list.insert(0, model.id.clone());
            } else {
                list.push(model.id.clone());
            }
        }
        rows.retain(|provider| models.contains_key(&provider.id));
        if rows.is_empty() {
            return Err(INVALID);
        }
        let selected = if requested.is_some() {
            let first = first.ok_or(INVALID)?;
            let index = rows.iter().position(|row| row.id == first).ok_or(INVALID)?;
            if rows[index].stored || rows[index].environment {
                return Err(CHANGED);
            }
            index
        } else {
            // An empty installation has no mode default yet. Prefer an
            // already connected account, then the catalog recommendation.
            rows.iter()
                .position(|row| row.stored || row.environment)
                .unwrap_or(0)
        };
        let default =
            if !launch.review_model && requested.is_none() && loaded.config.default_model.is_none()
            {
                default_model::Offer::review(&loaded.paths)
            } else {
                None
            };
        Ok(Self {
            destination,
            default,
            launch,
            saved_color: super::display::TranscriptDisplay::load(&loaded.paths.data_dir).colors,
            form: Form::new(
                Uuid::nil(),
                loaded.paths.workspace_root.clone(),
                Target::Providers { rows, selected },
            ),
            models,
            model_index: 0,
            blurred: false,
        })
    }

    fn provider(&self) -> Option<&Provider> {
        match &self.form.target {
            Target::Providers { rows, selected } => rows.get(*selected),
            _ => None,
        }
    }

    fn choices(&self) -> Option<&[String]> {
        self.models.get(&self.provider()?.id).map(Vec::as_slice)
    }

    fn draw(&mut self, frame: &mut Frame) {
        let Some(choices) = self.provider().and_then(|row| self.models.get(&row.id)) else {
            self.form.visible = false;
            return;
        };
        let Some(model) = choices.get(self.model_index) else {
            self.form.visible = false;
            return;
        };
        draw_startup(
            frame,
            &mut self.form,
            Startup {
                model,
                switch_model: choices.len() > 1,
                review_model: self.launch.review_model,
                automatic: self.launch.automatic,
                prompt: self.launch.prompt,
                default: self
                    .default
                    .as_ref()
                    .map(|target| (target.path(), target.enabled)),
            },
        );
        self.form.visible &= !self.blurred;
        self.launch.colors.finish(frame, self.saved_color);
    }

    fn input(&mut self, event: Event) -> Step {
        let key = match event {
            Event::FocusLost | Event::FocusGained | Event::Resize(..) => {
                if !matches!(event, Event::Resize(..)) {
                    self.blurred = matches!(event, Event::FocusLost);
                }
                self.form.visible = false;
                return Step::Redraw;
            }
            Event::Paste(text) => {
                let text = Zeroizing::new(text);
                if !self.blurred && self.form.entering_value {
                    self.form.edit(&text);
                }
                return Step::Redraw;
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => key,
            _ => return Step::Redraw,
        };
        if key.code == KeyCode::Esc
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            return Step::Cancel;
        }
        if self.blurred {
            return Step::Redraw;
        }
        if !self.form.entering_value && key.modifiers.is_empty() {
            match key.code {
                KeyCode::Enter
                    if key.kind == KeyEventKind::Press
                        && self.form.visible
                        && self.provider().is_some_and(|p| p.stored || p.environment) =>
                {
                    return Step::Start
                }
                KeyCode::Tab if key.kind == KeyEventKind::Press => {
                    if let Some(target) = self
                        .default
                        .as_mut()
                        .filter(|offer| self.form.visible || offer.enabled)
                    {
                        target.enabled = !target.enabled;
                        self.form.visible = false;
                    }
                    return Step::Redraw;
                }
                KeyCode::Left | KeyCode::Right => {
                    let len = self.choices().map_or(0, <[_]>::len);
                    if len > 1 {
                        let shift = if key.code == KeyCode::Right {
                            1
                        } else {
                            len - 1
                        };
                        self.model_index = (self.model_index + shift) % len;
                        self.form.visible = false;
                    }
                    return Step::Redraw;
                }
                KeyCode::Up | KeyCode::Down => self.model_index = 0,
                _ => {}
            }
        }
        self.form.key(key);
        if self.form.ticket.is_some() {
            Step::Start
        } else {
            Step::Redraw
        }
    }

    // Consume the one reviewed form. Recheck the destination, keeping the
    // same catalog snapshot for the runtime that starts this conversation.
    fn finish(
        self,
        loaded: &LoadedConfig,
        current: &ConfigPaths,
        still_visible: impl FnOnce() -> bool,
    ) -> Result<String, &'static str> {
        if !self.form.visible
            || current != &loaded.paths
            || Destination::read(current)? != self.destination
        {
            return Err(CHANGED);
        }
        let provider = self.provider().ok_or(CHANGED)?;
        if provider.env_only
            && (!provider.environment || self.form.entering_value || self.form.ticket.is_some())
        {
            return Err(CHANGED);
        }
        let model = self
            .choices()
            .and_then(|list| list.get(self.model_index))
            .ok_or(CHANGED)?;
        let pending = self
            .default
            .as_ref()
            .filter(|offer| offer.enabled)
            .map(|offer| offer.stage(loaded, model))
            .transpose()?;
        // Staging a default can involve disk I/O. Check the catalog and
        // credential metadata at the write boundary, after that work.
        if !catalog::provider_rows(current, &loaded.catalog)?.contains(provider)
            || Destination::read(current)? != self.destination
            || !still_visible()
        {
            return Err(CHANGED);
        }
        let new_key = !provider.stored && !provider.environment;
        if new_key {
            if self.form.ticket.is_none() {
                return Err(CHANGED);
            }
            let value = self.form.validated_value()?;
            current
                .auth_store()
                .save_api_key_if_current(&provider.id, value, provider.revision.as_ref())
                .map_err(|_| AUTH)?;
        }
        if let Some(pending) = pending {
            pending.commit(new_key)?;
        }
        Ok(model.clone())
    }
}

fn message(reason: &'static str) -> CliError {
    CliError::Message(reason.to_owned())
}

pub(crate) async fn prepare(
    loaded: &LoadedConfig,
    model: Option<String>,
    launch: Launch,
) -> Result<Option<Ready>, CliError> {
    if let Some(id) = model.as_deref() {
        let resolved = loaded.resolve_model(id)?;
        match loaded
            .resolve_api_key_for_provider(&resolved.provider.id)
            .map(Zeroizing::new)
        {
            Ok(_) => {
                return Ok(Some(Ready {
                    model: id.to_owned(),
                    terminal: None,
                    signals: None,
                }))
            }
            Err(ConfigError::MissingApiKey(_)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let setup = Setup::new(loaded, model.as_deref(), launch).map_err(message)?;
    let signals = ExitSignals::listen()?;
    let mut result = tokio::select! {
        biased;
        _ = signals.wait() => Ok(None),
        result = guide(loaded, setup, &signals) => result,
    };
    // Catch an exit that arrived with an input event or terminal error,
    // including while the reader or screen was being restored.
    signals.check_prompt_exit()?;
    if let Ok(Some(ready)) = &mut result {
        // The same alternate screen is still active while services start.
        ready.signals = Some(signals);
    }
    result
}

async fn guide(
    loaded: &LoadedConfig,
    mut setup: Setup,
    signals: &ExitSignals,
) -> Result<Option<Ready>, CliError> {
    let (guard, mut terminal) = enter_terminal()?;
    let mut colors = super::theme::colors::ColorOverride::default();
    colors.apply(setup.launch.colors, setup.saved_color);
    let mut input = Input::new()?;
    loop {
        // Preserve edits in a burst, but never authorize a choice with
        // an Enter that arrived before its complete frame was painted.
        let mut painted = None;
        if !input.buffered().await? {
            terminal.draw(|frame| {
                setup.draw(frame);
                painted = Some(frame.area().as_size());
            })?;
        }
        let Some(event) = input.next().await else {
            return Ok(None);
        };
        signals.check_prompt_exit()?;
        setup.form.visible &= painted == Some(terminal.size()?);
        match setup.input(event?) {
            Step::Redraw => {}
            Step::Cancel => return Ok(None),
            Step::Start => {
                // A native Enter key-up can already be waiting. Any other
                // input in this burst belongs to the private form, never
                // to the next chat. Invalidate the ticket and handle the
                // event here without replaying it against a new screen.
                if input.buffered().await? {
                    let Some(next) = input.next().await else {
                        return Ok(None);
                    };
                    let next = next?;
                    let release = matches!(&next, Event::Key(key)
                        if key.code == KeyCode::Enter && key.kind == KeyEventKind::Release && key.modifiers.is_empty());
                    if !release || input.buffered().await? {
                        setup.form.ticket = None;
                        setup.form.visible = false;
                        if setup.input(next) == Step::Cancel {
                            return Ok(None);
                        }
                        continue;
                    }
                }
                signals.check_prompt_exit()?;
                let paths = runtime::config_paths(&loaded.paths.workspace_root)?;
                let model = setup
                    .finish(loaded, &paths, || {
                        terminal.size().is_ok_and(|actual| Some(actual) == painted)
                            && signals.received().is_none()
                    })
                    .map_err(message)?;
                // Keep raw mode and bracketed paste through startup. Never
                // expose a cooked shell echo between credential and chat UI.
                // Clearing via Terminal::clear asks the TTY to report its
                // cursor position. Some PTYs and SSH clients never respond.
                // Fullscreen resize clears and invalidates both buffers locally.
                terminal.resize(terminal.size()?.into())?;
                return Ok(Some(Ready {
                    model,
                    terminal: Some((guard, terminal)),
                    signals: None,
                }));
            }
        }
    }
}
