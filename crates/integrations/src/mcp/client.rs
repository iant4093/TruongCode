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
use super::transport::RpcTransport;
use super::{modern, McpError, McpTransport, MCP_PROTOCOL_VERSION, MODERN_PROTOCOL_VERSION};

const MAX_TOOL_PAGES: usize = 64;

/// Prompt/resource capabilities advertised by the server in its `initialize` result.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ServerCapabilities {
    pub(crate) tools: bool,
    pub(crate) events: bool,
    pub(crate) prompts: bool,
    pub(crate) resources: bool,
}

/// Parsed `initialize` outcome: negotiated protocol, optional instructions and capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InitializeOutcome {
    pub(crate) protocol_version: String,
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
    modern: bool,
}

impl McpClient {
    pub(super) fn session_generation(&self) -> u64 {
        self.transport.session_generation()
    }

    pub(super) fn new(
        server: String,
        transport: Arc<dyn RpcTransport>,
        transport_kind: McpTransport,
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
            transport_kind,
            modern,
        }
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        schema: Option<&Value>,
    ) -> Result<Value, McpError> {
        self.send(method, params, schema, false, None).await
    }

    async fn send(
        &self,
        method: &str,
        params: Value,
        schema: Option<&Value>,
        forms: bool,
        progress: Option<super::progress::Lease<'_>>,
    ) -> Result<Value, McpError> {
        let mut params = if self.modern {
            modern::params(params)
        } else {
            params
        };
        if self.app_views.is_some() {
            if self.modern {
                super::app_views::advertise(
                    &mut params["_meta"]["io.modelcontextprotocol/clientCapabilities"],
                );
            } else if method == "initialize" {
                super::app_views::advertise(&mut params["capabilities"]);
            }
        }
        let interactive = forms && self.modern && method == "tools/call";
        if interactive {
            params["_meta"]["io.modelcontextprotocol/clientCapabilities"]["elicitation"] =
                json!({"form": {}});
        }
        if let Some(lease) = &progress {
            params["_meta"]["progressToken"] = Value::String(lease.token());
        }
        let result = self.transport.request(method, Some(params), schema).await?;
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
    pub(crate) async fn initialize(&self) -> Result<InitializeOutcome, McpError> {
        let result = if self.modern {
            let discovery = self.request("server/discover", json!({}), None).await?;
            modern::check_discovery(&discovery)?;
            discovery
        } else {
            self.request("initialize", protocol::initialize_params(), None)
                .await?
        };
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
                prompts: capabilities
                    .get("prompts")
                    .is_some_and(|value| !value.is_null()),
                resources: capabilities
                    .get("resources")
                    .is_some_and(|value| !value.is_null()),
            },
            None => ServerCapabilities {
                tools: true,
                ..ServerCapabilities::default()
            },
        };
        if !self.modern {
            self.transport
                .notify("notifications/initialized", None)
                .await?;
        }
        Ok(InitializeOutcome {
            protocol_version: negotiated,
            instructions,
            capabilities,
        })
    }

    pub(super) async fn list_events(&self) -> Result<Value, McpError> {
        use super::limits::{bound_optional, valid_identifier, MAX_METADATA_CHARS, MAX_NAME_CHARS};
        const MAX_TYPES: usize = 128;
        const MAX_BYTES: usize = 64 * 1024;
        let types = self
            .paginate("events/list", "events", 8, MAX_TYPES + 1)
            .await?;
        let mut events = Vec::new();
        let mut bytes = 0;
        let mut truncated = types.len() > MAX_TYPES;
        // A duplicated identity is ambiguous even if only one declaration
        // would otherwise be visible. Never substitute the other declaration.
        let mut names = BTreeMap::new();
        for name in types.iter().filter_map(|item| item["name"].as_str()) {
            *names.entry(name).or_insert(0usize) += 1;
        }
        for item in types.iter().take(MAX_TYPES) {
            let Some(event) = item["name"].as_str() else {
                continue;
            };
            if valid_identifier(event, MAX_NAME_CHARS) != Some(event)
                || names.get(event) != Some(&1)
                || !protocol::assistant_content(item)
                || !item["delivery"].as_array().is_some_and(|modes| {
                    modes.iter().all(Value::is_string) && modes.iter().any(|v| v == "push")
                })
                || item
                    .get("description")
                    .is_some_and(|text| !text.is_string())
                || protocol::tool_schema(Some(&item["inputSchema"])).is_none()
                || protocol::tool_schema(Some(&item["payloadSchema"])).is_none()
                || !modern::valid_schema(&item["inputSchema"])
            {
                continue;
            }
            let mut entry = json!({
                "server": self.server, "event": event,
                "args": item["inputSchema"], "data": item["payloadSchema"]
            });
            if let Some(description) =
                bound_optional(item["description"].as_str(), MAX_METADATA_CHARS)
            {
                entry["description"] = Value::String(description);
            }
            let size = entry.to_string().len() + 1;
            if bytes + size > MAX_BYTES {
                truncated = true;
                continue;
            }
            bytes += size;
            events.push(entry);
        }
        Ok(json!({"events":events,"truncated":truncated}))
    }

    /// Fetch every tool from `tools/list`, following `nextCursor` pagination.
    pub(crate) async fn list_tools(&self) -> Result<Vec<McpToolDescriptor>, McpError> {
        let mut tools = Vec::new();
        let mut hidden = BTreeSet::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors: Vec<String> = Vec::new();
        for _ in 0..MAX_TOOL_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let result = self.request("tools/list", params, None).await?;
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
        let mut items: Vec<Value> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors: Vec<String> = Vec::new();
        for page_index in 0..max_pages {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let result = self.request(method, params, None).await?;
            let Some(object) = result.as_object() else {
                return Err(McpError::Protocol(format!(
                    "{method} result was not a JSON object"
                )));
            };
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
                    return Ok(items);
                }
                items.push(item.clone());
            }
            let next = object
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|cursor| !cursor.is_empty());
            let Some(next) = next else {
                return Ok(items);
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
        Ok(items)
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
        Ok(prompts::parse_prompt_definitions(&self.server, &items))
    }

    /// Call `prompts/get` and parse the returned messages.
    pub(crate) async fn get_prompt(
        &self,
        name: &str,
        arguments: &BTreeMap<String, String>,
    ) -> Result<McpPromptResult, McpError> {
        let result = self
            .request(
                "prompts/get",
                json!({ "name": name, "arguments": arguments }),
                None,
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
        Ok(resources::parse_resource_definitions(&self.server, &items))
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
        self.request("resources/read", json!({ "uri": uri }), None)
            .await
    }

    /// Subscribe to change notifications for one resource URI (`resources/subscribe`, T87).
    ///
    /// The server acknowledges with an empty result; subsequent `notifications/resources/updated`
    /// messages arrive on the transport notification path.
    pub(crate) async fn subscribe_resource(&self, uri: &str) -> Result<(), McpError> {
        if self.modern {
            return Err(McpError::Protocol(
                "Resource subscriptions require a legacy MCP session".into(),
            ));
        }
        self.request("resources/subscribe", json!({ "uri": uri }), None)
            .await?;
        Ok(())
    }

    /// Stop change notifications for one resource URI (`resources/unsubscribe`, T87).
    pub(crate) async fn unsubscribe_resource(&self, uri: &str) -> Result<(), McpError> {
        self.request("resources/unsubscribe", json!({ "uri": uri }), None)
            .await?;
        Ok(())
    }

    /// Call one MCP tool by its original (un-namespaced) name.
    pub(super) async fn call_tool(
        &self,
        tool: &str,
        arguments: &Value,
        schema: &Value,
        forms: bool,
        response: Option<super::forms::Reply>,
        ctx: &opencode_core::tool::ToolContext,
    ) -> Result<Value, McpError> {
        let mut params = json!({ "name": tool, "arguments": arguments });
        let response_round = response.is_some();
        if let Some(response) = response {
            response.attach(&mut params);
        }
        let lease = self.progress.bind(ctx, response_round);
        self.send("tools/call", params, Some(schema), forms, Some(lease))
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
