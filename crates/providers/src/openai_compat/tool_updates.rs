//! Direct Responses can add tools at a developer input boundary. Lower
//! once for both transports, before the socket compares the full prefix.
use super::{responses_patch, responses_socket, OpenAiCompatProvider};
use crate::tool_updates::Plan;
use opencode_core::CompletionRequest;
use serde_json::{json, Value};

fn boundary(item: &Value) -> bool {
    item["role"] == "user"
        || matches!(
            item["type"].as_str(),
            Some("function_call_output" | "custom_tool_call_output")
        )
}

impl OpenAiCompatProvider {
    pub(super) fn stage_tool_additions(
        &self,
        url: &str,
        req: &CompletionRequest,
        body: &mut Value,
    ) -> Option<Plan> {
        if self.provider_id != "openai"
            || url != responses_socket::ENDPOINT
            || self.config.base_url.trim_end_matches('/') != url
            || matches!(self.config.api_key.trim(), "" | "public")
            || !matches!(
                req.model_id.as_str(),
                "gpt-6.3-astra"
                    | "gpt-6.2-sol"
                    | "gpt-6.1-terra"
                    | "gpt-6-luna"
                    | "gpt-6-sol"
                    | "gpt-5.6"
            )
            || body["model"] != req.model_id
            || body["store"] != false
            || body.get("text").is_some()
            || body.get("previous_response_id").is_some()
        {
            return None;
        }
        let input = body["input"].as_array()?;
        let tools = body["tools"].as_array()?;
        // A newly selected editing suite can turn apply_patch from a custom
        // grammar into a regular function. Never reuse that prior prefix.
        if !boundary(input.last()?)
            || input.iter().any(|row| {
                matches!(
                    row["type"].as_str(),
                    Some("compaction" | "additional_tools")
                )
            })
            || tools.len() != req.tools.len()
            || tools.iter().zip(&req.tools).any(|(wire, tool)| {
                wire["name"] != tool.name
                    || if tool.name == responses_patch::NAME {
                        wire["type"] != "custom"
                    } else {
                        wire["type"] != "function"
                    }
            })
        {
            return None;
        }

        let plan = self.tool_history.prepare(req, input.len())?;
        if plan.additions.is_empty() {
            return Some(plan);
        }
        for add in &plan.additions {
            if !boundary(input.get(add.after.checked_sub(1)?)?)
                || input.get(add.after).is_some_and(|next| {
                    next["role"] != "assistant"
                        && !matches!(
                            next["type"].as_str(),
                            Some("reasoning" | "function_call" | "custom_tool_call")
                        )
                })
                || add.start == 0
                || add.start >= tools.len()
            {
                return None;
            }
        }

        if tools
            .iter()
            .enumerate()
            .any(|(i, t)| plan.inline(i) && t["type"] != "function")
        {
            return None;
        }
        plan.arrange(body["tools"].as_array_mut()?)?;
        // Move the converted wire values. No second conversion to strict
        // schemas and no custom patch grammar in the added function array.
        for add in plan.additions.iter().rev() {
            let additions = body["tools"].as_array_mut()?.split_off(add.start);
            let mut item = json!({"type":"additional_tools","role":"developer"});
            item["tools"] = Value::Array(additions);
            body["input"].as_array_mut()?.insert(add.after, item);
        }
        Some(plan)
    }
}

#[cfg(test)]
mod tests;
