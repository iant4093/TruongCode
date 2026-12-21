//! Command completion and review state for connected MCP prompts. Nothing
//! typed here can execute a tool, fetch a resource, or send a model turn.
use super::{
    completions::{SlashCommand, SlashCommandKind},
    palette::unsafe_character,
    state::{AppState, Effect, NoticeKind, Overlay},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_integrations::mcp::McpPromptInfo;
use opencode_storage::repository::SessionRecord;
use std::{fmt, sync::Arc};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, PartialEq, Eq)]
pub struct Binding {
    pub(super) connection: Uuid,
    pub(super) info: Arc<McpPromptInfo>,
}

impl fmt::Debug for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("McpPrompt")
    }
}

impl Binding {
    pub(super) fn command(&self) -> SlashCommand {
        SlashCommand {
            name: self.info.command.clone(),
            description: if self.info.arguments.is_empty() {
                "MCP prompt · review before fetching".into()
            } else {
                format!("MCP · {}", self.info.argument_hint())
            },
            kind: SlashCommandKind::McpPrompt(self.clone()),
            hint: None,
            template: None,
            agent: None,
            model: None,
            subtask: false,
        }
    }
}

#[derive(Clone)]
pub(super) struct Pin {
    command: String,
    pub(super) binding: Option<Binding>,
}

#[derive(Clone, PartialEq)]
pub(super) enum Phase {
    Confirm,
    Loading,
    Preview(Zeroizing<String>),
}

#[derive(Clone, PartialEq)]
pub(super) struct Invocation {
    pub(super) ticket: Uuid,
    pub(super) owner: SessionRecord,
    pub(super) agent: Option<String>,
    pub(super) model: String,
    pub(super) binding: Binding,
    pub(super) draft: Zeroizing<String>,
    pub(super) supplied: usize,
    pub(super) phase: Phase,
}

#[derive(Clone, PartialEq)]
pub(super) struct List {
    pub(super) server: Option<String>,
    pub(super) rows: Vec<Binding>,
    pub(super) query: String,
    pub(super) matches: Vec<usize>,
    pub(super) selected: usize,
}

impl List {
    fn new(rows: Vec<Binding>, server: Option<&str>, query: &str) -> Self {
        let mut list = Self {
            server: server.map(str::to_owned),
            rows,
            query: query.to_owned(),
            matches: Vec::new(),
            selected: 0,
        };
        list.filter();
        list
    }

    fn filter(&mut self) {
        self.selected = 0;
        let query = self.query.to_lowercase();
        self.matches = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let info = &b.info;
                if self.server.as_ref().is_some_and(|s| s != &info.server) {
                    return None;
                }
                let name = format!("{} {} {}", info.command, info.name, info.server).to_lowercase();
                query
                    .split_whitespace()
                    .all(|q| name.contains(q))
                    .then_some(i)
            })
            .collect();
    }

    pub(super) fn selection(&self) -> Option<&Binding> {
        self.matches
            .get(self.selected)
            .and_then(|&i| self.rows.get(i))
    }
}

#[derive(Clone, PartialEq)]
pub(super) enum Content {
    Browse(List),
    Request(Box<Invocation>),
}

#[derive(Clone, PartialEq)]
pub struct Panel {
    pub(super) session: Uuid,
    pub(super) epoch: u64,
    pub(super) content: Content,
    pub(super) visible: bool,
    pub(super) top: usize,
    pub(super) page: usize,
    pub(super) max: usize,
}

impl fmt::Debug for Panel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("McpPromptReview")
    }
}

impl Panel {
    pub(super) fn new(session: Uuid, epoch: u64, content: Content) -> Self {
        Self {
            session,
            epoch,
            content,
            visible: false,
            top: 0,
            page: 1,
            max: 0,
        }
    }

    pub(super) fn edit(&mut self, text: Option<&str>) {
        if let Content::Browse(list) = &mut self.content {
            self.visible = false;
            if let Some(text) = text {
                let remaining = 128usize.saturating_sub(list.query.chars().count());
                list.query.extend(
                    text.chars()
                        .filter(|&c| !unsafe_character(c))
                        .take(remaining),
                );
            } else {
                list.query.pop();
            }
            list.filter();
        }
    }

