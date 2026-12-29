//! Typed MCP client operations on top of a JSON-RPC transport.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{json, Value};

use super::limits::{
    MAX_CURSOR_CHARS, MAX_LIST_PAGES, MAX_PROMPTS_PER_SERVER, MAX_RESOURCES_PER_SERVER,
    MAX_RESOURCE_TEMPLATES_PER_SERVER,
};
use super::prompts::{self, McpPromptInfo, McpPromptResult};
use super::protocol::{self, McpToolDescriptor};
use super::resources::{self, McpResourceInfo, McpResourceTemplateInfo};
use super::transport::{RpcTransport, SessionBinding};
use super::{modern, McpError, McpTransport, MCP_PROTOCOL_VERSION, MODERN_PROTOCOL_VERSION};

const MAX_TOOL_PAGES: usize = 64;
const SKILLS: &str = "io.modelcontextprotocol/skills";

fn negotiated_skills(enabled: bool, capabilities: &serde_json::Map<String, Value>) -> bool {
    enabled
        && capabilities.get("resources").is_some_and(Value::is_object)
        && capabilities
            .get("extensions")
            .and_then(|extensions| extensions.get(SKILLS))
            .is_some_and(|extension| {
                extension.is_object()
                    && extension.get("directoryRead").is_none_or(Value::is_boolean)
            })
}

// Parsing normally collapses duplicate rows. HTTP session recovery must
// distinguish a genuinely unique wire destination from a name collision.
fn ambiguous<'a>(items: &'a [Value], field: &str) -> BTreeSet<&'a str> {
    // Some servers repeat the same row on overlapping pages. Only
    // conflicting declarations leave a wire target underdetermined.
    let mut seen = BTreeMap::new();
    items
        .iter()
        .filter_map(|row| {
            let key = row.get(field)?.as_str()?;
            let previous = seen.insert(key, row)?;
            (previous != row).then_some(key)
        })
        .collect()
}

/// Prompt/resource capabilities advertised by the server in its `initialize` result.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ServerCapabilities {
    pub(crate) tools: bool,
    pub(crate) events: bool,
    pub(crate) prompts: bool,
    pub(crate) resources: bool,
    pub(crate) skills: bool,
}

/// Parsed `initialize` outcome: negotiated protocol, optional instructions and capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InitializeOutcome {
    pub(crate) protocol_version: String,
    // Detect a changed gateway or server even if its exposed tools coincide.
    pub(super) identity: Option<[u8; 32]>,
    pub(super) advertised_tools: bool,
    pub(crate) instructions: Option<String>,
    pub(crate) capabilities: ServerCapabilities,
}

/// One initialized MCP session bound to a single server.
pub(crate) struct McpClient {
    pub(super) catalog: super::manager::ToolCatalog,
    progress: Arc<super::progress::Registry>,
    pub(super) app_views: Option<Arc<super::app_views::Store>>,
    server: String,
    transport: Arc<dyn RpcTransport>,
    pub(super) transport_kind: McpTransport,
    // Keep only the effective timing policy. Credentials and command-line
    // arguments must not be retained for later requests or catalog refreshes.
    pub(super) timeouts: super::McpTimeouts,
    modern: bool,
    // A remembered event grant must not transfer to a replacement connection
    // with a reused name, nor provide an offline oracle for private arguments.
    event_review_key: std::sync::OnceLock<ring::hmac::Key>,
    // A gateway may forward tool metadata without forwarding resources.
    // The negotiated capability, not a nonempty resources/list, grants
    // access to private views, which need not appear in the public list.
    app_resources: std::sync::OnceLock<u64>,
    skills: bool,
    skill_generation: std::sync::OnceLock<u64>,
}

impl McpClient {
    pub(super) fn session_generation(&self) -> u64 {
        self.transport.session_generation()
    }

    pub(super) fn skills_enabled(&self) -> bool {
        self.skills
    }

    pub(super) fn supports_skills(&self, generation: u64) -> bool {
        self.skill_generation.get() == Some(&generation) && self.session_generation() == generation
    }

    pub(super) fn advertised_app_resources(&self) -> bool {
        self.app_resources.get().is_some()
    }

