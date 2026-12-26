//! Resolve only previously established direct workers. Never look up an
//! arbitrary session, and never replace a failed selector with a fresh job.

use super::{Action, Job, SubagentArgs, SubagentTool};
use crate::{ToolContext, ToolError};
use serde::{de::Error, Deserialize, Deserializer};
use uuid::Uuid;

pub(super) fn parse_id<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Uuid>, D::Error> {
    let value = String::deserialize(de)?;
    Uuid::parse_str(&value)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == value)
        .map(Some)
        .ok_or_else(|| D::Error::custom("sessionID must be a canonical worker UUID"))
}

fn unavailable() -> ToolError {
    ToolError::InvalidInput("Worker unavailable. Use a current sessionID from action=list with include_session_ids=true, and keep the same agent and explicit model.".into())
}

impl SubagentTool {
    pub(super) fn route_session(
        &self,
        args: &mut SubagentArgs,
        ctx: &ToolContext,
    ) -> Result<Option<Job>, ToolError> {
        let Some(id) = args.session_id else {
            return Ok(None);
        };
        if args.thread.is_some()
            || args.ids.is_some()
            || args.resume
            || args.include_shells
            || matches!(args.action, Action::List | Action::Models)
        {
            return Err(ToolError::InvalidArguments(
                "Use sessionID alone to select a worker for run, wait, steer or cancel.".into(),
            ));
        }
        if let Some((label, job)) = self.delegation.session_job(ctx, id) {
            if args.action == Action::Run {
                if args.agent.as_ref().is_some_and(|agent| agent != &job.role)
                    || args
                        .model
                        .as_deref()
                        .is_some_and(|model| !job.matches_model(model))
                    || (args.allow_writes && !args.background)
                    || (args.notify_parent && (!args.background || !job.notify_parent))
                {
                    return Err(unavailable());
                }
                // Steering always goes through the existing job's permission
                // and mode checks. Repeating a launch may neither rename
                // the worker nor change its result delivery while it runs.
                args.agent = None;
                args.model = None;
                args.description = None;
                args.background = false;
                args.notify_parent = false;
                args.allow_writes = false;
                args.action = Action::Steer;
            }
            args.thread = Some(label);
            return Ok(Some(job));
        }
        if args.action != Action::Run {
            return Err(unavailable());
        }
        let route = self
            .completed(ctx)?
            .into_iter()
            .find(|child| child.session_id == id)
            .ok_or_else(unavailable)?;
        // A running worker above never changes roles. For a collected
        // worker, an explicit role selects that role's default model unless
        // the user requested an override. Only a persistent host can review
        // and atomically commit a change to an existing destination.
        let changed = args.agent.as_ref().is_some_and(|name| name != &route.agent);
        if self.resolver.is_none()
            && (changed
                || args
                    .model
                    .as_ref()
                    .is_some_and(|name| Some(name) != route.model.as_ref()))
        {
            return Err(unavailable());
        }
        if !changed {
            args.agent = Some(route.agent);
            if args.model.is_none() {
                args.model = route.model;
            }
        }
        args.description = None;
        args.thread = Some(route.label);
        args.resume = true;
        Ok(None)
    }
}