    pub(super) fn step(&mut self, delta: isize) {
        self.visible = false;
        if let Content::Browse(list) = &mut self.content {
            list.selected = list
                .selected
                .saturating_add_signed(delta)
                .min(list.matches.len().saturating_sub(1));
        } else {
            self.top = self.top.saturating_add_signed(delta).min(self.max);
        }
    }
}

/// Reserve namespaced commands even after a disconnect or a malformed
/// argument. They must not fall through to ordinary user prompts.
pub(super) fn command(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start().strip_prefix('/')?;
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let key = &text[..end];
    let (server, _) = key.split_once(':')?;
    (!server.is_empty()
        && server
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then_some((key, &text[end..]))
}

impl AppState {
    fn bound_commands(&self) -> impl Iterator<Item = &Binding> {
        self.commands.iter().filter_map(|c| match &c.kind {
            SlashCommandKind::McpPrompt(b) => Some(b),
            _ => None,
        })
    }

    pub(super) fn install_mcp_prompts(&mut self, commands: Vec<Binding>) -> bool {
        if self.bound_commands().eq(commands.iter()) {
            return false;
        }
        self.commands
            .retain(|c| !matches!(c.kind, SlashCommandKind::McpPrompt(_)));
        self.commands.extend(commands.iter().map(Binding::command));
        if let Overlay::McpPrompt(menu) = &mut self.overlay {
            match &menu.content {
                Content::Browse(list) => {
                    let mut next = List::new(commands, list.server.as_deref(), &list.query);
                    if let Some(old) = list.selection() {
                        next.selected = next
                            .matches
                            .iter()
                            .position(|&i| &next.rows[i] == old)
                            .unwrap_or_default();
                    }
                    menu.content = Content::Browse(next);
                    menu.visible = false;
                }
                Content::Request(request) if !commands.contains(&request.binding) => {
                    self.close_overlay();
                    self.push_notice(
                        NoticeKind::Warning,
                        "MCP prompt changed. Choose it again. Your draft was kept.",
                    );
                }
                _ => {}
            }
        } else if matches!(self.overlay, Overlay::Slash { .. }) {
            self.refresh_completion_overlay();
        }
        true
    }

    pub(super) fn pin_mcp_draft(&mut self) -> bool {
        let mut chars = self
            .composer
            .chars()
            .iter()
            .copied()
            .skip_while(|c| c.is_whitespace())
            .peekable();
        if chars.peek() != Some(&'/') {
            self.composer.set_mcp_pin(None);
            return false;
        }
        let token: String = chars.take_while(|c| !c.is_whitespace()).take(258).collect();
        let Some((name, _)) = command(&token) else {
            self.composer.set_mcp_pin(None);
            return false;
        };
        if self
            .composer
            .mcp_pin()
            .is_none_or(|pin| pin.command != name)
        {
            let binding = self
                .bound_commands()
                .find(|b| b.info.command == name)
                .cloned();
            self.composer.set_mcp_pin(Some(Pin {
                command: name.to_owned(),
                binding,
            }));
        }
        true
    }

    pub(super) fn typed_mcp_prompt(&mut self, press: bool) -> Option<Vec<Effect>> {
        if !self.pin_mcp_draft() {
            return None;
        }
        if !press {
            return Some(vec![]);
        }
        if let Overlay::Slash {
            query,
            selected,
            matches,
        } = &self.overlay
        {
            // Enter on an unambiguous prefix completes the command just like
            // Tab. Never reinterpret a complete, pinned draft after a refresh.
            if let Some(SlashCommand {
                kind: SlashCommandKind::McpPrompt(binding),
                ..
            }) = matches.get(*selected).and_then(|i| self.commands.get(*i))
            {
                if self
                    .composer
                    .mcp_pin()
                    .is_some_and(|pin| pin.binding.is_none() && pin.command == *query)
                    && binding.info.command.starts_with(query)
                    && binding.info.command != *query
                    && self.composer.cursor() == self.composer.chars().len()
                {
                    self.insert_mcp_prompt(binding.clone(), false);
                    return Some(vec![]);
                }
            }
        }
        self.overlay = Overlay::None;
        self.suppress_repeat = true;
        if self.worker_parent.is_some()
            || !self.tab_idle()
            || self.has_files()
            || self.composer.has_recall_draft()
        {
            self.push_notice(
                NoticeKind::Warning,
                "Use an idle primary chat with no staged files or recalled draft.",
            );
            return Some(vec![]);
        }
        Some(
            self.session_id
                .map(Effect::ReviewMcpPrompt)
                .into_iter()
                .collect(),
        )
    }

    pub(super) fn open_mcp_prompts(&mut self, server: Option<&str>) {
        let Some(session) = self.session_id else {
            return;
        };
        if !self.tab_idle() || self.worker_parent.is_some() {
            return;
        }
        let list = List::new(self.bound_commands().cloned().collect(), server, "");
        self.overlay = Overlay::McpPrompt(Box::new(Panel::new(
            session,
            self.transcript_epoch,
            Content::Browse(list),
        )));
    }

    pub(super) fn insert_mcp_prompt(&mut self, binding: Binding, from_list: bool) {
        let text = self.composer.text();
        let prefix = !from_list
            && text.starts_with('/')
            && !text.contains(char::is_whitespace)
            && self.composer.cursor() == self.composer.chars().len();
        if self.worker_parent.is_some()
            || !self.tab_idle()
            || self.has_files()
            || self.composer.has_recall_draft()
            || (!text.is_empty() && !prefix)
            || !self.bound_commands().any(|b| b == &binding)
        {
            self.push_notice(
                NoticeKind::Warning,
                "Draft kept. Start with an empty composer to insert an MCP prompt.",
            );
            return;
        }
        self.overlay = Overlay::None;
        self.composer
            .set_text(&format!("/{} ", binding.info.command));
        self.pin_mcp_draft();
        self.suppress_repeat = true;
    }

    pub(super) fn mcp_prompt_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Overlay::McpPrompt(menu) = &mut self.overlay else {
            return vec![];
        };
        let press = key.kind == KeyEventKind::Press;
        let plain = key.modifiers.is_empty();
        if self.session_id != Some(menu.session)
            || self.transcript_epoch != menu.epoch
            || (press
                && (plain && key.code == KeyCode::Esc
                    || key.modifiers == KeyModifiers::CONTROL
                        && matches!(key.code, KeyCode::Char('c' | 'C'))))
        {
            self.close_overlay();
            self.suppress_repeat = true;
            return vec![];
        }
        if key.modifiers == KeyModifiers::SHIFT {
            if let KeyCode::Char(c) = key.code {
                menu.edit(Some(&c.to_string()));
            }
        } else if plain {
            match key.code {
                KeyCode::Up => menu.step(-1),
                KeyCode::Down => menu.step(1),
                KeyCode::PageUp => menu.step(-(menu.page as isize)),
                KeyCode::PageDown => menu.step(menu.page as isize),
                KeyCode::Home => menu.step(isize::MIN),
                KeyCode::End => menu.step(isize::MAX),
                KeyCode::Char(c) if !unsafe_character(c) => menu.edit(Some(&c.to_string())),
                KeyCode::Backspace => menu.edit(None),
                _ => {}
            }
        }
        if !press || !menu.visible {
            return vec![];
        }
        match &menu.content {
            Content::Browse(list) if plain && key.code == KeyCode::Enter => {
                if let Some(binding) = list.selection().cloned() {
                    self.insert_mcp_prompt(binding, true);
                }
            }
            Content::Request(request)
                if key.modifiers == KeyModifiers::CONTROL
                    && matches!(key.code, KeyCode::Char('y' | 'Y'))
                    && request.phase == Phase::Confirm =>
            {
                self.suppress_repeat = true;
                return vec![Effect::FetchMcpPrompt(request.ticket)];
            }
            Content::Request(request)
                if plain
                    && key.code == KeyCode::Enter
                    && matches!(request.phase, Phase::Preview(_)) =>
            {
                self.suppress_repeat = true;
                return vec![Effect::SendMcpPrompt(request.ticket)];
            }
            _ => {}
        }
        vec![]
    }
}
