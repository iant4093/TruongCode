//! Revalidate ownership immediately before any connection change. The
//! background task receives only the reviewed entry from the global layer.
use super::{Background, Host};
use crate::tui::{
    mcp::{connections, Connection, Diagnosis, HelpAction, Picker, Route, Row, View, QUESTION},
    state::{NoticeKind, Overlay},
};
use opencode_integrations::mcp::{McpAuthState, McpServerOutcome, McpTransport};
use uuid::Uuid;

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

impl Host {
    pub(super) fn mcp_runner_stale(&self) -> bool {
        // A live mode switch filters callable tools immediately. The
        // server hints in the prepared prompt were rendered for its
        // original mode. Refresh them when preparing the next turn.
        self.runner_mcp_generation != self.runtime.mcp.tool_generation()
            || (self.runner.config().mode.is_read_only() != self.runner.mode().is_read_only()
                && !self.runtime.mcp.instructions().is_empty())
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
        if menu.status_only()
            && (!menu.same_status_owner(&self.state) || !self.status_review_owner(menu.session))
        {
            self.state.close_overlay();
            self.state.suppress_repeat = true;
            return true;
        }
        if menu.working || menu.session != self.session_id {
            return changed;
        }
        let mut next = self.mcp_view(menu.session, &menu.query, menu.view);
        if menu.rows == next.rows && menu.route == next.route {
            return changed;
        }
        if menu.filter_rejected {
            next.reject_filter();
        } else if let Some(row) = menu.selection() {
            if let Some(index) = next
                .matches
                .iter()
                .position(|&i| next.rows[i].name == row.name)
            {
                next.selected = index;
            }
        }
        self.state.overlay = Overlay::Mcp(Box::new(next));
        true
    }

    fn mcp_picker(&self, session: Uuid, query: &str) -> Picker {
        self.mcp_view(session, query, View::Manage)
    }

    fn mcp_view(&self, session: Uuid, query: &str, view: View) -> Picker {
        let servers = self.runtime.mcp.servers();
        let rows = connections(&self.runtime, &servers, view)
            .map(|connection| {
                let Connection {
                    name,
                    entry,
                    auth,
                    notice,
                    active,
                    ambiguous,
                    failed,
                    issue,
                } = connection;
                let status = if ambiguous {
                    "Ambiguous server name. Check global settings.".to_owned()
                } else if let Some(info) = active {
                    format!(
                        "Connected · {} · {} · {}",
                        count(info.tool_count, "tool"),
                        count(info.prompt_count, "prompt"),
                        count(info.resource_count, "resource")
                    )
                } else if let Some(notice) = notice {
                    notice.to_owned()
                } else if matches!(auth, McpAuthState::NeedsAuth | McpAuthState::Error) {
                    "Sign in with opencode-rs mcp auth <server>".to_owned()
                } else if failed && view == View::Status {
                    "Connection failed".to_owned()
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
                    name: name.to_owned(),
                    transport,
                    enabled: entry.enabled,
                    connected: active.is_some(),
                    ambiguous,
                    status,
                    auth,
                    issue,
                }
            })
            .collect();
        Picker::new(
            session,
            rows,
            query,
            Route::new(&self.state, self.runtime.mcp.tool_generation()),
            view,
        )
    }

    // The active turn retains its original runner even if the catalog changes.
    // Inspect only cached metadata, never retry or rebuild from a status query.
    pub(super) fn status_review_owner(&self, session: Uuid) -> bool {
        self.active_clipboard.is_none()
            && self.prompt_owner(session).is_some_and(|row| {
                self.foreground_owner_matches(&row) && self.visible_copy_owner(&row)
            })
    }

    pub(super) fn refresh_mcp_auth_status(&mut self) {
        // Token expiry need not change the tools, prompts or resources catalog.
        if matches!(&self.state.overlay, Overlay::Mcp(menu) if menu.status_only()
            && menu.rows.iter().any(|row| row.auth != self.runtime.mcp.auth_status(&row.name).state))
        {
            self.sync_mcp_picker();
        } else if !self.runtime.loaded.config.mcp_servers.is_empty() {
            self.state.mcp_overview =
                Some(crate::tui::sidebar::McpOverview::capture(&self.runtime));
        }
    }

    pub(super) fn mcp_status_summary(&self) -> String {
        if !self.status_review_owner(self.session_id) {
            return String::new();
        }
        let snapshot = self.mcp_view(self.session_id, "", View::Status);
        let total = snapshot.rows.len();
        if total == 0 {
            return "\nNo MCP servers configured · /status mcp".to_owned();
        }
        let connected = snapshot
            .rows
            .iter()
            .filter(|r| r.connected && !r.ambiguous)
            .count();
        let issues = snapshot.rows.iter().filter(|r| r.issue.is_some()).count();
        format!(
            "\nMCP · {connected}/{total} connected · {} · /status mcp",
            count(issues, "issue")
        )
    }

    pub(super) fn show_mcp_status(&mut self, session: Uuid) {
        if self.state.mcp_status_request() != Some(session) || !self.status_review_owner(session) {
            return;
        }
        self.state.composer.clear();
        self.open_status_view(session);
    }

