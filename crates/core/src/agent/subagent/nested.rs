//! A General worker may request one more generation of read-only work.
//! This is deliberately a separate tool with no parent job registry,
//! background workers, resumable labels, model selection or role switching.

use super::super::delegation::ExploreBudget;
use super::*;
use std::sync::RwLock;

#[derive(Clone)]
pub(super) struct Leaf {
    pub(super) budget: Arc<ExploreBudget>,
    pub(super) max_steps: u32,
    pub(super) reserve_final_step: bool,
}

struct NestedExplore {
    reserve_final_step: bool,
    budget: Arc<ExploreBudget>,
    runtime: Arc<SubagentRuntime>,
    active: super::super::threads::ActiveChildren,
    caller: Uuid,
    workspace: PathBuf,
    mode: Arc<RwLock<AgentMode>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    #[serde(default = "explore_agent")]
    agent: String,
    prompt: String,
}

fn explore_agent() -> String {
    EXPLORE_AGENT.to_owned()
}

pub(super) fn revoked(ctx: &ToolContext) -> ToolError {
    if ctx.cancel.is_cancelled() {
        ToolError::Cancelled
    } else {
        ToolError::Other("General stopped because its parent left Build mode.".into())
    }
}

pub(super) fn grant(
    tool: &SubagentTool,
    task: &ChildTask,
    ctx: &ToolContext,
) -> Result<Option<Arc<ExploreBudget>>, ToolError> {
    if ctx.agent_mode != AgentMode::Build
        || task.agent != AgentTarget::General
        || task.model.is_some()
    {
        return Ok(None);
    }
    let budget = tool
        .delegation
        .lock()
        .as_ref()
        .filter(|turn| turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root)
        .and_then(|turn| turn.nested.clone());
    if budget.as_ref().is_some_and(|b| b.cancel.is_cancelled()) {
        return Err(revoked(ctx));
    }
    Ok(budget)
}

pub(super) fn install(tool: &SubagentTool, child: &mut AgentRunner, budget: Arc<ExploreBudget>) {
    if child.mode() != AgentMode::Build {
        return;
    }
    // Keep model additions and trusted host prompts intact. Replace only
    // the no-delegation sentence of the exact built-in General preamble.
    if let Some(suffix) = child
        .config
        .system_prompt
        .strip_prefix(DEFAULT_GENERAL_SYSTEM_PROMPT)
    {
        let prompt = DEFAULT_GENERAL_SYSTEM_PROMPT.replace(
            "and never spawn further subagents",
            "and use the subagent tool only for focused, read-only Explore research",
        );
        child.config.system_prompt = format!("{prompt}{suffix}");
    }
    child.config.tools.push(Arc::new(NestedExplore {
        reserve_final_step: child.reserve_final_step,
        budget,
        runtime: tool.runtime.clone(),
        active: tool.active_children.clone(),
        caller: child.config.session_id,
        workspace: child.config.workspace_root.clone(),
        mode: child.mode.clone(),
    }));
}

impl NestedExplore {
    fn validate_caller(&self, ctx: &ToolContext) -> Result<(), ToolError> {
        let build = self.mode.read().is_ok_and(|mode| *mode == AgentMode::Build);
        let in_workspace = || {
            let root = self.workspace.canonicalize().ok()?;
            let current = ctx.working_dir.canonicalize().ok()?;
            Some(current.starts_with(root))
        };
        if ctx.cancel.is_cancelled() || self.budget.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if !build
            || ctx.agent_mode != AgentMode::Build
            || ctx.session_id != self.caller
            || !self.active.contains(self.caller)
            || ctx.workspace_root != self.workspace
            || !Arc::ptr_eq(
                &ctx.permission_requester,
                &self.runtime.permission_requester,
            )
            || in_workspace() != Some(true)
        {
            return Err(ToolError::InvalidInput(
                "Nested Explore is unavailable in this context.".into(),
            ));
        }
        Ok(())
    }

    async fn explore(&self, args: Args, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.validate_caller(ctx)?;
        if args.agent != EXPLORE_AGENT || args.prompt.trim().is_empty() {
            return Err(ToolError::InvalidArguments(
                "Only Explore with a nonempty prompt is available.".into(),
            ));
        }
        // Bound permission requests as well as starts across all siblings.
        let max_steps = self.budget.reserve()?;
        ctx.check_permission_with_description(
            PermissionAction::Subagent,
            format!("{EXPLORE_AGENT}: {}", args.prompt),
            Some("General requests a fresh read-only Explore session.".into()),
        )
        .await?;
        self.validate_caller(ctx)?;

        // Reuse the ordinary child lifecycle without retaining a reference
        // back to the root's live job table (which can hold this runner).
        let launch = SubagentTool {
            runtime: self.runtime.clone(),
            active_children: self.active.clone(),
            delegation: Delegation::default(),
            resolver: None,
            threads: Arc::default(),
            leaf: Some(Leaf {
                reserve_final_step: self.reserve_final_step,
                budget: self.budget.clone(),
                max_steps,
            }),
        };
        let task = ChildTask {
            store: child_store(ctx, &self.runtime.store)?,
            effort: self.runtime.reasoning_effort,
            writer: None,
            agent: AgentTarget::Explore,
            description: None,
            model: None,
            requested: None,
            prompt: args.prompt,
        };
        launch
            .run_child(&task, ctx, None, None)
            .await
            .map(|(_, _, output)| output)
    }
}

#[async_trait]
impl Tool for NestedExplore {
    fn name(&self) -> &str {
        SUBAGENT_TOOL_NAME
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            SUBAGENT_TOOL_NAME,
            "Ask a fresh read-only Explore helper to investigate the same workspace and return a short summary. No writes, shell commands, background work, follow-ups or further delegation. All workers share a limited allowance.",
            json!({
                "type":"object",
                "properties":{
                    "agent":{"type":"string","enum":[EXPLORE_AGENT]},
                    "prompt":{"type":"string","minLength":1}
                },
                "required":["prompt"],
                "additionalProperties":false
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Subagent)
    }
    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let args: Args = serde_json::from_value(args).map_err(|_| {
            ToolError::InvalidArguments(
                "Only prompt and optional agent=explore are accepted for nested research.".into(),
            )
        })?;
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
            _ = self.budget.cancel.cancelled() => Err(ToolError::Cancelled),
            result = self.explore(args,ctx) => result,
        }
    }
}
