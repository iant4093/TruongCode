//! The dock normally carries counters only. A fresh click may briefly
//! add checked local names beside their live status, never MCP payloads.
use super::{AppState, McpOverview, Panel, Runtime, Size};
use crate::tui::{editor, mcp, tabs};
use opencode_integrations::mcp::McpAuthState;
use std::fmt;

pub(in crate::tui) const SERVER_LIMIT: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Health {
    Connected,
    Disabled,
    Offline,
    Failed,
    SignIn,
    Pending,
    Ambiguous,
}
impl Health {
    pub(super) fn of(status: &mcp::Connection<'_>) -> Self {
        match status {
            s if s.ambiguous => Self::Ambiguous,
            s if s.active.is_some() => Self::Connected,
            s if s.auth == McpAuthState::Pending => Self::Pending,
            s if s.auth == McpAuthState::NeedsAuth => Self::SignIn,
            s if s.auth == McpAuthState::Error || s.failed => Self::Failed,
            s if s.entry.enabled => Self::Offline,
            _ => Self::Disabled,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::Disabled => "Disabled",
            Self::Offline => "Offline",
            Self::Failed => "Failed",
            Self::SignIn => "Sign in",
            Self::Pending => "Pending",
            Self::Ambiguous => "Ambiguous",
        }
    }
}

// No registration strings in press, tab or picker identity. Mouse-up must
// still refer to the same private screen and connection snapshot.
#[derive(PartialEq, Eq)]
pub(super) struct Scope {
    owner: tabs::Identity,
    screen: Size,
    overview: McpOverview,
    route: mcp::Route,
}

impl fmt::Debug for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerScope").finish_non_exhaustive()
    }
}

impl Scope {
    fn capture(state: &AppState, screen: Size) -> Option<Self> {
        if !state.sidebar_enabled() || state.view.hide_tool_details || state.sidebar_folds().servers
        {
            return None;
        }
        let overview = state
            .mcp_overview
            .as_ref()
            .filter(|o| o.workspace == state.workspace_root && o.configured > 0)?;
        Some(Self {
            owner: state.sidebar_owner()?,
            screen,
            route: mcp::Route::new(state, overview.revision.0),
            overview: overview.clone(),
        })
    }

    pub(super) fn current(&self, state: &AppState, screen: Size) -> bool {
        Self::capture(state, screen).as_ref() == Some(self)
    }

    pub(super) fn generation_changed(&self, runtime: &Runtime) -> bool {
        self.overview.revision != McpOverview::revision(runtime)
    }
}

pub(super) struct Preview {
    scope: Scope,
    rows: Vec<String>,
}
impl fmt::Debug for Preview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerPreview").finish_non_exhaustive()
    }
}

impl Panel {
    pub(in crate::tui) fn bind_servers(&mut self, state: &AppState) -> bool {
        self.servers = Scope::capture(state, self.screen).map(Box::new);
        self.servers.is_some()
    }
}

impl AppState {
    pub(in crate::tui) fn server_labels(&self, screen: Size) -> Option<&[String]> {
        let preview = self.sidebar.server_preview.as_ref()?;
        preview
            .scope
            .current(self, screen)
            .then_some(preview.rows.as_slice())
    }

    pub(in crate::tui) fn show_server_labels(
        &mut self,
        screen: Size,
        runtime: &Runtime,
        guard: &editor::ProtectedValues,
    ) {
        let Some(scope) = Scope::capture(self, screen) else {
            return;
        };
        if scope.overview != McpOverview::capture(runtime) {
            return;
        }
        let mut rows = Vec::new();
        // The overview and /status mcp both use trusted registration order.
        // Never turn a clipped, ambiguous or protected identifier into an
        // apparent server name. The ordinal still gives that row its status.
        for ((index, name), health) in runtime
            .loaded
            .config
            .mcp_servers
            .keys()
            .enumerate()
            .zip(scope.overview.health.iter().flatten())
        {
            let label = health.label();
            let visible = *health != Health::Ambiguous
                && !name.is_empty()
                && name.len() <= 24
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                && !editor::sensitive_line(name)
                && !guard.contains(name);
            let row = if visible {
                format!("{label:<9} · {name}")
            } else {
                format!("{label:<9} · Server #{}", index + 1)
            };
            rows.push(row);
        }
        self.sidebar.server_preview = Some(Box::new(Preview { scope, rows }));
    }
}
