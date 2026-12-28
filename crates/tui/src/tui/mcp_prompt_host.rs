//! Trusted prompt invocation. Read cached metadata locally, fetch only on
//! confirmation, and check the receiving chat again before a model turn.
use super::{Background, Host, Runtime, TurnSource};
use crate::tui::{
    editor,
    mcp_prompt::{self, Binding, Content, Invocation, Panel, Phase},
    palette::unsafe_character,
    state::{NoticeKind, Overlay},
};
use opencode_integrations::config::parse_reviewed_prompt_arguments;
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;
use zeroize::Zeroizing;

const STALE: &str = "The chat or prompt changed. Choose the prompt again. Your draft was kept.";
const PRIVATE: &str = "Credentials and control characters cannot be used in an MCP prompt.";
const INVALID: &str = "Use one line with positional values. Quote multi-word values or use two quotes for an empty value.";
const INVALID_QUOTE: &str = "Close each quoted argument and leave a space between values.";
const UNAVAILABLE: &str =
    "This MCP prompt is unavailable. Use /mcps to check the connected server.";
const RESULT_LIMIT: usize = 16 * 1024;
type Result<T> = std::result::Result<T, &'static str>;

pub(super) fn catalog(runtime: &Runtime) -> Vec<Binding> {
    let config = &runtime.loaded.config.mcp_servers;
    let servers = runtime.mcp.connected_servers();
    let safe =
        |text: &str| !text.is_empty() && text.len() <= 128 && !text.chars().any(unsafe_character);
    runtime
        .mcp
        .bound_prompts()
        .into_iter()
        .filter(|(_, info)| {
            config.contains_key(&info.server)
                && config.keys().filter(|s| s.trim() == info.server).count() == 1
                && servers.iter().filter(|s| *s == &info.server).count() == 1
                && safe(&info.server)
                && safe(&info.name)
                && safe(&info.command)
                && info.arguments.iter().all(|a| safe(&a.name))
        })
        .take(512)
        .map(|(connection, info)| Binding {
            connection,
            info: Arc::new(info),
        })
        .collect()
}

fn arguments(binding: &Binding, draft: &str) -> Result<BTreeMap<String, String>> {
    let (name, body) = mcp_prompt::command(draft).ok_or(STALE)?;
    if name != binding.info.command {
        return Err(STALE);
    }
    if draft.len() > 4096 || draft.chars().any(unsafe_character) {
        return Err(INVALID);
    }
    let parsed = parse_reviewed_prompt_arguments(body).ok_or(INVALID_QUOTE)?;
    let declared = &binding.info.arguments;
    if parsed.len() > declared.len() || declared.iter().skip(parsed.len()).any(|a| a.required) {
        return Err("Arguments do not match this prompt. Use Tab in /mcps to review the required and optional values.");
    }
    let mut args = BTreeMap::new();
    for (item, value) in declared.iter().zip(parsed) {
        if editor::sensitive_line(&item.name) || editor::sensitive_line(&value) {
            return Err(PRIVATE);
        }
        args.insert(item.name.clone(), value);
    }
    Ok(args)
}

pub(super) fn install_catalog(state: &mut crate::tui::state::AppState, runtime: &Runtime) -> bool {
    let overview = crate::tui::sidebar::McpOverview::capture(runtime);
    let changed = state.mcp_overview.as_ref() != Some(&overview);
    state.mcp_overview = Some(overview);
    state.install_mcp_prompts(catalog(runtime)) || changed
}

impl Host {
    pub(super) fn sync_prompt_catalog(&mut self) -> bool {
        install_catalog(&mut self.state, &self.runtime)
    }

    /// Input can win the race with a catalog refresh. Check the cached
    /// commands synchronously before inserting a selected prompt name.
    pub(super) fn refresh_prompt_choice(&mut self) -> bool {
        let Overlay::McpPrompt(menu) = &self.state.overlay else {
            return false;
        };
        if !matches!(menu.content, Content::Browse(_)) {
            return false;
        }
        if menu.session != self.session_id
            || self.state.workspace_root != self.runtime.workspace_root
        {
            self.state.close_overlay();
            self.state.suppress_repeat = true;
            return true;
        }
        self.state.install_mcp_prompts(catalog(&self.runtime))
    }

    fn validated_arguments(&self, request: &Invocation) -> Result<BTreeMap<String, String>> {
        if self.active_job.is_some()
            || self.turn_runner.is_some()
            || !self.state.tab_idle()
            || self.prompt_owner(request.owner.id).as_ref() != Some(&request.owner)
            || !self
                .state
                .tabs
                .find(request.owner.id)
                .is_some_and(|tab| tab.owns(&request.owner))
            || self.state.mode != request.owner.mode
            || self.runner.mode() != request.owner.mode
            || self.state.model_id != request.model
            || self.runtime.model.id != request.model
            || self.active_agent != request.agent
            || self.state.active_agent != request.agent
            || self.state.has_files()
            || self.state.composer.has_recall_draft()
            || self.state.composer.rejected_setup
            || self.state.composer.text() != request.draft.as_str()
            || self
                .state
                .composer
                .mcp_pin()
                .and_then(|p| p.binding.as_ref())
                != Some(&request.binding)
            || !catalog(&self.runtime).contains(&request.binding)
        {
            return Err(STALE);
        }
        let args = arguments(&request.binding, &request.draft)?;
        let mut values = vec![
            request.draft.as_str(),
            request.binding.info.server.as_str(),
            request.binding.info.name.as_str(),
        ];
        values.extend(args.values().map(String::as_str));
        self.check_excerpt_text(&values).map_err(|_| PRIVATE)?;
        Ok(args)
    }