    pub(super) fn supports_app_view(&self, generation: u64) -> bool {
        self.app_resources.get().is_some_and(|initial| {
            *initial == generation || self.transport.renewed_app_resources() == Some(generation)
        })
    }

    pub(super) fn new(
        server: String,
        transport: Arc<dyn RpcTransport>,
        config: &super::McpServerConfig,
        modern: bool,
        app_views: Option<Arc<super::app_views::Store>>,
        progress: Arc<super::progress::Registry>,
        catalog: super::manager::ToolCatalog,
    ) -> Self {
        Self {
            catalog,
            app_views,
            progress,
            server,
            transport,
            transport_kind: config.transport,
            timeouts: config.timeout,
            modern,
            event_review_key: std::sync::OnceLock::new(),
            app_resources: std::sync::OnceLock::new(),
            skills: config.skills,
            skill_generation: std::sync::OnceLock::new(),
        }
    }

    pub(super) async fn request(
        &self,
        method: &str,
        params: Value,
        schema: Option<&Value>,
    ) -> Result<Value, McpError> {
        let skill_request = matches!(method, "skills/list" | "skills/get");
        let generation = self.session_generation();
        if skill_request && !self.supports_skills(generation) {
            return Err(McpError::Protocol(
                "MCP Skills unavailable on this connection".into(),
            ));
        }
        let result = self.send(method, params, schema, None, None, None).await?;
        if skill_request && !self.supports_skills(generation) {
            return Err(McpError::Protocol("MCP Skills session expired".into()));
        }
        Ok(result)
    }

    async fn send(
        &self,
        method: &str,
        params: Value,
        schema: Option<&Value>,
        forms: Option<(&dyn super::McpFormHandler, uuid::Uuid)>,
        progress: Option<super::progress::Lease<'_>>,
        binding: Option<SessionBinding>,
    ) -> Result<Value, McpError> {
        let mut params = if self.modern {
            modern::params(params)
        } else {
            params
        };
        let capabilities = if self.modern {
            Some(&mut params["_meta"]["io.modelcontextprotocol/clientCapabilities"])
        } else if method == "initialize" {
            Some(&mut params["capabilities"])
        } else {
            None
        };
        if let Some(capabilities) = capabilities {
            if self.app_views.is_some() {
                super::app_views::advertise(capabilities);
            }
            if self.skills {
                capabilities["extensions"][SKILLS] = json!({});
            }
        }
        let interactive = self.modern
            && method == "tools/call"
            && forms.is_some_and(|(host, _)| host.accepts_forms());
        if interactive {
            params["_meta"]["io.modelcontextprotocol/clientCapabilities"]["elicitation"] =
                json!({"form": {}});
        }
        if let Some(lease) = &progress {
            params["_meta"]["progressToken"] = Value::String(lease.token());
        }
        let result = match binding {
            Some(binding) => {
                self.transport
                    .request_bound(method, params, schema, binding)
                    .await?
            }
            None => self.transport.request(method, Some(params), schema).await?,
        };
        drop(progress);
        // A legacy result may carry arbitrary extension fields. It must
        // never opt itself into an interactive, replayable tool call.
        if result.get("resultType").is_some_and(|kind| {
            if kind == "input_required" {
                !interactive
            } else {
                self.modern && kind != "complete"
            }
        }) {
            if let Some((host, owner)) = forms {
                if method == "tools/call" && super::forms::requested_input(&result) {
                    host.input_rejected(owner);
                }
            }
            return Err(McpError::Protocol(format!(
                "MCP {method} requires an unsupported additional interaction"
            )));
        }
        Ok(result)
    }

