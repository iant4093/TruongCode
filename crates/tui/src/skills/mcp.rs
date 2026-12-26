//! Remote skills are a separate, opt-in namespace. Keep discovery inert.
//! No metadata can invoke a tool, grant access or install a local skill.

mod activation;
mod catalog;
mod policy;

#[cfg(test)]
mod tests;

use super::*;
use opencode_integrations::{
    config::{load_config, LoadedConfig, McpServerConfig},
    mcp::{
        skills::{listed_ids, McpSkill},
        McpManager, McpSkillBinding, McpSkillSource,
    },
};
use opencode_storage::repository::{mcp_skill_header, SqliteRepository};
pub(crate) use policy::TextGuard;
use policy::{eligible, permitted, registration};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::VecDeque,
    fmt,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

struct Source {
    origin: McpSkillSource,
    config: McpServerConfig,
}

pub(super) struct Remote {
    paths: ConfigPaths,
    manager: McpManager,
    repository: SqliteRepository,
    sources: BTreeMap<String, Source>,
    listed: BTreeMap<String, McpSkillBinding>,
    // Issued after a reviewed, verified root. A tool shared with an agent
    // for another session can never use the parent's virtual paths.
    active: Mutex<VecDeque<Activation>>,
}

impl fmt::Debug for Remote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Remote")
            .field("sources", &self.sources.len())
            .field("listed", &self.listed.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
struct Activation {
    session: Uuid,
    token: Uuid,
    id: String,
    skill: McpSkillBinding,
    next: Option<usize>,
}

fn stale() -> ToolError {
    ToolError::InvalidInput(
        "MCP skill or source is unavailable or changed. Reload the skill from the current server."
            .into(),
    )
}
fn private() -> ToolError {
    ToolError::InvalidInput(
        "MCP skill data could not be checked for private values or unsafe text.".into(),
    )
}
fn invalid() -> ToolError {
    ToolError::InvalidInput(
        "Use an exact MCP skill ID or a current virtual path returned by the skill tool.".into(),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Load {
    id: String,
    #[serde(default)]
    files: bool,
    cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    path: String,
    offset: Option<usize>,
    limit: Option<usize>,
    column: Option<usize>,
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, ToolError> {
    if !args.is_object() {
        return Err(ToolError::InvalidArguments(
            "Invalid arguments: expected an object".to_owned(),
        ));
    }
    serde_json::from_value(args)
        .map_err(|e| ToolError::InvalidArguments(format!("Invalid arguments: {e}")))
}

impl Remote {
    pub(super) async fn load(
        &self,
        args: Value,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let Load { id, cursor, files } = parse(args)?;
        let id = self.key(&id);
        let (active, offset) = match cursor {
            Some(cursor) => {
                let (token, offset) = cursor.split_once('.').ok_or_else(invalid)?;
                let active = self.activation(ctx, token)?;
                let skill = active.skill.entry();
                if files || (id != active.id && id != format!("{}:{}", skill.server(), skill.uri()))
                {
                    return Err(invalid());
                }
                let index = offset.parse::<usize>().map_err(|_| invalid())?;
                if active.next != Some(index) || index == 0 || index.to_string() != offset {
                    return Err(invalid());
                }
                (active, index)
            }
            None => {
                let (id, skill) = self.resolve(id, ctx).await?;
                (
                    Activation {
                        session: ctx.session_id,
                        token: Uuid::new_v4(),
                        id,
                        skill,
                        next: None,
                    },
                    0,
                )
            }
        };
        self.instructions(ctx, active, offset, files).await
    }

    pub(super) async fn read(
        &self,
        args: Value,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let Read {
            path,
            offset,
            limit,
            column,
        } = parse(args)?;
        let (id, rest) = path
            .strip_prefix("skill://")
            .and_then(|s| s.split_once('/'))
            .ok_or_else(invalid)?;
        let (token, file) = rest.split_once('/').ok_or_else(invalid)?;
        let active = self.activation(ctx, token)?;
        if id != active.id {
            return Err(invalid());
        }
        self.support(ctx, &active, file, offset, limit, column)
            .await
    }
}