    pub(super) fn review_mcp_prompt(&mut self, session: Uuid) {
        let make = || -> Result<Invocation> {
            let owner = self.check_workspace_owner(session)?;
            let binding = self
                .state
                .composer
                .mcp_pin()
                .and_then(|p| p.binding.clone())
                .ok_or(UNAVAILABLE)?;
            let mut request = Invocation {
                ticket: Uuid::new_v4(),
                owner,
                agent: self.active_agent.clone(),
                model: self.runtime.model.id.clone(),
                binding,
                draft: Zeroizing::new(self.state.composer.text()),
                supplied: 0,
                phase: Phase::Confirm,
            };
            request.supplied = self.validated_arguments(&request)?.len();
            Ok(request)
        };
        match make() {
            Ok(request) => {
                self.state.overlay = Overlay::McpPrompt(Box::new(Panel::new(
                    session,
                    self.state.transcript_epoch,
                    Content::Request(Box::new(request)),
                )))
            }
            Err(message) => self.state.push_notice(NoticeKind::Warning, message),
        }
    }

    fn reviewed_prompt(&self, ticket: Uuid, require_key: bool) -> Option<&Invocation> {
        let Overlay::McpPrompt(menu) = &self.state.overlay else {
            return None;
        };
        let Content::Request(request) = &menu.content else {
            return None;
        };
        (menu.session == self.session_id
            && menu.epoch == self.state.transcript_epoch
            && ticket == request.ticket
            && (!require_key || !self.state.directory_blurred && menu.confirmed()))
        .then_some(request)
    }

    fn fail_prompt(&mut self, message: &'static str) {
        self.state.close_overlay();
        self.state.suppress_repeat = true;
        self.state.push_notice(NoticeKind::Warning, message);
    }

    pub(super) fn fetch_mcp_prompt(&mut self, ticket: Uuid) {
        let Some(request) = self
            .reviewed_prompt(ticket, true)
            .filter(|r| r.phase == Phase::Confirm)
        else {
            return;
        };
        let args = match self.validated_arguments(request) {
            Ok(args) => args,
            Err(message) => return self.fail_prompt(message),
        };
        let binding = request.binding.clone();
        if let Overlay::McpPrompt(menu) = &mut self.state.overlay {
            menu.disarm();
            if let Content::Request(request) = &mut menu.content {
                request.phase = Phase::Loading;
            }
        }
        let manager = self.runtime.mcp.clone();
        let sender = self.bg_tx.clone();
        tokio::spawn(async move {
            let reply = manager
                .get_prompt_if_current(&binding.info, binding.connection, &args)
                .await
                .ok()
                .filter(|response| {
                    response.server == binding.info.server
                        && response.name == binding.info.name
                        && !response.truncated
                        && !response.text.trim().is_empty()
                        && response.text.len() <= RESULT_LIMIT
                })
                .map(|result| {
                    Zeroizing::new(
                        result
                            .submission_text()
                            .replace("\r\n", "\n")
                            .replace('\t', "    "),
                    )
                });
            let _ = sender.send(Background::McpPrompt { ticket, reply });
        });
    }

    fn safe_reply(&self, text: &str) -> Result<()> {
        if text.len() > RESULT_LIMIT || text.lines().count() > 512 {
            return Err("This MCP response is too long to review safely. No prompt was sent.");
        }
        if text.chars().any(|c| c != '\n' && unsafe_character(c))
            || text.lines().any(editor::sensitive_line)
            || self.check_excerpt_text(&[text]).is_err()
        {
            return Err(PRIVATE);
        }
        Ok(())
    }

    pub(super) fn finish_mcp_prompt(&mut self, ticket: Uuid, reply: Option<Zeroizing<String>>) {
        let Some(request) = self
            .reviewed_prompt(ticket, false)
            .filter(|r| r.phase == Phase::Loading)
        else {
            return;
        };
        if let Err(message) = self.validated_arguments(request) {
            return self.fail_prompt(message);
        }
        let Some(text) = reply else {
            return self.fail_prompt("MCP returned no complete prompt. Check the connection and response size. Your draft was kept.");
        };
        if let Err(message) = self.safe_reply(&text) {
            return self.fail_prompt(message);
        }
        if let Overlay::McpPrompt(menu) = &mut self.state.overlay {
            menu.top = 0;
            menu.disarm();
            if let Content::Request(request) = &mut menu.content {
                request.phase = Phase::Preview(text);
            }
        }
    }

    pub(super) fn send_mcp_prompt(&mut self, ticket: Uuid) {
        let Some(request) = self.reviewed_prompt(ticket, true) else {
            return;
        };
        let Phase::Preview(text) = &request.phase else {
            return;
        };
        if let Err(message) = self
            .validated_arguments(request)
            .and_then(|_| self.safe_reply(text))
        {
            return self.fail_prompt(message);
        }
        // This is a direct text turn. It must not reenter slash dispatch,
        // shell mode, file completion, template expansion, or draft history.
        let prompt = text.to_string();
        self.state.composer.clear();
        self.state.record_submission(&prompt);
        self.start_turn(prompt, TurnSource::Prompt);
    }
}
