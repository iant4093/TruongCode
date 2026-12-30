//! Connection names and live counts only. The overlay must never be given a
//! command, URL, environment, credential, header, or raw transport error.
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Size;
use std::fmt;
use uuid::Uuid;

use super::state::{AppState, Effect, NoticeKind, Overlay};
use opencode_integrations::mcp::{
    McpAuthState, McpServerConfig, McpServerInfo, McpServerOutcome, McpTransport,
};

/// A lossy status code. The panel, clipboard and draft can only display
/// these fixed descriptions, never an endpoint, server name or raw error.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Issue {
    Ambiguous,
    Local,
    Http,
    SignIn,
    Authorization,
}

pub(super) const QUESTION: &str = concat!(
    "Help me troubleshoot this MCP issue. Suggest checks I can do myself. ",
    "Do not use tools or ask for private data.",
);

impl Issue {
    pub(super) fn failed(
        transport: McpTransport,
        auth: McpAuthState,
        failed: bool,
    ) -> Option<Self> {
        match (transport, auth) {
            (McpTransport::StreamableHttp, McpAuthState::NeedsAuth) => Some(Self::SignIn),
            (McpTransport::StreamableHttp, McpAuthState::Error) => Some(Self::Authorization),
            (_, McpAuthState::Pending) => None,
            (McpTransport::StreamableHttp, _) if failed => Some(Self::Http),
            (McpTransport::Stdio, _) if failed => Some(Self::Local),
            _ => None,
        }
    }