    /// Discover a self-contained server or initialize a legacy session.
    ///
    /// Captures the optional `instructions` string (trimmed, 8 KiB cap) and whether the
    /// server advertises the `prompts` / `resources` capabilities. Servers that omit
    /// `capabilities` are treated as tools-only.
    pub(crate) async fn initialize(self: &Arc<Self>) -> Result<InitializeOutcome, McpError> {
        let result = if self.modern {
            let discovery = self.request("server/discover", json!({}), None).await?;
            modern::check_discovery(&discovery)?;
            discovery
        } else {
            self.request("initialize", protocol::initialize_params(), None)
                .await?
        };
        let initialized = self.parse_initialization(&result)?;
        let capabilities = initialized.capabilities;
        let generation = self.session_generation();
        if !self.modern {
            self.transport
                .notify("notifications/initialized", None)
                .await?;
        }
        if capabilities.skills {
            if generation != self.session_generation() {
                return Err(McpError::Protocol(
                    "MCP Skills session changed during initialization".into(),
                ));
            }
            let _ = self.skill_generation.set(generation);
        }
        if capabilities.resources {
            let _ = self.app_resources.set(self.session_generation());
        }
        if !self.modern {
            self.transport
                .register(Arc::downgrade(self), initialized.clone());
        }
        Ok(initialized)
    }

    pub(super) fn parse_initialization(
        &self,
        result: &Value,
    ) -> Result<InitializeOutcome, McpError> {
        let Some(object) = result.as_object() else {
            return Err(McpError::Protocol(format!(
                "MCP server `{}` returned a non-object initialize result",
                self.server
            )));
        };
        let negotiated = if self.modern {
            MODERN_PROTOCOL_VERSION
        } else {
            object
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(MCP_PROTOCOL_VERSION)
        }
        .to_owned();
        let instructions =
            prompts::bound_instructions(object.get("instructions").and_then(Value::as_str));
        let capabilities = match object.get("capabilities").and_then(Value::as_object) {
            Some(capabilities) => ServerCapabilities {
                tools: !self.modern || capabilities.get("tools").is_some_and(Value::is_object),
                events: self.modern
                    && capabilities
                        .get("extensions")
                        .and_then(|v| v.get(modern::EVENTS))
                        .is_some_and(Value::is_object),
                prompts: capabilities.get("prompts").is_some_and(Value::is_object),
                resources: capabilities.get("resources").is_some_and(Value::is_object),
                skills: negotiated_skills(self.skills, capabilities),
            },
            None => ServerCapabilities {
                tools: true,
                ..ServerCapabilities::default()
            },
        };
        let identity = object.get("serverInfo").map(|info| {
            use ring::digest::{digest, SHA256};
            let mut bytes = [0; 32];
            bytes.copy_from_slice(digest(&SHA256, info.to_string().as_bytes()).as_ref());
            bytes
        });
        Ok(InitializeOutcome {
            protocol_version: negotiated,
            identity,
            advertised_tools: result["capabilities"]["tools"].is_object(),
            instructions,
            capabilities,
        })
    }

    pub(super) async fn list_events(
        &self,
        filter: super::events::Delivery,
    ) -> Result<super::events::EventCatalog, McpError> {
        let (types, incomplete) = self
            .paginate_bounded("events/list", "events", 8, super::events::MAX_TYPES + 1)
            .await?;
        super::events::EventCatalog::parse(&self.server, &types, filter, incomplete)
    }

    pub(super) fn event_binding(&self, review: &[u8]) -> String {
        let key = self.event_review_key.get_or_init(|| {
            ring::hmac::Key::new(ring::hmac::HMAC_SHA256, uuid::Uuid::new_v4().as_bytes())
        });
        let tag = ring::hmac::sign(key, review);
        opencode_core::encode_base64(tag.as_ref())
            .replace('/', "_")
            .replace('+', "-")
            .trim_end_matches('=')
            .to_owned()
    }

    pub(super) async fn poll_events(
        &self,
        params: Value,
        schema: &Value,
    ) -> Result<Value, McpError> {
        if !self.modern {
            return Err(McpError::Protocol(
                "MCP events require a modern connection".into(),
            ));
        }
        self.request("events/poll", params, Some(schema)).await
    }

    /// Fetch every tool from `tools/list`, following `nextCursor` pagination.
    pub(crate) async fn list_tools(&self) -> Result<Vec<McpToolDescriptor>, McpError> {
        self.collect_tools(SessionBinding::Catalog(self.session_generation()))
            .await
    }

