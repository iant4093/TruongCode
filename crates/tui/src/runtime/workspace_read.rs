//! Read dispatch shared by the CLI, TUI, desktop and delegated agents.

use opencode_tools::env_secrets::EnvSecretProvider;
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use opencode_core::{PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use opencode_storage::repository::SqliteRepository;
use opencode_tools::read::{instructions, ReadTool};
use serde_json::Value;
use uuid::Uuid;

pub(super) struct WorkspaceRead {
    repository: SqliteRepository,
    secrets: Arc<dyn EnvSecretProvider>,
    pages: opencode_tools::edit::ReadPages,
    skills: Option<Arc<crate::skills::LiveSkillTool>>,
    // Same-step reads finish before their combined result is persisted.
    claims: Mutex<VecDeque<(Uuid, Uuid, String)>>,
}

impl WorkspaceRead {
    pub(super) fn with_read_pages(mut self, pages: opencode_tools::edit::ReadPages) -> Self {
        self.pages = pages;
        self
    }
    pub(super) fn with_skills(mut self, skills: Arc<crate::skills::LiveSkillTool>) -> Self {
        self.skills = Some(skills);
        self
    }
    pub(super) fn new(repository: SqliteRepository, secrets: Arc<dyn EnvSecretProvider>) -> Self {
        Self {
            repository,
            secrets,
            pages: Default::default(),
            claims: Mutex::default(),
            skills: None,
        }
    }
}

#[async_trait]
impl Tool for WorkspaceRead {
    fn name(&self) -> &str {
        "read"
    }
    fn definition(&self) -> ToolDefinition {
        let mut def = ReadTool::for_agent().definition();
        def.description.push_str(" When the user asks about previous work, history://search lists recent workspace sessions or ranks matches from recent visible text. Read history://<UUID> for visible entries, newest first, or add query to search that session. For exact text from this chat before compaction, read or search history://earlier (no calls or subagents, one-time approval). Other history also requires permission. Use 1-based offset and limit 1–20. Prefer an anchor instead of offset to keep a stable position when the session changes.");
        def.description.push_str(" For an omitted long text line, set offset to its line number, column to 1 and omit limit. Follow the column shown to continue the same line.");
        def.description.push_str(" Read output://<UUID> to page a long tool result in this session using the suggested 1-based offset and column.");
        if self.skills.is_some() {
            def.description.push_str(" Read a skill:// path only from the skill tool in this request. Review is required. Use offset and column to continue.");
        }
        def.parameters["properties"]["subagents"] = serde_json::json!({"type":"boolean","description":"Only for history:// search or reads. Set true when the user requests prior worker conversations. Requires separate approval."});
        def.parameters["properties"]["calls"] = serde_json::json!({"type":"boolean","description":"Only for history://<UUID> without query. When the user asks about tool usage, include one-line tool categories alongside text. No arguments or results. Requires separate consent on each read."});
        def.parameters["properties"]["anchor"] = serde_json::json!({"type":"string","description":"history://<UUID> or history://earlier. Visible part UUID printed by history search or read. Use without offset."});
        def.parameters["properties"]["deep"] = serde_json::json!({"type":"boolean","description":"Only history://search with query. Set true for older visible text beyond 150 entries per session, with separate one-time approval. Follow returned limits and continuations."});
        def.parameters["properties"]["before_session"] = serde_json::json!({"type":"string","description":"Only history://search. Copy the continuation for older sessions from a result. Keep the same filters and reset offset. Later offsets page that batch."});
        def.parameters["properties"]["direction"] = serde_json::json!({"type":"string","enum":["around","before","after"],"description":"history://<UUID> or history://earlier. Around includes the anchor (default). Before reads older entries and after reads newer entries, excluding the anchor. After without an anchor starts at the oldest. Omit offset."});
        def.parameters["properties"]["column"] = serde_json::json!({"type":"integer","minimum":1,"description":"1-based character after redaction. For a text file, read one line at offset (omit limit or set 1). Also applies to the first output line, selected history anchor (around), or first returned entry"});
        def.parameters["properties"]["match"] = serde_json::json!({"type":"string","enum":["all","any","literal"],"description":"Only with a history query. Match all terms (default), any, or the whole literal substring including operators."});
        def.parameters["properties"]["sort"] = serde_json::json!({"type":"string","enum":["relevance","recent"],"description":"Only history://search. Relevance (default with a query) or newest matching message first. Listing uses update time."});
        def.parameters["properties"]["since"] = serde_json::json!({"type":"string","description":"History search or listing, inclusive ISO date or timestamp. Missing timezone means UTC. Example 2026-01-01."});
        def.parameters["properties"]["until"] = serde_json::json!({"type":"string","description":"History search or listing, inclusive ISO timestamp or full UTC date. Example 2026-02-01T12:00:00Z."});
        def.parameters["properties"]["query"] = serde_json::json!({"type":"string","description":"Optional for history://search, history://<UUID> and history://earlier (2–160 characters, up to 16 terms). All words must match one visible entry by default. Use double quotes for phrases, prefix* for word starts, uppercase AND, OR, NOT between terms. Single-session search scans visible entries in order. Page with anchor and direction before/after. Omit query to read a match by anchor and column."});
        def
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Read)
    }
    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        if args["path"].as_str().is_some_and(|path| {
            path.trim_start()
                .get(..8)
                .is_some_and(|prefix| prefix.replace('\\', "/").eq_ignore_ascii_case("skill://"))
        }) {
            let active = self.skills.as_ref().ok_or_else(|| {
                ToolError::InvalidInput("No active MCP skill. Use the skill tool first.".into())
            })?;
            return active.read_remote(args, ctx).await;
        }
        if args["path"]
            .as_str()
            .is_some_and(|p| p.starts_with("output://"))
        {
            return super::outputs::read(ctx, args, &self.repository, self.secrets.as_ref()).await;
        }
        if args["path"]
            .as_str()
            .is_some_and(|p| p.starts_with("history://"))
        {
            return super::history::execute(ctx, args, &self.repository, self.secrets.as_ref())
                .await;
        }
        if args.get("deep").is_some() {
            return Err(ToolError::InvalidInput(
                "Use deep only with a query on history://search.".into(),
            ));
        }
        if args.get("before_session").is_some() {
            return Err(ToolError::InvalidInput(
                "Use before_session only with history://search.".into(),
            ));
        }
        let mut output =
            ReadTool::execute_tracking_pages(args, ctx, self.secrets.as_ref(), Some(&self.pages))
                .await?;
        let mut prior: Option<HashSet<String>> = None;
        instructions::attach_from_workspace(ctx, &mut output, |tag| {
            let seen = prior.get_or_insert_with(|| {
                self.repository
                    .read_guidance_headers(ctx.session_id, instructions::HEADER)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|line| line.strip_prefix(instructions::HEADER)?.strip_suffix(']'))
                    .flat_map(|tags| tags.split(',').map(str::to_owned))
                    .collect()
            });
            if seen.contains(tag) {
                return false;
            }
            let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
            let key = (ctx.session_id, ctx.message_id, tag.to_owned());
            if claims.contains(&key) {
                return false;
            }
            if claims.len() >= 1024 {
                claims.pop_front();
            }
            claims.push_back(key);
            true
        })
        .await?;
        if output.metadata["lines_omitted"]
            .as_u64()
            .is_some_and(|count| count > 0)
        {
            use opencode_core::agent::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
            const TIP: &str = "[Read an omitted line with offset=<line number> and column=1.]\n";
            if output.content.len() + TIP.len() <= MAX_TOOL_OUTPUT_BYTES
                && output.content.lines().count() < MAX_TOOL_OUTPUT_LINES
            {
                output.content.push_str(TIP);
            }
        }
        Ok(output)
    }
}
