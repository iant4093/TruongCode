//! Revalidate ownership immediately before any connection change. The
//! background task receives only the reviewed entry from the global layer.
use super::{Background, Host};
use crate::tui::{
    mcp::{Picker, Row},
    state::{NoticeKind, Overlay},
};
use opencode_integrations::mcp::{McpAuthState, McpServerOutcome, McpTransport};
use uuid::Uuid;

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

impl Host {
    pub(super) fn mcp_runner_stale(&self) -> bool {
        self.runner_mcp_generation != self.runtime.mcp.tool_generation()
    }

    /// Refresh slash commands and any visible picker. Running turns own their original
    /// runner until they finish. A changed row invalidates its confirmation.
    pub(super) fn sync_mcp_picker(&mut self) -> bool {
        // One connection loss invalidates several catalogs. A bounded drain
        // keeps bursts from competing with input. Lag also requests a refresh.
        for _ in 0..64 {
            if self.mcp_changes.try_recv().is_err() {
                break;
            }
        }
        let changed = self.sync_prompt_catalog();
        let Overlay::Mcp(menu) = &self.state.overlay else {
            return changed;
        };
        if menu.working || menu.session != self.session_id {
            return changed;
        }
        let mut next = self.mcp_picker(menu.session, &menu.query);
        if menu.rows == next.rows {
            return changed;
        }
        if let Some(row) = menu.selection() {
            if let Some(index) = next
                .matches
                .iter()
                .position(|&i| next.rows[i].name == row.name)
            {
                next.selected = index;
                if next.selection() == Some(row) {
                    next.ticket = menu.ticket;
                    next.visible = menu.visible;
                }
            }
        }
        self.state.overlay = Overlay::Mcp(Box::new(next));
        true
    }

    fn mcp_picker(&self, session: Uuid, query: &str) -> Picker {
        let config = &self.runtime.loaded.config.mcp_servers;
        let servers = self.runtime.mcp.servers();
        let rows = config
            .iter()
            .map(|(name, entry)| {
                let active = servers.iter().find(|info| info.name == *name);
                // The manager trims names for its wire identity. Reject ambiguous
                // matches instead of toggling a different global entry.
                let ambiguous = name.trim() != name
                    || config
                        .keys()
                        .any(|other| other != name && other.trim() == name)
                    || servers.iter().filter(|info| info.name == *name).count() > 1;
                let failed = self.runtime.mcp_outcomes.iter().any(|outcome| {
                matches!(outcome, McpServerOutcome::Failed { name: failed, .. } if failed == name)
            });
                let status = if ambiguous {
                    "Ambiguous server name. Check global settings.".to_owned()
                } else if let Some(info) = active {
                    format!(
                        "Connected · {} · {} · {}",
                        count(info.tool_count, "tool"),
                        count(info.prompt_count, "prompt"),
                        count(info.resource_count, "resource")
                    )
                } else if matches!(
                    self.runtime.mcp.auth_status(name).state,
                    McpAuthState::NeedsAuth | McpAuthState::Error
                ) {
                    "Sign in with opencode-rs mcp auth <server>".to_owned()
                } else if failed {
                    "Connection failed · Enter to retry".to_owned()
                } else if entry.enabled {
                    "Disconnected".to_owned()
                } else {
                    "Disabled by default".to_owned()
                };
                let transport = match entry.transport {
                    McpTransport::Stdio => "stdio",
                    McpTransport::StreamableHttp => "http",
                };
                Row {
                    name: name.clone(),
                    transport,
                    enabled: entry.enabled,
                    connected: active.is_some(),
                    ambiguous,
                    status,
                }
            })
            .collect();
        Picker::new(session, rows, query)
    }

    pub(super) fn show_mcp(&mut self, session: Uuid, query: String) {
        if let Err(reason) = self.check_workspace_owner(session) {
            self.state.push_notice(NoticeKind::Warning, reason);
            return;
        }
        self.state.overlay = Overlay::Mcp(Box::new(self.mcp_picker(session, &query)));
    }

    pub(super) fn toggle_mcp(&mut self, ticket: Uuid) {
        let Overlay::Mcp(menu) = &self.state.overlay else {
            return;
        };
        if menu.ticket != Some(ticket) || !menu.visible || menu.working {
            return;
        }
        let Some(row) = menu.selection().filter(|row| !row.ambiguous).cloned() else {
            return;
        };
        let session = menu.session;
        let old = std::mem::replace(&mut self.state.overlay, Overlay::None);
        if let Err(reason) = self.check_workspace_owner(session) {
            self.state.push_notice(NoticeKind::Warning, reason);
            return;
        }
        let matches = self.mcp_picker(session, "").rows.contains(&row);
        let Some(mut config) = self
            .runtime
            .loaded
            .config
            .mcp_servers
            .get(&row.name)
            .filter(|entry| matches && entry.name == row.name)
            .cloned()
        else {
            self.state.push_notice(
                NoticeKind::Warning,
                "The MCP server changed. Open /mcps to review it again.",
            );
            return;
        };
        self.state.overlay = old;
        if let Overlay::Mcp(menu) = &mut self.state.overlay {
            menu.working = true;
            menu.visible = false;
        }
        let mcp = self.runtime.mcp.clone();
        let sender = self.bg_tx.clone();
        tokio::spawn(async move {
            let name = row.name;
            let outcome = if row.connected {
                if mcp.disconnect(&name).await {
                    McpServerOutcome::Disabled { name }
                } else {
                    McpServerOutcome::Failed {
                        name,
                        error: "Server changed".to_owned(),
                    }
                }
            } else {
                // An explicit one-time start overrides a disabled default
                // only for this connection. No settings or token edits.
                config.enabled = true;
                match mcp.connect(&config).await {
                    Ok(info) => McpServerOutcome::Connected(info),
                    Err(_) => McpServerOutcome::Failed {
                        name,
                        error: "Connection failed".to_owned(),
                    },
                }
            };
            let _ = sender.send(Background::Mcp {
                ticket,
                outcome: Box::new(outcome),
            });
        });
    }

    pub(super) fn finish_mcp(&mut self, ticket: Uuid, outcome: McpServerOutcome) {
        let Overlay::Mcp(menu) = &self.state.overlay else {
            return;
        };
        if menu.ticket != Some(ticket) || !menu.working || menu.session != self.session_id {
            return;
        }
        let query = menu.query.clone();
        let name = outcome.name().to_owned();
        self.runtime.update_mcp_connection(outcome);
        self.sync_prompt_catalog();
        self.rebuild_runner();
        let mut next = self.mcp_picker(self.session_id, &query);
        if let Some(i) = next.matches.iter().position(|&i| next.rows[i].name == name) {
            next.selected = i;
        }
        self.state.overlay = Overlay::Mcp(Box::new(next));
    }
}
