//! A completed child may be resumed on another model or role only after
//! reviewing the exact transcript owner, new permissions and destination.
use super::{unavailable_thread, ChildTask, SubagentTool};
use crate::agent::{ChildRouteReview, ChildThreadRequest};
use crate::{AgentMode, PermissionAction, ToolContext, ToolError};
use uuid::Uuid;

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && !s.contains("://")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-#:/@+".contains(&b))
}

impl SubagentTool {
    pub(super) async fn review_worker(
        &self,
        ctx: &ToolContext,
        task: &ChildTask,
        label: &str,
        id: Uuid,
        background: bool,
    ) -> Result<Option<ChildRouteReview>, ToolError> {
        let Some(host) = &self.resolver else {
            return Ok(None);
        };
        let route = self.child_route(task)?;
        let request = ChildThreadRequest {
            label,
            agent: task.agent.name(),
            requested: task.requested.as_deref(),
            resume: true,
            expected: Some(id),
            route: &route,
            review: None,
        };
        let Some(review) = host.review_route(ctx, &request)? else {
            return Ok(None);
        };
        if ctx.agent_mode!=AgentMode::Build || ctx.cancel.is_cancelled() ||
           ![request.agent,&review.agent,&route.provider].into_iter().all(identifier)
           || !crate::agent::ChildModel::valid_route_id(&review.model_id)
           || !crate::agent::ChildModel::valid_route_id(&route.model_id)
           || task.prompt.len()>4096 || task.prompt.chars().any(|c|
              (c.is_control() && !matches!(c,'\n'|'\t'|'\r')) || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')){
            return Err(unavailable_thread());
        }
        let models = self
            .runtime
            .models
            .as_ref()
            .ok_or_else(unavailable_thread)?;
        let kind = if background {
            "background"
        } else {
            "foreground"
        };
        let mode = if route.mode == AgentMode::Build {
            "Build · can change files"
        } else {
            "Explore · read only"
        };
        let effort = route.effort.map_or("default", |e| e.as_str());
        let details=format!(
            "Continue worker {label} ({id}) in the {kind}.\nPrevious agent {} · model {} · {}\nNew agent {} · provider {} · model {} · effort {effort}\n{mode}\nThis sends the worker’s saved conversation, including tool results, to the selected provider for a billed turn. Later follow-ups use the new destination.\nTask {}",
            review.agent, review.model_id, review.mode.as_str(), request.agent,
            route.provider,route.model_id,serde_json::Value::String(task.prompt.clone())
        );
        let description = models
            .review_description(&route, &details, &task.prompt)
            .ok_or_else(unavailable_thread)?;
        ctx.check_permission_with_description(
            PermissionAction::Subagent,
            format!("session://worker_route/{id}"),
            Some(description.clone()),
        )
        .await?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        // Re-read the credential guard before claiming the exact revision.
        if models
            .review_description(&route, &details, &task.prompt)
            .as_ref()
            != Some(&description)
        {
            return Err(unavailable_thread());
        }
        Ok(Some(review))
    }
}