    pub(super) async fn discover_tools(&self) -> Result<Vec<McpToolDescriptor>, McpError> {
        self.collect_tools(SessionBinding::Discovery(self.session_generation()))
            .await
    }

    async fn collect_tools(
        &self,
        mut binding: SessionBinding,
    ) -> Result<Vec<McpToolDescriptor>, McpError> {
        let mut tools = Vec::new();
        let mut hidden = BTreeSet::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors: Vec<String> = Vec::new();
        for _ in 0..MAX_TOOL_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let result = self
                .send("tools/list", params, None, None, None, Some(binding))
                .await?;
            if matches!(binding, SessionBinding::Discovery(_)) {
                // Discovery can recover before page one, but no continuation
                // may transfer an opaque cursor to another session.
                binding = SessionBinding::Catalog(self.session_generation());
            }
            let page = protocol::parse_tools_page(&result)?;
            hidden.extend(page.hidden);
            tools.extend(page.tools.into_iter().filter(|tool| {
                if !self.modern || modern::valid_schema(&tool.input_schema) {
                    return true;
                }
                hidden.insert(tool.name.clone());
                tracing::warn!(server = %self.server, "invalid MCP routing schema, skipping tool");
                false
            }));
            match page.next_cursor {
                Some(next) => {
                    if seen_cursors.iter().any(|seen| seen == &next) {
                        return Err(McpError::Protocol(format!(
                            "MCP server `{}` repeated a tools/list cursor",
                            self.server
                        )));
                    }
                    seen_cursors.push(next.clone());
                    cursor = Some(next);
                }
                None => {
                    // tools/call carries only a name. Do not let a duplicate
                    // public entry bypass an app-only one on another page.
                    tools.retain(|tool| !hidden.contains(&tool.name));
                    let mut names = BTreeSet::new();
                    let mut ambiguous = BTreeSet::new();
                    for tool in &tools {
                        if !names.insert(tool.name.as_str()) {
                            ambiguous.insert(tool.name.clone());
                        }
                    }
                    for tool in &mut tools {
                        tool.plain &= !ambiguous.contains(&tool.name);
                    }
                    return Ok(tools);
                }
            }
        }
        Err(McpError::Protocol(format!(
            "MCP server `{}` returned more than {MAX_TOOL_PAGES} tools/list pages",
            self.server
        )))
    }

    /// Fetch a bounded, cursor-followed list from `method`, reading the item array at `key`.
    ///
    /// A repeated cursor, an over-long cursor or a non-array page is a protocol error. At most
    /// `max_pages` pages and `max_items` items are taken; a server that keeps returning pages
    /// or items is cut off at the bound (debug-logged) rather than growing memory without limit.
    async fn paginate(
        &self,
        method: &str,
        key: &str,
        max_pages: usize,
        max_items: usize,
    ) -> Result<Vec<Value>, McpError> {
        self.paginate_bounded(method, key, max_pages, max_items)
            .await
            .map(|(items, _)| items)
    }

    /// Report incomplete discovery so a caller can distinguish a final page
    /// from a page cap reached while the server still offers another cursor.
    async fn paginate_bounded(
        &self,
        method: &str,
        key: &str,
        max_pages: usize,
        max_items: usize,
    ) -> Result<(Vec<Value>, bool), McpError> {
        let mut items: Vec<Value> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors: Vec<String> = Vec::new();
        let binding = SessionBinding::Catalog(self.session_generation());
        for page_index in 0..max_pages {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let result = self
                .send(method, params, None, None, None, Some(binding))
                .await?;
            let Some(object) = result.as_object() else {
                return Err(McpError::Protocol(format!(
                    "{method} result was not a JSON object"
                )));
            };
            // A hidden page or malformed cursor cannot establish a unique,
            // assistant-visible event identity across the whole catalog.
            if method == "events/list"
                && (!protocol::assistant_content(&result)
                    || object.get("nextCursor").is_some_and(|v| {
                        v.as_str()
                            .is_none_or(|c| c.is_empty() || c.chars().any(char::is_control))
                    }))
            {
                return Err(McpError::Protocol("Invalid MCP event catalog page".into()));
            }
            let Some(page) = object.get(key).and_then(Value::as_array) else {
                return Err(McpError::Protocol(format!(
                    "{method} result is missing the `{key}` array"
                )));
            };
            for item in page {
                if items.len() >= max_items {
                    tracing::debug!(
                        target: "opencode_integrations::mcp",
                        server = %self.server,
                        method,
                        limit = max_items,
                        "MCP list truncated at the item cap"
                    );
                    return Ok((items, true));
                }
                items.push(item.clone());
            }
            let next = object
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|cursor| !cursor.is_empty());
            let Some(next) = next else {
                return Ok((items, false));
            };
            if next.chars().count() > MAX_CURSOR_CHARS {
                return Err(McpError::Protocol(format!(
                    "MCP server `{}` returned a {method} cursor longer than {MAX_CURSOR_CHARS} characters",
                    self.server
                )));
            }
            if seen_cursors.iter().any(|seen| seen == next) {
                return Err(McpError::Protocol(format!(
                    "MCP server `{}` repeated a {method} cursor",
                    self.server
                )));
            }
            seen_cursors.push(next.to_owned());
            cursor = Some(next.to_owned());
            if page_index + 1 == max_pages {
                tracing::debug!(
                    target: "opencode_integrations::mcp",
                    server = %self.server,
                    method,
                    limit = max_pages,
                    "MCP list truncated at the page cap"
                );
            }
        }
        Ok((items, true))
    }

    /// Fetch every prompt from `prompts/list` (bounded pagination) and parse it.
    pub(crate) async fn list_prompts(&self) -> Result<Vec<McpPromptInfo>, McpError> {
        let items = self
            .paginate(
                "prompts/list",
                "prompts",
                MAX_LIST_PAGES,
                MAX_PROMPTS_PER_SERVER,
            )
            .await?;
        let mut entries = prompts::parse_prompt_definitions(&self.server, &items);
        if !self.modern && self.transport_kind == McpTransport::StreamableHttp {
            let duplicates = ambiguous(&items, "name");
            entries.retain(|entry| !duplicates.contains(entry.name.as_str()));
        }
        Ok(entries)
    }

    /// Call `prompts/get` and parse the returned messages.
    pub(crate) async fn get_prompt(
        &self,
        name: &str,
        arguments: &BTreeMap<String, String>,
        binding: SessionBinding,
    ) -> Result<McpPromptResult, McpError> {
        let result = self
            .send(
                "prompts/get",
                json!({ "name": name, "arguments": arguments }),
                None,
                None,
                None,
                Some(binding),
            )
            .await?;
        prompts::parse_prompt_result(&self.server, name, &result)
    }

    /// Fetch every resource from `resources/list` (bounded pagination) and parse it.
    pub(crate) async fn list_resources(&self) -> Result<Vec<McpResourceInfo>, McpError> {
        let items = self
            .paginate(
                "resources/list",
                "resources",
                MAX_LIST_PAGES,
                MAX_RESOURCES_PER_SERVER,
            )
            .await?;
        let mut entries = resources::parse_resource_definitions(&self.server, &items);
        if !self.modern && self.transport_kind == McpTransport::StreamableHttp {
            let duplicates = ambiguous(&items, "uri");
            entries.retain(|entry| !duplicates.contains(entry.uri.as_str()));
        }
        Ok(entries)
    }

    /// Fetch every resource template from `resources/templates/list` (best-effort).
    pub(crate) async fn list_resource_templates(
        &self,
    ) -> Result<Vec<McpResourceTemplateInfo>, McpError> {
        let items = self
            .paginate(
                "resources/templates/list",
                "resourceTemplates",
                MAX_LIST_PAGES,
                MAX_RESOURCE_TEMPLATES_PER_SERVER,
            )
            .await?;
        Ok(resources::parse_resource_templates(&self.server, &items))
    }

    /// One bounded wire response. The caller chooses the preview or tool
    /// projection before any blobs are truncated.
    pub(super) async fn read_resource(&self, uri: &str) -> Result<Value, McpError> {
        self.read_resource_once(uri, self.session_generation())
            .await
    }

    pub(super) async fn read_resource_once(
        &self,
        uri: &str,
        generation: u64,
    ) -> Result<Value, McpError> {
        self.read_resource_bound(uri, SessionBinding::Reviewed(generation))
            .await
    }

    pub(super) async fn read_resource_bound(
        &self,
        uri: &str,
        binding: SessionBinding,
    ) -> Result<Value, McpError> {
        self.send(
            "resources/read",
            json!({"uri":uri}),
            None,
            None,
            None,
            Some(binding),
        )
        .await
    }

    /// Subscribe to change notifications for one resource URI (`resources/subscribe`, T87).
    ///
    /// The server acknowledges with an empty result; subsequent `notifications/resources/updated`
    /// messages arrive on the transport notification path.
    pub(crate) async fn subscribe_resource(
        &self,
        uri: &str,
        generation: u64,
    ) -> Result<(), McpError> {
        if self.modern {
            return Err(McpError::Protocol(
                "Resource subscriptions require a legacy MCP session".into(),
            ));
        }
        self.send(
            "resources/subscribe",
            json!({ "uri": uri }),
            None,
            None,
            None,
            Some(SessionBinding::Catalog(generation)),
        )
        .await?;
        Ok(())
    }

    /// Stop change notifications for one resource URI (`resources/unsubscribe`, T87).
    pub(crate) async fn unsubscribe_resource(
        &self,
        uri: &str,
        generation: u64,
    ) -> Result<(), McpError> {
        self.send(
            "resources/unsubscribe",
            json!({ "uri": uri }),
            None,
            None,
            None,
            Some(SessionBinding::Catalog(generation)),
        )
        .await?;
        Ok(())
    }

    /// Call one MCP tool by its original (un-namespaced) name.
    pub(super) async fn call_tool(
        &self,
        binding: (&str, u64),
        arguments: &Value,
        schema: &Value,
        handler: Option<&dyn super::McpFormHandler>,
        response: Option<super::forms::Reply>,
        ctx: &opencode_core::tool::ToolContext,
    ) -> Result<Value, McpError> {
        let (tool, generation) = binding;
        let mut params = json!({ "name": tool, "arguments": arguments });
        let response_round = response.is_some();
        if let Some(response) = response {
            response.attach(&mut params);
        }
        let lease = self.progress.bind(ctx, response_round);
        let forms = handler.map(|host| (host, ctx.session_id));
        self.send(
            "tools/call",
            params,
            Some(schema),
            forms,
            Some(lease),
            Some(SessionBinding::Catalog(generation)),
        )
        .await
    }

    pub(super) async fn app_resource(&self, uri: &str) -> Result<Value, McpError> {
        self.request("resources/read", json!({"uri":uri}), None)
            .await
    }

    pub(crate) async fn close(&self) {
        self.transport.close().await;
    }

    pub(crate) fn close_sync(&self) {
        self.transport.close_sync();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_require_opt_in_resources_and_a_well_formed_server_extension() {
        for extension in [
            json!({}),
            json!({"directoryRead":true}),
            json!({"directoryRead":false}),
        ] {
            let caps = json!({"resources":{}, "extensions":{(SKILLS):extension}});
            let caps = caps.as_object().unwrap();
            assert!(negotiated_skills(true, caps));
            assert!(!negotiated_skills(false, caps));
        }
        for caps in [
            json!({}),
            json!({"resources":{}}),
            json!({"resources":{}, "extensions":{}}),
            json!({"resources":{}, "extensions":{"skills":{}}}),
            json!({"resources":false, "extensions":{(SKILLS):{}}}),
            json!({"extensions":{(SKILLS):{}}}),
            json!({"resources":{}, "extensions":{(SKILLS):true}}),
            json!({"resources":{}, "extensions":{(SKILLS):[]}}),
            json!({"resources":{}, "extensions":{(SKILLS):{"directoryRead":null}}}),
            json!({"resources":{}, "extensions":{(SKILLS):{"directoryRead":"true"}}}),
        ] {
            assert!(
                !negotiated_skills(true, caps.as_object().unwrap()),
                "{caps}"
            );
        }
    }
}