    // The sidebar is not a slash command. Leave any saved draft alone.
    pub(super) fn open_status_view(&mut self, session: Uuid) {
        let view = self.mcp_view(session, "", View::Status);
        self.state.overlay = Overlay::Mcp(Box::new(view));
    }

    pub(super) fn show_mcp(&mut self, session: Uuid, query: String) {
        if let Err(reason) = self.check_workspace_owner(session) {
            self.state.push_notice(NoticeKind::Warning, reason);
            return;
        }
        if self.runner.is_cancelled() || self.mcp_runner_stale() {
            self.rebuild_runner();
        }
        self.state.overlay = Overlay::Mcp(Box::new(self.mcp_picker(session, &query)));
    }

    fn live_mcp_help(&self, menu: &Picker, index: usize) -> bool {
        if menu.status_only()
            || self.session_id != menu.session
            || self.state.workspace_root != self.runtime.workspace_root
            || !self.state.tab_idle()
            || self.active_job.is_some()
            || !self.primary_route_current()
            || self.active_clipboard.is_some()
            || menu.working
            || menu.ticket.is_some()
            || menu.index() != Some(index)
            || menu.selection().is_none_or(|row| row.issue.is_none())
        {
            return false;
        }
        let fresh = self.mcp_picker(menu.session, &menu.query);
        if fresh.route != menu.route || fresh.rows != menu.rows {
            return false;
        }
        self.reviewed_mcp_config()
    }

    // Only an explicit detail request checks registration on disk.
    // Do not connect, resolve auth or retry.
    pub(super) fn reviewed_mcp_config(&self) -> bool {
        opencode_integrations::config::load_config(&self.runtime.loaded.paths).is_ok_and(
            |current| {
                current.mcp_servers == self.runtime.loaded.config.mcp_servers
                    && current.permission_rules() == self.runtime.loaded.config.permission_rules()
            },
        )
    }

    /// Return only an explicitly requested, reviewed safe clipboard summary.
    /// No server string or failure text is part of the action payload.
    pub(super) fn take_mcp_help(&mut self, ticket: Uuid) -> Option<&'static str> {
        let Overlay::Mcp(menu) = &self.state.overlay else {
            return None;
        };
        let (requested, index, action) = menu.pending?;
        if requested != ticket {
            return None;
        }
        if !self.live_mcp_help(menu, index) {
            self.state.close_overlay();
            self.state.push_notice(
                NoticeKind::Warning,
                "MCP state changed. Reopen the server list.",
            );
            return None;
        }
        let empty = self.state.empty_help_draft();
        let Overlay::Mcp(menu) = &mut self.state.overlay else {
            return None;
        };
        menu.pending = None;
        let issue = menu.selection()?.issue?;
        if action == HelpAction::Inspect {
            if menu.diagnosis.is_none() && menu.painted == Some(index) {
                menu.diagnosis = Some(Diagnosis::new(index, issue));
                menu.painted = None;
            }
            return None;
        }
        let view = menu
            .diagnosis
            .as_mut()
            .filter(|v| v.row == index && v.issue == issue && v.ready())?;
        view.visible = false;
        match action {
            HelpAction::Copy => return Some(issue.summary()),
            HelpAction::Draft if empty => {
                let text = format!("{QUESTION}\n\n{}", issue.summary());
                self.state.close_overlay();
                self.state.suppress_repeat = true;
                self.state.composer.insert_str(&text);
            }
            HelpAction::Draft => view.notice = Some("Keep draft · clear first"),
            HelpAction::Inspect => {}
        }
        None
    }

    pub(super) async fn mcp_help(&mut self, ticket: Uuid) {
        let Some(text) = self.take_mcp_help(ticket) else {
            return;
        };
        let result = crate::tui::clipboard::send_reviewed(text).await;
        if let Overlay::Mcp(menu) = &mut self.state.overlay {
            if let Some(view) = &mut menu.diagnosis {
                view.notice = Some(if result.is_ok() {
                    "Copy requested"
                } else {
                    "Clipboard unavailable"
                });
            }
        }
    }

    pub(super) fn toggle_mcp(&mut self, ticket: Uuid) {
        let Overlay::Mcp(menu) = &self.state.overlay else {
            return;
        };
        if menu.ticket != Some(ticket) || menu.working {
            return;
        }
        let authorized = menu.reviewed(ticket, true)
            && !self.state.directory_blurred
            && menu.same_status_owner(&self.state);
        // Consume the frame on the first attempt, even if the identity is
        // stale. A later return to the same row cannot renew this request.
        let Overlay::Mcp(menu) = &mut self.state.overlay else {
            return;
        };
        menu.disarm_help();
        if !authorized {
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
        let fresh = self.mcp_picker(session, "");
        let matches = matches!(&old, Overlay::Mcp(menu) if fresh.route == menu.route && fresh.rows == menu.rows);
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
        if menu.status_only()
            || menu.ticket != Some(ticket)
            || !menu.working
            || menu.session != self.session_id
        {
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
