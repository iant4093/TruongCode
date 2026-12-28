//! Local credential entry. Only a command type, a validated variable name
//! or an opaque, single-use ticket may cross the effect boundary.

pub(super) mod catalog;
mod profiles;

pub(super) use profiles::{Discovery, Model, Page};

use std::{fmt, path::PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_integrations::env_secrets::{
    validate_env_secret_name, validate_env_secret_value, EnvSecretMeta, EnvSecretScope,
    MAX_ENV_SECRET_NAME_LEN, MAX_ENV_SECRET_VALUE_BYTES,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    completions::BuiltinCommand,
    state::{AppState, Effect, NoticeKind, Overlay, UserShell},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Connect,
    Secret(String),
}

fn split(input: &str) -> Option<(BuiltinCommand, &str)> {
    let text = input.trim_start().strip_prefix('/')?;
    let boundary = text
        .find(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '_' | '-'))
        .unwrap_or(text.len());
    let (command, tail) = text.split_at(boundary);
    if command.eq_ignore_ascii_case("connect") {
        Some((BuiltinCommand::Connect, tail))
    } else if command.eq_ignore_ascii_case("secret") {
        Some((BuiltinCommand::Secret, tail))
    } else {
        None
    }
}

pub(super) fn reserved(input: &str) -> bool {
    split(input).is_some()
}

fn legal_name(text: &str) -> bool {
    text.len() <= MAX_ENV_SECRET_NAME_LEN
        && text
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_uppercase() || (i > 0 && (b.is_ascii_digit() || b == b'_')))
}

