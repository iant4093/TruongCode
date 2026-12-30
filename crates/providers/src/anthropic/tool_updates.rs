//! Preserve the prefix on supported Claude Messages routes. Inline
//! definitions are supplied only at an unambiguous user/result boundary.
use std::borrow::Cow;

use super::{AnthropicProvider, PreparedRequest, WireBlock, WireMessage, WireTool, EPHEMERAL};
use crate::tool_updates::Plan;
use opencode_core::{CompletionRequest, PromptCacheBreakpoint};

const INLINE_BETA: &str = "inline-tools-2026-09-15";

#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct InlineDefinition {
    #[serde(rename = "type")]
    kind: &'static str,
    definition: WireTool,
}

impl PreparedRequest {
    // Re-evaluate on each build. A thinking binding repair can change
    // the independent thinking beta between HTTP attempts.
    pub(super) fn betas(&self) -> Option<Cow<'static, str>> {
        if !self.body.messages.iter().any(|m| m.role == "system") {
            return self.beta_header.map(Cow::Borrowed);
        }
        Some(match self.beta_header {
            Some(base) => Cow::Owned(format!("{base},{INLINE_BETA}")),
            None => Cow::Borrowed(INLINE_BETA),
        })
    }
}

impl AnthropicProvider {
    pub(super) fn stage_tool_additions(
        &self,
        req: &CompletionRequest,
        prepared: &mut PreparedRequest,
    ) -> Option<Plan> {
        if !self.is_direct()
            || !matches!(
                req.model_id.as_str(),
                "claude-fable-5-2"
                    | "claude-opus-5-6"
                    | "claude-sonnet-5-6"
                    | "claude-opus-5-5"
                    | "claude-sonnet-5-5"
                    | "claude-haiku-5-5"
            )
        {
            return None;
        }
        let body = &mut prepared.body;
        if body.output_config.as_ref().is_some_and(|options|options.format.is_some())
            || req.prompt_cache_breakpoints.iter().any(|bp|matches!(bp,PromptCacheBreakpoint::Tool{index} if index.checked_add(1)!=Some(body.tools.len())))
            || body.messages.last()?.role!="user"
        {
            return None;
        }
        let plan = self.tool_history.prepare(req, body.messages.len())?;
        if plan.additions.is_empty() {
            return Some(plan);
        }

        // Check every position before mutating anything. The converter
        // merges adjacent turns and skips empty blocks.
        for add in &plan.additions {
            if body.messages.get(add.after.checked_sub(1)?)?.role != "user"
                || body
                    .messages
                    .get(add.after)
                    .is_some_and(|m| m.role != "assistant")
                || add.start == 0
                || add.start >= body.tools.len()
            {
                return None;
            }
        }
        let cached = body.tools.last()?.cache_control.is_some();
        plan.arrange(&mut body.tools)?;
        for add in plan.additions.iter().rev() {
            let content = body
                .tools
                .split_off(add.start)
                .into_iter()
                .map(|mut definition| {
                    definition.cache_control = None;
                    WireBlock::ToolAddition {
                        tool: Box::new(InlineDefinition {
                            kind: "tool_definition",
                            definition,
                        }),
                    }
                })
                .collect();
            body.messages.insert(
                add.after,
                WireMessage {
                    role: "system",
                    content,
                },
            );
        }
        // Keep the single standard tool breakpoint on the original
        // final declaration. Do not spend a breakpoint per addition.
        if cached {
            if let Some(last) = body.tools.last_mut() {
                last.cache_control = Some(EPHEMERAL);
            }
        }
        prepared.private = true;
        Some(plan)
    }
}

#[cfg(test)]
mod tests;