    pub(super) fn summary(self) -> &'static str {
        match self {
            Self::Ambiguous => "MCP setup\nProblem · Ambiguous server name",
            Self::Local => {
                "MCP connection\nTransport · Local stdio\nProblem · Process connection failed"
            }
            Self::Http => {
                "MCP connection\nTransport · Streamable HTTP\nProblem · Remote connection failed"
            }
            Self::SignIn => {
                "MCP connection\nTransport · Streamable HTTP\nProblem · Sign-in required"
            }
            Self::Authorization => {
                "MCP connection\nTransport · Streamable HTTP\nProblem · Authorization failed"
            }
        }
    }

    pub(super) fn steps(self) -> &'static str {
        match self {
            Self::Ambiguous => concat!(
                "Give each global registration a unique name without leading or trailing ",
                "spaces. Reload settings before connecting.",
            ),
            Self::Local => concat!(
                "Verify that the local program is installed and executable. Check its ",
                "startup arguments and working directory. Standard output must contain only ",
                "MCP messages. Review the entry before retrying.",
            ),
            Self::Http => concat!(
                "Verify the remote service is running and accepts Streamable HTTP. Check ",
                "proxy and certificate trust settings. Retry only after confirming the ",
                "destination.",
            ),
            Self::SignIn => concat!(
                "Use the trusted sign-in flow for this remote service. Verify the account ",
                "and requested access before approving, then refresh the server list.",
            ),
            Self::Authorization => concat!(
                "Check whether your account can still access this remote service. Renew ",
                "sign-in through its trusted flow and review the requested access. Never ",
                "paste a token into chat.",
            ),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HelpAction {
    Inspect,
    Copy,
    Draft,
}

#[derive(Clone, PartialEq)]
pub(super) struct Diagnosis {
    pub(super) row: usize,
    pub(super) issue: Issue,
    pub(super) page: usize,
    pub(super) pages: usize,
    pub(super) seen: usize,
    pub(super) size: Option<(u16, u16)>,
    pub(super) visible: bool,
    pub(super) notice: Option<&'static str>,
}

impl Diagnosis {
    pub(super) fn new(row: usize, issue: Issue) -> Self {
        Self {
            row,
            issue,
            page: 0,
            pages: 0,
            seen: 0,
            size: None,
            visible: false,
            notice: None,
        }
    }

    pub(super) fn ready(&self) -> bool {
        self.visible && self.pages > 0 && self.seen == self.pages
    }

    fn navigate(&mut self, key: KeyCode) {
        let last = self.pages.saturating_sub(1);
        let page = match key {
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::Up | KeyCode::PageUp => self.page.saturating_sub(1),
            KeyCode::Down | KeyCode::PageDown => self.page.saturating_add(1).min(last),
            _ => return,
        };
        if page != self.page {
            self.visible = false;
            self.page = page;
            self.notice = None;
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Route {
    agent: Option<String>,
    model: String,
    mode: opencode_core::AgentMode,
    epoch: u64,
    generation: u64,
}

impl Route {
    pub(super) fn new(state: &AppState, generation: u64) -> Self {
        Self {
            agent: state.active_agent.clone(),
            model: state.displayed_model().to_owned(),
            mode: state.mode,
            epoch: state.transcript_epoch,
            generation,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Row {
    pub name: String,
    pub status: String,
    pub transport: &'static str,
    pub enabled: bool,
    pub connected: bool,
    pub ambiguous: bool,
    pub auth: McpAuthState,
    pub issue: Option<Issue>,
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum View {
    Manage,
    Status,
}

impl View {
    // A connected HTTP transport may have lost its authorization after startup.
    // Management still needs to offer Disconnect for that transport.
    pub(super) fn auth_notice(self, auth: McpAuthState) -> Option<&'static str> {
        match (self, auth) {
            (Self::Status, McpAuthState::Pending) => Some("Authentication pending"),
            (Self::Status, McpAuthState::NeedsAuth) => Some("Needs authentication"),
            (Self::Status, McpAuthState::Error) => Some("Authentication failed"),
            _ => None,
        }
    }
}

/// Briefly borrow the cached global metadata. The sidebar keeps a count
/// and anonymous health summary until a user explicitly requests labels.
pub(super) struct Connection<'a> {
    pub name: &'a str,
    pub entry: &'a McpServerConfig,
    pub auth: McpAuthState,
    pub notice: Option<&'static str>,
    pub active: Option<&'a McpServerInfo>,
    pub ambiguous: bool,
    pub failed: bool,
    pub issue: Option<Issue>,
}

pub(super) fn connections<'a>(
    runtime: &'a crate::runtime::Runtime,
    servers: &'a [McpServerInfo],
    view: View,
) -> impl Iterator<Item = Connection<'a>> + 'a {
    use std::collections::{HashMap, HashSet};

    let config = &runtime.loaded.config.mcp_servers;
    // A wire name is trimmed. Neither of two entries that trim to
    // the same name may claim an active connection.
    let mut names = HashSet::new();
    let mut collisions = HashSet::new();
    for name in config.keys() {
        if !names.insert(name.trim()) {
            collisions.insert(name.trim());
        }
    }
    let mut live = HashMap::new();
    for server in servers {
        if live.insert(server.name.as_str(), server).is_some() {
            collisions.insert(server.name.as_str());
        }
    }
    let failures: HashSet<_> = runtime
        .mcp_outcomes
        .iter()
        .filter_map(|outcome| match outcome {
            McpServerOutcome::Failed { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    config.iter().map(move |(name, entry)| {
        let name = name.as_str();
        let ambiguous = name.trim() != name || collisions.contains(name);
        let auth = runtime.mcp.auth_status(name).state;
        let notice = view.auth_notice(auth);
        let active = live
            .get(name)
            .copied()
            .filter(|_| notice.is_none() && !ambiguous);
        let failed = failures.contains(name);
        let issue = if ambiguous {
            Some(Issue::Ambiguous)
        } else if active.is_some() {
            None
        } else {
            Issue::failed(entry.transport, auth, failed)
        };
        Connection {
            name,
            entry,
            auth,
            notice,
            active,
            ambiguous,
            failed,
            issue,
        }
    })
}

#[derive(Clone, PartialEq)]
struct Review {
    screen: Size,
    ticket: Uuid,
    row: Row,
    confirmed: bool,
}

#[derive(Clone, PartialEq)]
pub struct Picker {
    pub(super) view: View,
    pub(super) session: Uuid,
    pub(super) rows: Vec<Row>,
    pub(super) query: String,
    pub(super) matches: Vec<usize>,
    pub(super) selected: usize,
    pub(super) ticket: Option<Uuid>,
    pub(super) visible: bool,
    pub(super) filter_rejected: bool,
    pub(super) paste_blocked: bool,
    review: Option<Review>,
    pub(super) working: bool,
    pub(super) route: Route,
    pub(super) painted: Option<usize>,
    pub(super) pending: Option<(Uuid, usize, HelpAction)>,
    pub(super) diagnosis: Option<Diagnosis>,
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
    pub(super) fn new(
        session: Uuid,
        rows: Vec<Row>,
        query: &str,
        route: Route,
        view: View,
    ) -> Self {
        let mut menu = Self {
            view,
            session,
            rows,
            query: String::new(),
            matches: vec![],
            selected: 0,
            ticket: None,
            visible: false,
            filter_rejected: false,
            paste_blocked: false,
            review: None,
            working: false,
            route,
            painted: None,
            pending: None,
            diagnosis: None,
        };
        menu.edit(Some(query));
        menu
    }

    pub(super) fn status_only(&self) -> bool {
        self.view == View::Status
    }

    pub(super) fn same_status_owner(&self, state: &AppState) -> bool {
        state.session_id == Some(self.session)
            && state.worker_parent.is_none()
            && state.prompt_available()
            && self.route == Route::new(state, self.route.generation)
    }

    pub(super) fn selection(&self) -> Option<&Row> {
        self.matches
            .get(self.selected)
            .and_then(|&i| self.rows.get(i))
    }

    pub(super) fn index(&self) -> Option<usize> {
        self.matches.get(self.selected).copied()
    }

    pub(super) fn can_diagnose(&self) -> bool {
        self.painted.is_some()
            && self.painted == self.index()
            && self.selection().is_some_and(|row| row.issue.is_some())
    }

    pub(super) fn disarm_help(&mut self) {
        self.review = None;
        self.visible = false;
        self.pending = None;
        self.painted = None;
        if let Some(review) = &mut self.diagnosis {
            *review = Diagnosis::new(review.row, review.issue);
        }
    }

    pub(super) fn mark_review(&mut self, screen: Size) {
        if let (Some(ticket), Some(row)) = (self.ticket, self.selection()) {
            self.review = Some(Review {
                screen,
                ticket,
                row: row.clone(),
                confirmed: false,
            });
            self.visible = true;
        }
    }

    pub(super) fn check_screen(&mut self, screen: Size) {
        if self
            .review
            .as_ref()
            .is_some_and(|review| review.screen != screen)
        {
            self.disarm_help();
        }
    }

    pub(super) fn reviewed(&self, ticket: Uuid, confirmed: bool) -> bool {
        self.visible
            && !self.working
            && !self.filter_rejected
            && !self.paste_blocked
            && !self.status_only()
            && self.ticket == Some(ticket)
            && self.review.as_ref().is_some_and(|review| {
                review.ticket == ticket
                    && review.confirmed == confirmed
                    && self.selection() == Some(&review.row)
            })
    }

    fn help_request(&mut self, action: HelpAction) -> Vec<Effect> {
        let Some(row) = self.index() else {
            return vec![];
        };
        if self.pending.is_some() {
            return vec![];
        }
        let ticket = Uuid::new_v4();
        self.pending = Some((ticket, row, action));
        vec![Effect::McpHelp(ticket)]
    }

    pub(super) fn select(&mut self, index: usize) {
        if self.ticket.is_none() && self.diagnosis.is_none() {
            self.disarm_help();
            self.selected = index;
        }
    }

    pub(super) fn reject_filter(&mut self) {
        self.disarm_help();
        self.filter_rejected = true;
        self.selected = 0;
        self.query.clear();
        self.matches.clear();
    }

    pub(super) fn edit(&mut self, text: Option<&str>) {
        self.disarm_help();
        if self.ticket.is_some() || self.diagnosis.is_some() || self.filter_rejected {
            return;
        }
        if let Some(text) = text {
            let room = 128usize.saturating_sub(self.query.chars().count());
            if text.len() > 4 * room
                || text.chars().count() > room
                || text.chars().any(super::palette::unsafe_character)
            {
                self.reject_filter();
                return;
            }
            self.query.push_str(text);
        } else {
            super::palette::erase_filter_grapheme(&mut self.query);
        }
        let query = self.query.to_lowercase();
        self.matches = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let mut haystack = format!("{} {}", r.name.to_lowercase(), r.transport);
                if self.status_only() {
                    haystack.push(' ');
                    haystack.push_str(&r.status.to_lowercase());
                }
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
    pub(super) fn mcp_status_request(&self) -> Option<Uuid> {
        let session = self.session_id?;
        let draft = self.composer.text();
        let (command, args) = draft.split_once(' ')?;
        ((command.eq_ignore_ascii_case("/status")
            || (command.eq_ignore_ascii_case("/usage")
                && self.local_alias("usage") == Some("status")))
            && args.trim().eq_ignore_ascii_case("mcp")
            && !draft.contains(char::is_control)
            && self.composer.cursor() == self.composer.chars().len()
            && !self.composer.has_recall_draft()
            && !self.has_files()
            && !self.overlay.is_modal()
            && self.worker_parent.is_none()
            && self.prompt_available())
        .then_some(session)
    }

    pub(super) fn empty_help_draft(&self) -> bool {
        self.composer.is_empty()
            && !self.has_files()
            && !self.composer.has_recall_draft()
            && self.composer.reference_origin()
            && self.queued().is_none()
    }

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
        let current = !self.directory_blurred
            && matches!(&self.overlay, Overlay::Mcp(menu)
            if menu.same_status_owner(self) && (menu.status_only() || !self.busy));
        let Overlay::Mcp(menu) = &mut self.overlay else {
            return vec![];
        };
        if menu.working {
            return vec![];
        }
        let press = key.kind == KeyEventKind::Press;
        let plain = key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT;
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if menu.ticket.is_none() && menu.diagnosis.is_none() {
            if current
                && press
                && ctrl
                && matches!(key.code, KeyCode::Char('u' | 'U'))
                && (menu.filter_rejected || !menu.query.is_empty())
            {
                self.suppress_repeat = true;
                menu.filter_rejected = false;
                menu.query.clear();
                menu.edit(None);
                return vec![];
            }
            if menu.filter_rejected && key.code != KeyCode::Esc {
                return vec![];
            }
            if current
                && press
                && key.modifiers.is_empty()
                && matches!(key.code, KeyCode::Home | KeyCode::End)
                && !menu.matches.is_empty()
            {
                let index = if key.code == KeyCode::Home {
                    0
                } else {
                    menu.matches.len() - 1
                };
                menu.select(index);
                self.suppress_repeat = true;
                return vec![];
            }
        }
        if menu.status_only() {
            match key.code {
                KeyCode::Esc if press && plain => {
                    self.close_overlay();
                    self.suppress_repeat = true;
                }
                KeyCode::Up if plain => self.move_overlay_selection(-1),
                KeyCode::Down if plain => self.move_overlay_selection(1),
                KeyCode::Backspace if plain => menu.edit(None),
                KeyCode::Char(ch) if plain => menu.edit(Some(&ch.to_string())),
                _ => {}
            }
            return vec![];
        }
        if let Some(ticket) = menu.ticket {
            if press && plain && key.code == KeyCode::Esc {
                menu.ticket = None;
                menu.paste_blocked = false;
                menu.disarm_help();
                self.suppress_repeat = true;
            } else if current
                && press
                && ctrl
                && matches!(key.code, KeyCode::Char('y' | 'Y'))
                && menu.reviewed(ticket, false)
            {
                if let Some(review) = &mut menu.review {
                    review.confirmed = true;
                }
                self.suppress_repeat = true;
                return vec![Effect::ToggleMcp(ticket)];
            }
            return vec![];
        }

        if let Some(review) = &mut menu.diagnosis {
            self.suppress_repeat = true;
            if !press || !plain {
                return vec![];
            }
            match key.code {
                KeyCode::Esc => {
                    menu.diagnosis = None;
                    menu.disarm_help();
                }
                KeyCode::Char('c' | 'C') if review.ready() => {
                    return menu.help_request(HelpAction::Copy)
                }
                KeyCode::Char('i' | 'I') if review.ready() => {
                    return menu.help_request(HelpAction::Draft)
                }
                code => {
                    menu.pending = None;
                    review.navigate(code);
                }
            }
            return vec![];
        }
        // A space inside a search remains text. The optional list shortcut
        // must never act on a row replaced by an edit before repaint.
        if (menu.query.is_empty() || key.code != KeyCode::Char(' '))
            && self
                .keymap
                .modal_shortcut(super::keymap::Action::McpToggle, key)
        {
            self.suppress_repeat = true;
            if current
                && menu.painted.is_some()
                && menu.painted == menu.index()
                && !menu.paste_blocked
                && menu.selection().is_some_and(|row| !row.ambiguous)
            {
                menu.disarm_help();
                menu.ticket = Some(Uuid::new_v4());
            }
            return Vec::new();
        }
        if press && ctrl && matches!(key.code, KeyCode::Char('d' | 'D')) {
            self.suppress_repeat = true;
            if menu.can_diagnose() {
                return menu.help_request(HelpAction::Inspect);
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
                    menu.disarm_help();
                    menu.ticket = Some(Uuid::new_v4());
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
            KeyCode::Char(ch) if plain => menu.edit(Some(&ch.to_string())),
            _ => {}
        }
        vec![]
    }
}
