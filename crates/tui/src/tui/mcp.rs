//! Connection names and live counts only. The overlay must never be given a
//! command, URL, environment, credential, header, or raw transport error.
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::fmt;
use uuid::Uuid;

use super::state::{AppState, Effect, NoticeKind, Overlay};

#[derive(Clone, PartialEq)]
pub(super) struct Row {
    pub name: String,
    pub status: String,
    pub transport: &'static str,
    pub enabled: bool,
    pub connected: bool,
    pub ambiguous: bool,
}

impl Row {
    pub(super) fn label(&self) -> String {
        self.name.escape_debug().to_string()
    }

    pub(super) fn action(&self) -> &'static str {
        match (self.connected, self.transport) {
            (true, _) => "Disconnect",
            (false, "stdio") => "Start process",
            _ => "Connect",
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Picker {
    pub(super) session: Uuid,
    pub(super) rows: Vec<Row>,
    pub(super) query: String,
    pub(super) matches: Vec<usize>,
    pub(super) selected: usize,
    pub(super) ticket: Option<Uuid>,
    pub(super) visible: bool,
    pub(super) working: bool,
}

impl fmt::Debug for Picker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Mcp")
            .field("servers", &self.rows.len())
            .field("working", &self.working)
            .finish_non_exhaustive()
    }
}

impl Picker {
    pub(super) fn new(session: Uuid, rows: Vec<Row>, query: &str) -> Self {
        let mut menu = Self {
            session,
            rows,
            query: String::new(),
            matches: vec![],
            selected: 0,
            ticket: None,
            visible: false,
            working: false,
        };
        menu.edit(Some(query));
        menu
    }

    pub(super) fn selection(&self) -> Option<&Row> {
        self.matches
            .get(self.selected)
            .and_then(|&i| self.rows.get(i))
    }

    pub(super) fn select(&mut self, index: usize) {
        if self.ticket.is_none() {
            self.selected = index;
        }
    }

    pub(super) fn edit(&mut self, text: Option<&str>) {
        if self.ticket.is_some() {
            return;
        }
        if let Some(text) = text {
            let room = 128usize.saturating_sub(self.query.chars().count());
            self.query
                .extend(text.chars().filter(|c| !c.is_control()).take(room));
        } else {
            self.query.pop();
        }
        let query = self.query.to_lowercase();
        self.matches = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let haystack = format!("{} {}", r.name.to_lowercase(), r.transport);
                query
                    .split_whitespace()
                    .all(|word| haystack.contains(word))
                    .then_some(i)
            })
            .collect();
        self.selected = 0;
    }
}

impl AppState {
    pub(super) fn request_mcp(&mut self, query: &str, slash: bool) -> Vec<Effect> {
        let Some(session) = self.session_id else {
            return vec![];
        };
        self.suppress_repeat = true;
        if !self.workspace_idle(session) {
            self.push_notice(
                NoticeKind::Warning,
                "Manage MCP servers from an idle primary chat.",
            );
            return vec![];
        }
        if slash {
            if self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || self.composer.chars().iter().any(|ch| ch.is_control())
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Draft kept. Use Ctrl+P to manage MCP servers.",
                );
                return vec![];
            }
            self.composer.clear();
        }
        self.overlay = Overlay::None;
        vec![Effect::OpenMcp {
            session,
            query: query.to_owned(),
        }]
    }

    pub(super) fn mcp_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Overlay::Mcp(menu) = &mut self.overlay else {
            return vec![];
        };
        if menu.working {
            return vec![];
        }
        let press = key.kind == KeyEventKind::Press;
        let plain = key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT;
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if let Some(ticket) = menu.ticket {
            if press && plain && key.code == KeyCode::Esc {
                menu.ticket = None;
                menu.visible = false;
                self.suppress_repeat = true;
            } else if press && ctrl && matches!(key.code, KeyCode::Char('y' | 'Y')) && menu.visible
            {
                self.suppress_repeat = true;
                return vec![Effect::ToggleMcp(ticket)];
            }
            return vec![];
        }
        match key.code {
            KeyCode::Esc if plain && press => {
                self.close_overlay();
                self.suppress_repeat = true;
            }
            KeyCode::Tab if press && key.modifiers.is_empty() => {
                if let Some(row) = menu
                    .selection()
                    .filter(|row| row.connected && !row.ambiguous)
                {
                    let server = row.name.clone();
                    self.open_mcp_prompts(Some(&server));
                }
            }
            KeyCode::Up if plain => self.move_overlay_selection(-1),
            KeyCode::Down if plain => self.move_overlay_selection(1),
            KeyCode::Enter if plain && press => {
                if menu.selection().is_some_and(|row| !row.ambiguous) {
                    menu.ticket = Some(Uuid::new_v4());
                    menu.visible = false;
                    self.suppress_repeat = true;
                }
            }
            KeyCode::F(5) if press && plain => {
                let effect = Effect::OpenMcp {
                    session: menu.session,
                    query: menu.query.clone(),
                };
                self.overlay = Overlay::None;
                return vec![effect];
            }
            KeyCode::Backspace if plain => menu.edit(None),
            KeyCode::Char(ch) if plain && !ch.is_control() => menu.edit(Some(&ch.to_string())),
            _ => {}
        }
        vec![]
    }
}
