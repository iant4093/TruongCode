//! Check both the normal skill ACL and resource ACL before the one-time
//! operation. Denials apply to every route to the same literal identity.
use super::*;
use opencode_core::{agent::TaskTextCheck, secret_redaction::Redactor};

pub(crate) struct TextGuard {
    allowed: TaskTextCheck,
    settings: Redactor,
}

impl TextGuard {
    pub(crate) fn new<'a>(
        paths: &ConfigPaths,
        servers: impl IntoIterator<Item = &'a McpServerConfig>,
    ) -> Option<Self> {
        let allowed = crate::runtime::reference_text_check(paths)?;
        let settings = Redactor::new(servers.into_iter().flat_map(|server| {
            server
                .env
                .values()
                .map(String::as_str)
                .chain(server.headers.values().flat_map(|value| {
                    std::iter::once(value.as_str()).chain(value.split_once(' ').map(|(_, v)| v))
                }))
                .chain(
                    server
                        .oauth_config()
                        .and_then(|oauth| oauth.client_secret.as_deref()),
                )
        }));
        Some(Self { allowed, settings })
    }

    pub(crate) fn allows(&self, text: &str) -> bool {
        (self.allowed)(text) && (!self.settings.is_active() || self.settings.redact(text) == text)
    }
}

pub(super) fn registration<'a>(
    servers: &'a BTreeMap<String, McpServerConfig>,
    name: &str,
) -> Option<&'a McpServerConfig> {
    let row = servers.get(name)?;
    (row.enabled
        && row.skills
        && row.name == name
        && mcp_skill_header(name).is_some()
        && !servers.keys().any(|key| key != name && key.trim() == name))
    .then_some(row)
}

pub(super) fn permitted(policy: &dyn PermissionRequester, target: &str) -> bool {
    !policy.is_explicitly_denied(PermissionAction::Read, target)
}

pub(super) fn eligible(policy: &dyn PermissionRequester, id: &str, skill: &McpSkill) -> bool {
    let server = skill.server();
    let uri = skill.uri();
    let version = skill.version();
    [
        format!("skill:{id}"),
        format!("skill:{id}@{version}"),
        format!("skill:{server}:{uri}"),
        format!("skill:{server}:{uri}@{version}"),
        format!("mcp resource: {server}:{uri}"),
        format!("mcp resource: {uri}"),
        format!("mcp-skill://load/{server}/{id}/{uri}@{version}"),
    ]
    .iter()
    .all(|target| permitted(policy, target))
}

impl Remote {
    // Reopen the trusted stores before each interaction, including
    // after the user has been at a permission dialog for a long time.
    pub(super) fn check(&self, source: &McpSkillSource) -> Result<TextGuard, ToolError> {
        let name = source.server();
        let current = load_config(&self.paths).map_err(|_| stale())?;
        let server = registration(&current.mcp_servers, name).ok_or_else(stale)?;
        if self
            .sources
            .get(name)
            .is_none_or(|row| row.origin != *source || &row.config != server)
            || !self.manager.current_skill_source(source)
        {
            return Err(stale());
        }
        TextGuard::new(&self.paths, current.mcp_servers.values()).ok_or_else(private)
    }

    pub(super) fn previous(&self, ctx: &ToolContext) -> Result<Vec<String>, ToolError> {
        self.repository
            .mcp_skill_sources(ctx.session_id)
            .map_err(|_| stale())
    }

    pub(super) async fn review(
        &self,
        ctx: &ToolContext,
        origin: &McpSkillSource,
        target: String,
    ) -> Result<(), ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let previous = self.previous(ctx)?;
        let sources = previous.join(",");
        // An earlier skill may have requested a different server. Include
        // the complete set in the same explicit, non-reusable review.
        let review = if previous.iter().any(|source| source != origin.server()) {
            format!("{target}/requested-from/{sources}")
        } else {
            target.clone()
        };
        if !self.check(origin)?.allows(&review) {
            return Err(private());
        }
        let policy = ctx.permission_requester.as_ref();
        if !permitted(policy, &target) {
            return Err(ToolError::PermissionDenied {
                action: PermissionAction::Read,
                target,
            });
        }
        tokio::select! {
            biased;
            _=ctx.cancel.cancelled()=>return Err(ToolError::Cancelled),
            result=ctx.check_permission(PermissionAction::Read,&review)=>result?,
        }
        if self.previous(ctx)? != previous
            || !permitted(policy, &target)
            || !permitted(policy, &review)
        {
            return Err(stale());
        }
        if !self.check(origin)?.allows(&review) {
            return Err(private());
        }
        Ok(())
    }
}