fn parse(input: &str) -> Option<Command> {
    let (command, tail) = split(input)?;
    if input.chars().any(|ch| ch.is_control() && ch != '\t') {
        return None;
    }
    let name = tail.trim_matches([' ', '\t']);
    match command {
        BuiltinCommand::Secret if legal_name(name) => Some(Command::Secret(name.to_owned())),
        BuiltinCommand::Connect if name.is_empty() => Some(Command::Connect),
        _ => None,
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Provider {
    pub id: String,
    pub origin: String,
    pub profile: String,
    pub profiles: Vec<String>,
    pub revision: Option<opencode_integrations::config::AuthRevision>,
    pub location: std::sync::Arc<catalog::Location>,
    pub stored: bool,
    pub environment: bool,
    pub env_only: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Target {
    Providers {
        rows: Vec<Provider>,
        selected: usize,
    },
    Secret {
        name: String,
        scope: EnvSecretScope,
        existing: Vec<EnvSecretMeta>,
    },
}

#[derive(Clone, PartialEq)]
pub struct Form {
    pub(super) session: Uuid,
    pub(super) workspace: PathBuf,
    pub(super) target: Target,
    pub(super) entering_value: bool,
    pub(super) page: Option<Page>,
    pub(super) visible: bool,
    pub(super) error: Option<&'static str>,
    pub(super) ticket: Option<Uuid>,
    pub(super) return_to_models: Option<Uuid>,
    value: Zeroizing<String>,
}

impl fmt::Debug for Form {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialForm")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl Form {
    pub(super) fn new(session: Uuid, workspace: PathBuf, target: Target) -> Self {
        let entering_value = matches!(&target, Target::Secret { name, .. } if !name.is_empty());
        Self {
            session,
            workspace,
            target,
            entering_value,
            page: None,
            visible: false,
            error: None,
            ticket: None,
            return_to_models: None,
            value: Zeroizing::new(String::with_capacity(MAX_ENV_SECRET_VALUE_BYTES)),
        }
    }

    pub(super) fn mask(&self) -> String {
        "•".repeat(self.value.chars().take(36).count())
    }

    pub(super) fn validated_value(&self) -> Result<&str, &'static str> {
        let value = self.value.as_str();
        if !self.entering_value
            || value.len() > MAX_ENV_SECRET_VALUE_BYTES
            || value.chars().any(char::is_control)
        {
            return Err("Enter one line of up to 16 KiB.");
        }
        match &self.target {
            Target::Secret { name, .. } => {
                validate_env_secret_name(name).map_err(|_| "Choose a valid, unreserved name.")?;
                validate_env_secret_value(name, value).map_err(|_| "Enter a nonblank secret.")?;
                Ok(value)
            }
            Target::Providers { rows, selected } => {
                if rows.get(*selected).is_none_or(|row| row.env_only) {
                    return Err("This provider cannot store a key.");
                }
                let key = value.trim();
                if key.is_empty() || key.chars().any(char::is_whitespace) {
                    return Err("Enter one API key without spaces.");
                }
                Ok(key)
            }
        }
    }

    pub(super) fn edit(&mut self, text: &str) {
        if self.ticket.is_some() {
            return;
        }
        self.error = None;
        self.visible = false;
        if self.page.is_some() {
            return;
        }
        if self.entering_value {
            if text.len() > MAX_ENV_SECRET_VALUE_BYTES.saturating_sub(self.value.len())
                || text.chars().any(char::is_control)
            {
                self.error = Some("Enter one line of up to 16 KiB without control characters.");
            } else {
                self.value.push_str(text);
            }
        } else if let Target::Secret { name, .. } = &mut self.target {
            if text.len() <= MAX_ENV_SECRET_NAME_LEN.saturating_sub(name.len())
                && legal_name(&format!("{name}{text}"))
            {
                name.push_str(text);
            } else {
                self.error = Some("Enter only the NAME here. Use A–Z, numbers and underscores.");
            }
        }
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if self.ticket.is_some() {
            return vec![];
        }
        let plain = key.modifiers.is_empty();
        match key.code {
            KeyCode::Enter if plain && key.kind == KeyEventKind::Press && self.visible => {
                if self.error.is_some()
                    || matches!(&self.target, Target::Providers{rows,selected}
                    if rows.get(*selected).is_none_or(|row|row.env_only))
                {
                    return vec![];
                }
                if self.entering_value {
                    if let Err(reason) = self.validated_value() {
                        self.error = Some(reason);
                    } else {
                        let ticket = Uuid::new_v4();
                        self.ticket = Some(ticket);
                        return vec![Effect::SaveCredentials(ticket)];
                    }
                } else if matches!(&self.target, Target::Secret { name, .. } if validate_env_secret_name(name).is_err())
                {
                    self.error = Some("Choose a valid name that is not reserved.");
                } else {
                    self.entering_value = true;
                    self.visible = false;
                }
            }
            KeyCode::Tab if plain && key.kind == KeyEventKind::Press => {
                if let Target::Secret { scope, .. } = &mut self.target {
                    *scope = match scope {
                        EnvSecretScope::Global => EnvSecretScope::Project,
                        EnvSecretScope::Project => EnvSecretScope::Global,
                    };
                    self.visible = false;
                }
            }
            KeyCode::Up | KeyCode::Down if plain && !self.entering_value => {
                if let Target::Providers { rows, selected } = &mut self.target {
                    let delta = if key.code == KeyCode::Down {
                        1
                    } else {
                        rows.len().saturating_sub(1)
                    };
                    *selected = (*selected + delta) % rows.len().max(1);
                    self.visible = false;
                }
            }
            KeyCode::Backspace if plain => {
                self.error = None;
                self.visible = false;
                if self.entering_value {
                    self.value.pop();
                } else if let Target::Secret { name, .. } = &mut self.target {
                    name.pop();
                }
            }
            KeyCode::Char(ch) if plain || key.modifiers == KeyModifiers::SHIFT => {
                self.edit(ch.encode_utf8(&mut [0; 4]));
            }
            _ => {}
        }
        vec![]
    }
}

impl AppState {
    /// Do not echo a trailing argument, even between the paste event and Enter.
    /// Swallow the rest of an unbracketed paste until a deliberate dismissal.
    pub(super) fn discard_inline_credentials(&mut self) -> bool {
        if self.user_shell != UserShell::Off
            || self.composer.chars().iter().find(|c| !c.is_whitespace()) != Some(&'/')
        {
            return false;
        }
        let input = self.composer.text();
        if !reserved(&input) || parse(&input).is_some() {
            return false;
        }
        self.composer.clear();
        self.composer.rejected_setup = true;
        self.close_overlay();
        self.push_notice(NoticeKind::Warning,
            "Inline values discarded. Press Esc, then use /connect or /secret [NAME] for masked entry.");
        true
    }

    pub(super) fn request_credentials(
        &mut self,
        builtin: BuiltinCommand,
        typed: bool,
    ) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return vec![];
        };
        if !self.workspace_idle(session) || self.followups.running(session) {
            self.push_notice(
                NoticeKind::Warning,
                "Use credential setup from an idle primary chat.",
            );
            return vec![];
        }
        let mut command = match builtin {
            BuiltinCommand::Connect => Command::Connect,
            BuiltinCommand::Secret => Command::Secret(String::new()),
            _ => return vec![],
        };
        if typed {
            if self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Draft kept. Open credential setup from Ctrl+P.",
                );
                return vec![];
            }
            let text = self.composer.text();
            if let Some(parsed) = parse(&text) {
                command = parsed;
            } else if !text.trim_start().starts_with('/')
                || text.trim().contains(char::is_whitespace)
            {
                return vec![];
            }
            self.composer.clear();
        }
        self.close_overlay();
        vec![Effect::OpenCredentials { session, command }]
    }

    pub(super) fn typed_credentials(&mut self) -> Option<Vec<Effect>> {
        let (builtin, _) = split(&self.composer.text())?;
        Some(self.request_credentials(builtin, true))
    }

    pub(super) fn credential_owner(&self) -> bool {
        matches!(&self.overlay, Overlay::Credentials(form)
            if self.tab_idle() && self.worker_parent.is_none() && !self.followups.running(form.session)
            && self.session_id == Some(form.session) && self.workspace_root == form.workspace
            && form.return_to_models.is_none_or(|ticket| self.model_connection(ticket).is_some()))
    }

    pub(super) fn credential_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        self.reset_interrupt();
        if !self.credential_owner()
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            self.close_overlay();
            self.suppress_repeat = true;
            return vec![];
        }
        if let Some(action) = self.connection_key(key) {
            return action;
        }
        if key.code == KeyCode::Esc {
            let Overlay::Credentials(form) = &self.overlay else {
                return vec![];
            };
            let resume = form.return_to_models;
            self.close_overlay();
            self.suppress_repeat = true;
            if let Some(ticket) = resume {
                self.resume_models(ticket, None);
            }
        } else if let Overlay::Credentials(form) = &mut self.overlay {
            return form.key(key);
        }
        vec![]
    }
}
