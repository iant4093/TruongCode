//! Settings overview helpers (T6.3/T13): projection of the **global** config
//! for the Permissions editor and MCP server list, plus the safe in-place
//! permission and MCP server writes used by `set_permission`,
//! `upsert_mcp_server`, `delete_mcp_server` and `set_mcp_server_enabled`.
//!
//! Security notes:
//! * only the global config file is read here; project `opencode.toml`
//!   `[mcp.servers]` are never surfaced (project MCP is ignored by the loader);
//! * MCP `env` and `headers` values are intentionally never copied into the
//!   overview DTO — only name, transport, command/args or URL, enabled and the
//!   configured **key names** (so the edit form can leave a secret blank to
//!   keep it) are returned. Values never leave the backend;
//! * editing an MCP server preserves existing secrets for keys whose value is
//!   left blank, replaces/adds provided values, removes only explicitly listed
//!   keys and preserves every other config key (permissions, reasoning_effort,
//!   default_model, custom providers, unrelated tables, other servers);
//! * setting a permission replaces only that action's global rules with a
//!   single `action = "allow|ask|deny"` entry. Other actions, pattern tables
//!   for other actions, `default_model`, `reasoning_effort`, MCP servers and
//!   every unrelated key are preserved. Project rules remain narrowing-only.
//! * none of these writes ever touch project config.

pub(crate) mod compaction;

/// Preserve comments and unrelated settings, including on Windows. A
/// malformed table may own additional data. Don't replace it with a string.
pub(crate) fn edit_default_agent(
    source: &str,
    mut expected: toml::Table,
    agent: &str,
) -> Option<String> {
    const KEY: &str = "default_agent";
    if expected
        .get(KEY)
        .is_some_and(|v| v.is_table() || v.is_array())
    {
        return None;
    }
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut doc = body.parse::<toml_edit::DocumentMut>().ok()?;
    compaction::put(
        doc.as_table_mut(),
        &[],
        KEY,
        Some(toml_edit::Value::from(agent)),
    )
    .ok()?;
    let mut output = doc.to_string();
    if body.contains("\r\n") && !body.replace("\r\n", "").contains('\n') {
        output = output.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    expected.insert(KEY.into(), toml::Value::String(agent.to_owned()));
    if output.parse::<toml::Table>().ok()? != expected {
        return None;
    }
    if source.len() != body.len() {
        output.insert(0, '\u{feff}');
    }
    Some(output)
}

pub(crate) mod language_servers;
pub(crate) mod references;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use opencode_core::event::EventBus;
use opencode_core::permission::engine::{PermissionEngine, PermissionMode};
use opencode_core::permission::{
    PermissionAction, PermissionEffect, PermissionRule, PermissionScope,
};
use opencode_integrations::config::{
    sanitize_url_for_display, websearch_provider_setting, CommandFileEntry, CustomAgentDefinition,
    CustomAgentFileEntry, CustomAgentToolPolicy, SkillFileEntry,
};
use opencode_integrations::mcp::{McpProtocol, McpTimeouts};

use crate::dto::{
    AgentPermissionRuleDto, CustomAgentRowDto, CustomAgentSettingDto, CustomCommandSettingDto,
    CustomSkillRowDto, McpOAuthSettingDto, McpServerSettingDto, PermissionPatternDto,
    PermissionSettingDto, SettingsOverview,
};

/// The nine canonical permission actions exposed by the desktop editor.
pub const PERMISSION_ACTIONS: [&str; 9] = [
    "read", "edit", "glob", "grep", "shell", "webfetch", "subagent", "mcp", "browser",
];

/// Accepted permission effects.
pub const PERMISSION_EFFECTS: [&str; 3] = ["allow", "ask", "deny"];

/// Largest accepted permission pattern length (characters).
pub const PERMISSION_PATTERN_MAX_CHARS: usize = 200;

/// Largest accepted MCP server name (the `[mcp.servers.<name>]` slug) length.
pub const MCP_NAME_MAX_CHARS: usize = 64;
/// Largest accepted number of args, env entries or header entries per server.
pub const MCP_LIST_MAX_ENTRIES: usize = 64;
/// Largest accepted stdio command length.
pub const MCP_COMMAND_MAX_CHARS: usize = 1024;
/// Largest accepted single argument length.
pub const MCP_ARG_MAX_CHARS: usize = 2048;
/// Largest accepted HTTP URL length.
pub const MCP_URL_MAX_CHARS: usize = 2048;
/// Largest accepted OAuth client id length (pre-registered client).
pub const MCP_OAUTH_CLIENT_ID_MAX_CHARS: usize = 512;
/// Largest accepted OAuth client secret length (write-only).
pub const MCP_OAUTH_CLIENT_SECRET_MAX_CHARS: usize = 4096;
/// Largest accepted OAuth scope string length.
pub const MCP_OAUTH_SCOPE_MAX_CHARS: usize = 1024;
/// Largest accepted OAuth redirect URI length.
pub const MCP_OAUTH_REDIRECT_URI_MAX_CHARS: usize = 2048;
/// Largest accepted OAuth authorization-server metadata URL length.
pub const MCP_OAUTH_METADATA_URL_MAX_CHARS: usize = 2048;
/// Largest accepted stdio working-directory length.
pub const MCP_CWD_MAX_CHARS: usize = 2048;
/// Largest accepted env/header key length.
pub const MCP_KEY_MAX_CHARS: usize = 128;
/// Largest accepted env/header value length.
pub const MCP_VALUE_MAX_CHARS: usize = 16_384;

/// Normalize/validate a permission action. Unknown values are clean errors.
pub fn canonical_action(action: &str) -> Result<&'static str, String> {
    let key = action.trim().to_ascii_lowercase();
    PERMISSION_ACTIONS
        .iter()
        .copied()
        .find(|candidate| *candidate == key)
        .ok_or_else(|| {
            format!(
                "unknown permission action `{action}`; expected one of {}",
                PERMISSION_ACTIONS.join(", ")
            )
        })
}

/// Normalize/validate a permission effect (`allow` / `ask` / `deny`).
pub fn canonical_effect(effect: &str) -> Result<&'static str, String> {
    let key = effect.trim().to_ascii_lowercase();
    PERMISSION_EFFECTS
        .iter()
        .copied()
        .find(|candidate| *candidate == key)
        .ok_or_else(|| format!("unknown permission effect `{effect}`; expected allow, ask or deny"))
}

/// Config keys that can carry an action in the `[permissions]` table. `bash` is
/// the TUI/config alias for `shell`; writing `shell` removes both keys.
pub(crate) fn permission_keys(action: &str) -> &'static [&'static str] {
    match action {
        "read" => &["read"],
        "edit" => &["edit"],
        "glob" => &["glob"],
        "grep" => &["grep"],
        "shell" => &["shell", "bash"],
        "webfetch" => &["webfetch"],
        "subagent" => &["subagent"],
        "mcp" => &["mcp"],
        "browser" => &["browser"],
        _ => &[],
    }
}

pub(crate) fn check_single_permission_key(
    permissions: &toml::Table,
    action: &str,
) -> Result<(), String> {
    if permission_keys(action)
        .iter()
        .filter(|key| permissions.contains_key(**key))
        .nth(1)
        .is_some()
    {
        return Err(
            "Both shell and bash are configured. Combine them before editing individual rules."
                .into(),
        );
    }
    Ok(())
}

fn effect_from_value(value: &toml::Value) -> Option<&'static str> {
    value.as_str().and_then(|text| canonical_effect(text).ok())
}

/// Literal (non-wildcard, non-separator) character count of a permission glob.
///
/// Mirrors `specificity` in `opencode_integrations::config::settings`, which
/// orders one action's rules from least to most specific before the engine
/// evaluates them. Duplicated here so the desktop overview can report the
/// **actual engine order** without exposing the config loader internals.
fn specificity(pattern: &str) -> usize {
    pattern
        .chars()
        .filter(|character| !matches!(character, '*' | '?' | '[' | ']' | '{' | '}' | '/'))
        .count()
}

/// Explicit **global** pattern rules for one action in engine evaluation order.
///
/// Mirrors the config loader exactly: iterate the declared `[permissions]`
/// table order (so `shell`/`bash` alias keys keep their relative order), and
/// within one table sort by specificity ascending with a stable sort (equal
/// specificity keeps declared order). String shorthands (`edit = "ask"`) are
/// not pattern rules and yield an empty list. Project rules are never read
/// here — only the global table passed in.
pub fn permission_rules(table: &toml::Table, action: &str) -> Vec<PermissionPatternDto> {
    let Some(permissions) = table.get("permissions").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    let keys = permission_keys(action);
    if keys.is_empty() {
        return Vec::new();
    }
    let mut rules: Vec<PermissionPatternDto> = Vec::new();
    for (key, value) in permissions {
        if !keys.contains(&key.as_str()) {
            continue;
        }
        let Some(entries) = value.as_table() else {
            continue;
        };
        let mut parsed: Vec<(&str, &'static str)> = entries
            .iter()
            .filter_map(|(pattern, effect)| {
                effect_from_value(effect).map(|effect| (pattern.as_str(), effect))
            })
            .collect();
        parsed.sort_by_key(|(pattern, _)| specificity(pattern));
        rules.extend(
            parsed
                .into_iter()
                .map(|(pattern, effect)| PermissionPatternDto {
                    action: action.to_owned(),
                    pattern: pattern.to_owned(),
                    effect: effect.to_owned(),
                }),
        );
    }
    rules
}

/// Effective **global** permission setting for one action.
///
/// * string entry (`edit = "ask"`) → that effect, no pattern rules;
/// * pattern table (`[permissions.edit] "src/**" = "allow"`): a catch-all
///   `*`/`**` rule wins when present; otherwise a uniform table reports that
///   effect; a mixed table reports `ask` (conservative) and flags
///   `has_pattern_rules` so the UI can warn that saving replaces the table;
/// * missing action (or invalid value) → `ask`, matching the engine fallback
///   for an action with no matching rule.
pub fn permission_setting(table: &toml::Table, action: &str) -> PermissionSettingDto {
    let pattern_rules = permission_rules(table, action);
    let rule_count = u32::try_from(pattern_rules.len()).unwrap_or(u32::MAX);
    let permissions = table.get("permissions").and_then(toml::Value::as_table);
    // The canonical key still supplies the displayed default, but changing
    // that default removes every alias. Never hide a second pattern table.
    let mut values = permission_keys(action)
        .iter()
        .filter_map(|key| permissions.and_then(|map| map.get(*key)));
    let value = values.next();
    let other_table = values.any(toml::Value::is_table);
    match value {
        Some(toml::Value::String(raw)) => PermissionSettingDto {
            action: action.to_owned(),
            effect: canonical_effect(raw).unwrap_or("ask").to_owned(),
            has_pattern_rules: other_table,
            pattern_count: rule_count,
            rules: pattern_rules,
        },
        Some(toml::Value::Table(rules)) => {
            let effects: BTreeSet<&'static str> =
                rules.values().filter_map(effect_from_value).collect();
            let catch_all = rules
                .get("*")
                .or_else(|| rules.get("**"))
                .and_then(effect_from_value);
            let effect = match catch_all {
                Some(effect) => effect,
                None if effects.len() == 1 => effects.iter().next().copied().unwrap_or("ask"),
                None => "ask",
            };
            PermissionSettingDto {
                action: action.to_owned(),
                effect: effect.to_owned(),
                has_pattern_rules: true,
                pattern_count: rule_count,
                rules: pattern_rules,
            }
        }
        _ => PermissionSettingDto {
            action: action.to_owned(),
            effect: "ask".to_owned(),
            has_pattern_rules: other_table,
            pattern_count: rule_count,
            rules: pattern_rules,
        },
    }
}

/// All eight permission settings in canonical order.
pub fn permission_settings(table: &toml::Table) -> Vec<PermissionSettingDto> {
    PERMISSION_ACTIONS
        .iter()
        .map(|action| permission_setting(table, action))
        .collect()
}

// Match the global runtime loader. A malformed registration must
// never look enabled to the UI or to the optional skill grant.
pub(crate) fn mcp_registration_enabled(entry: &toml::Table) -> bool {
    entry
        .get("enabled")
        .is_none_or(|v| v.as_bool() == Some(true))
        && entry
            .get("disabled")
            .is_none_or(|v| v.as_bool() == Some(false))
}

fn disabled_override(entry: &toml::Table) -> bool {
    entry.len() == 1 && entry.get("disabled").and_then(toml::Value::as_bool) == Some(true)
}

/// Global MCP servers for the Settings → MCP servers list (T13).
///
/// Reads only the global config's `[mcp.servers]` table; project MCP entries are
/// never consulted. `env` and `headers` **values** are never read or returned —
/// only the configured key names (`env_keys` / `header_keys`) so the edit form
/// can offer "configured — leave blank to keep" rows. The transport is
/// normalized to `stdio` or `http`; `summary` is `command args…` for stdio and
/// the display-sanitized URL for HTTP servers (userinfo, query and fragment
/// stripped so a URL query token is not rendered in the list — T29). The exact
/// `command`/`args`/`url` are included for the edit form. Names are sorted.
pub fn mcp_server_settings(table: &toml::Table) -> Vec<McpServerSettingDto> {
    let mut servers: Vec<McpServerSettingDto> = Vec::new();
    let Some(entries) = table
        .get("mcp")
        .and_then(toml::Value::as_table)
        .and_then(|mcp| mcp.get("servers"))
        .and_then(toml::Value::as_table)
    else {
        return servers;
    };
    for (name, value) in entries {
        let Some(entry) = value.as_table() else {
            continue;
        };
        let raw_transport = entry
            .get("transport")
            .and_then(toml::Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let http = matches!(raw_transport.as_str(), "streamable_http" | "http");
        let transport = if http { "http" } else { "stdio" }.to_owned();
        if disabled_override(entry) {
            continue;
        }
        let enabled = mcp_registration_enabled(entry);
        let command = entry
            .get("command")
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let args: Vec<String> = entry
            .get("args")
            .and_then(toml::Value::as_array)
            .map(|args| {
                args.iter()
                    .filter_map(toml::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let url = entry
            .get("url")
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let mut env_keys: Vec<String> = entry
            .get("env")
            .and_then(toml::Value::as_table)
            .map(|env| env.keys().cloned().collect())
            .unwrap_or_default();
        env_keys.sort();
        let mut header_keys: Vec<String> = entry
            .get("headers")
            .and_then(toml::Value::as_table)
            .map(|headers| headers.keys().cloned().collect())
            .unwrap_or_default();
        header_keys.sort();
        let summary = if http {
            if url.is_empty() {
                "(no URL configured)".to_owned()
            } else {
                sanitize_url_for_display(&url)
            }
        } else if command.is_empty() {
            "(no command configured)".to_owned()
        } else {
            if args.is_empty() {
                command.clone()
            } else {
                format!("{command} {}", args.join(" "))
            }
        };
        servers.push(McpServerSettingDto {
            name: name.clone(),
            transport,
            timeout: read_mcp_timeout(Some(entry)),
            protocol: entry
                .get("protocol")
                .and_then(|value| value.clone().try_into().ok()),
            summary,
            enabled,
            skills: entry.get("skills").and_then(toml::Value::as_bool) == Some(true),
            skills_revision: None,
            auth_revision: None,
            command: if http { String::new() } else { command },
            args: if http { Vec::new() } else { args },
            cwd: if http {
                None
            } else {
                entry
                    .get("cwd")
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned)
            },
            share_cwd: !http && entry.get("share_cwd").and_then(toml::Value::as_bool) == Some(true),
            url: if http { url } else { String::new() },
            env_keys: if http { Vec::new() } else { env_keys },
            header_keys: if http { header_keys } else { Vec::new() },
            // Live connection/capability fields are attached by the app layer
            // from the running MCP manager (T57); the pure config build has no
            // runtime to query.
            connected: false,
            tool_count: 0,
            prompt_count: 0,
            resource_count: 0,
            resource_template_count: 0,
            has_instructions: false,
            // Auth state is attached by the app layer from the MCP manager /
            // desktop sign-in overrides (T67); the pure config build reports
            // `none`. OAuth settings are secret-free (secret presence only).
            auth: opencode_integrations::mcp::McpAuthState::None,
            auth_message: None,
            oauth: mcp_oauth_setting(entry),
        });
    }
    servers.sort_by(|left, right| left.name.cmp(&right.name));
    servers
}

/// Project one entry's `oauth` setting into the secret-free DTO (T67).
///
/// `client_secret` is write-only: only `has_client_secret` is exposed. A
/// malformed value (rejected by the runtime loader) reports the auto default
/// here instead of echoing arbitrary data.
fn mcp_oauth_setting(entry: &toml::Table) -> McpOAuthSettingDto {
    let blank = |table: &toml::Table, key: &str| -> Option<String> {
        table
            .get(key)
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let unset = |enabled: bool, configured: bool| McpOAuthSettingDto {
        enabled,
        configured,
        client_id: None,
        has_client_secret: false,
        scope: None,
        redirect_uri: None,
        auth_server_metadata_url: None,
    };
    match entry.get("oauth") {
        None => unset(true, false),
        Some(toml::Value::Boolean(false)) => unset(false, true),
        Some(toml::Value::Boolean(true)) => unset(true, true),
        Some(toml::Value::Table(table)) => McpOAuthSettingDto {
            enabled: true,
            configured: true,
            client_id: blank(table, "client_id"),
            has_client_secret: blank(table, "client_secret").is_some(),
            scope: blank(table, "scope"),
            redirect_uri: blank(table, "redirect_uri"),
            auth_server_metadata_url: blank(table, "auth_server_metadata_url"),
        },
        Some(_) => unset(true, false),
    }
}

/// Add or edit one **global** MCP server in a parsed global config table.
///
/// `input.original_name` selects the edit target (`None`/blank = add). A new
/// server whose name already exists is rejected as a collision; an edit of a
/// missing server is rejected with a refresh hint. Only
/// `[mcp.servers.<name>]` is written — every other key/table is preserved.
///
/// For an edit, previously stored `env`/`headers` entries are preserved unless
/// explicitly listed in `remove_env_keys`/`remove_header_keys`. Provided
/// entries with a blank value keep the stored secret for an already-configured
/// key; non-blank values replace/add it. Switching transport drops the other
/// transport's fields (`env` for HTTP, `headers` for stdio).
pub fn apply_mcp_server(table: &mut toml::Table, input: &McpServerInput) -> Result<String, String> {
    let prepared = prepare_mcp_server(table, input)?;
    let mcp = table
        .entry("mcp".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let Some(mcp) = mcp.as_table_mut() else {
        return Err(
            "`mcp` in the global config is not a table; fix or remove it before editing MCP servers."
                .to_owned(),
        );
    };
    let servers = mcp
        .entry("servers".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let Some(servers) = servers.as_table_mut() else {
        return Err(
            "`[mcp.servers]` in the global config is not a table; fix it before editing MCP servers."
                .to_owned(),
        );
    };
    if let Some(old) = prepared.original_name.as_deref() {
        if old != prepared.name {
            servers.remove(old);
        }
    }
    servers.insert(prepared.name.clone(), toml::Value::Table(prepared.entry));
    Ok(prepared.name)
}

/// Remove only `[mcp.servers.<name>]` from the parsed global config table.
///
/// Other servers and every unrelated key are preserved. Empty `[mcp.servers]`
/// / `[mcp]` tables are cleaned up once their last entry is removed. A missing
/// server or a malformed `mcp` table is a clean error (nothing is changed).
pub fn remove_mcp_server(table: &mut toml::Table, raw_name: &str) -> Result<String, String> {
    let name = raw_name.trim();
    if name.is_empty() {
        return Err("Choose an MCP server to remove.".to_owned());
    }
    let Some(mcp) = table.get_mut("mcp") else {
        return Err(mcp_not_found(name));
    };
    let Some(mcp) = mcp.as_table_mut() else {
        return Err(
            "`mcp` in the global config is not a table; fix or remove it before editing MCP servers."
                .to_owned(),
        );
    };
    let Some(servers) = mcp.get_mut("servers") else {
        return Err(mcp_not_found(name));
    };
    let Some(servers) = servers.as_table_mut() else {
        return Err(
            "`[mcp.servers]` in the global config is not a table; fix it before editing MCP servers."
                .to_owned(),
        );
    };
    let removed = servers.remove(name).is_some();
    let servers_empty = servers.is_empty();
    if !removed {
        return Err(mcp_not_found(name));
    }
    if servers_empty {
        mcp.remove("servers");
    }
    if mcp.is_empty() {
        table.remove("mcp");
    }
    Ok(name.to_owned())
}

/// Enable or disable one global MCP server, leaving its connection config
/// untouched. Returns `true` when the persisted value changed, `false` when it
/// was already at the requested value (so the caller can skip a runtime
/// rebuild). A missing server or malformed `mcp` table is a clean error.
pub fn set_mcp_server_enabled(
    table: &mut toml::Table,
    raw_name: &str,
    enabled: bool,
) -> Result<bool, String> {
    let name = raw_name.trim();
    if name.is_empty() {
        return Err("Choose an MCP server to update.".to_owned());
    }
    let Some(mcp) = table.get_mut("mcp") else {
        return Err(mcp_not_found(name));
    };
    let Some(mcp) = mcp.as_table_mut() else {
        return Err(
            "`mcp` in the global config is not a table; fix or remove it before editing MCP servers."
                .to_owned(),
        );
    };
    let Some(servers) = mcp.get_mut("servers") else {
        return Err(mcp_not_found(name));
    };
    let Some(servers) = servers.as_table_mut() else {
        return Err(
            "`[mcp.servers]` in the global config is not a table; fix it before editing MCP servers."
                .to_owned(),
        );
    };
    let Some(entry) = servers.get_mut(name) else {
        return Err(mcp_not_found(name));
    };
    let Some(entry) = entry.as_table_mut() else {
        return Err(format!(
            "MCP server `{name}` in the global config is not a table; fix it in the config file first."
        ));
    };
    // Disabling retires discovery. Never revive a stale opt-in when enabling
    // a registration that was disabled by an older client or a config edit.
    if disabled_override(entry) {
        return Err(mcp_not_found(name));
    }
    let reset = (!enabled || !mcp_registration_enabled(entry)) && entry.remove("skills").is_some();
    // Explicit edits always write the native flag, never two opposing flags.
    if entry.remove("disabled").is_none()
        && entry.get("enabled").and_then(toml::Value::as_bool) == Some(enabled)
    {
        return Ok(reset);
    }
    entry.insert("enabled".to_owned(), toml::Value::Boolean(enabled));
    Ok(true)
}

fn mcp_not_found(name: &str) -> String {
    format!(
        "MCP server `{name}` was not found in the global config; refresh the list and try again."
    )
}

/// One `key`/`value` row from the MCP server form. A blank `value` means "keep
/// the existing secret for this key" when the key is already configured.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpKeyValueInput {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub value: String,
}

fn default_enabled() -> bool {
    true
}

/// OAuth fields accepted by the MCP add/edit form and the OpenCode import
/// (T67, camelCase JS keys). Every field is optional and write-only secrets
/// follow the existing env/header rule:
///
/// * omitted (`None`) — keep the stored value on edit;
/// * `client_id` / `scope` / `redirect_uri` / `auth_server_metadata_url`:
///   `Some("")` removes the key, `Some(value)` replaces it;
/// * `client_secret`: `None` or a blank value keeps the stored secret,
///   `Some(non-blank)` replaces it, `remove_client_secret` deletes it;
/// * `disabled` — write `oauth = false` (no OAuth for this server);
/// * `auto` — when no table fields remain, write `oauth = true` (OAuth on with
///   dynamic client registration) instead of removing the key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpOAuthInput {
    /// True writes `oauth = false` (OAuth disabled for this server).
    #[serde(default)]
    pub disabled: bool,
    /// True writes `oauth = true` when no table fields remain.
    #[serde(default)]
    pub auto: bool,
    /// Pre-registered client id: `None` keeps, `Some("")` removes.
    #[serde(default)]
    pub client_id: Option<String>,
    /// Write-only client secret: blank/`None` keeps the stored secret.
    #[serde(default)]
    pub client_secret: Option<String>,
    /// Explicitly remove the stored client secret.
    #[serde(default)]
    pub remove_client_secret: bool,
    /// Requested scope: `None` keeps, `Some("")` removes.
    #[serde(default)]
    pub scope: Option<String>,
    /// Loopback redirect URI: `None` keeps, `Some("")` removes.
    #[serde(default)]
    pub redirect_uri: Option<String>,
    /// Explicit authorization-server metadata URL: `None` keeps, `Some("")` removes.
    #[serde(default)]
    pub auth_server_metadata_url: Option<String>,
}

/// Add/edit payload for `upsert_mcp_server` (camelCase JS keys; response DTOs
/// stay snake_case).
///
/// `original_name` is the config key being edited; `None`/blank means "add a
/// new server" and rejects an existing name as a collision. `remove_*_keys`
/// explicitly drops previously configured entries; entries left with a blank
/// value keep their stored secret, and non-blank values replace it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerInput {
    pub name: String,
    #[serde(default)]
    pub original_name: Option<String>,
    pub transport: String,
    /// Omitting the preference on edit preserves the current registration,
    /// including older clients' unversioned entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<McpProtocol>,
    /// Omit to preserve the original registration. An empty object clears it.
    #[serde(
        default,
        deserialize_with = "timeout_input",
        skip_serializing_if = "Option::is_none"
    )]
    pub timeout: Option<McpTimeouts>,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub env: Vec<McpKeyValueInput>,
    #[serde(default)]
    pub headers: Vec<McpKeyValueInput>,
    #[serde(default)]
    pub remove_env_keys: Vec<String>,
    #[serde(default)]
    pub remove_header_keys: Vec<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Missing preserves a legacy registration. Empty removes it.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Only a reviewed local server can request directory sharing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_cwd: Option<bool>,
    /// OAuth settings for a remote server (T67). `None` preserves the existing
    /// `oauth` key on edit (the form can omit OAuth entirely); a `Some` input
    /// replaces the listed fields and keeps omitted/blank-secret values.
    #[serde(default)]
    pub oauth: Option<McpOAuthInput>,
}

/// A validated MCP server entry ready to be inserted into `[mcp.servers]`.
struct PreparedMcpServer {
    name: String,
    original_name: Option<String>,
    entry: toml::Table,
}

/// Missing timeouts inherit. Only return parsed integers to the webview,
/// never unsupported keys or values in a hand-edited file.
fn read_mcp_timeout(entry: Option<&toml::Table>) -> Option<McpTimeouts> {
    match entry.and_then(|table| table.get("timeout")) {
        None => Some(McpTimeouts::default()),
        Some(value) if value.is_table() || value.is_integer() => value.clone().try_into().ok(),
        Some(_) => None,
    }
}

/// Only omission signals an older form. A malformed explicit value must
/// never be interpreted as a request to remove the current overrides.
fn timeout_input<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<McpTimeouts>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    if !value.is_u64()
        && !value
            .as_object()
            .is_some_and(|map| map.values().all(serde_json::Value::is_u64))
    {
        return Err(serde::de::Error::custom("Invalid MCP timeout settings."));
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|_| serde::de::Error::custom("Invalid MCP timeout settings."))
}

fn write_mcp_timeout(
    entry: &mut toml::Table,
    timeout: Option<McpTimeouts>,
    previous: Option<&toml::Table>,
) -> Result<(), String> {
    if let Some(timeout) = timeout {
        if !timeout.is_empty() {
            let value = toml::Value::try_from(timeout)
                .map_err(|_| "Could not save MCP timeouts.".to_owned())?;
            entry.insert("timeout".to_owned(), value);
        }
    } else if let Some(value) = previous.and_then(|table| table.get("timeout")) {
        if read_mcp_timeout(previous).is_none() {
            return Err("Review the saved MCP timeouts before editing this server.".to_owned());
        }
        // Preserve the raw integer or per-phase table, without baking in
        // global defaults on edits from older clients or unchanged forms.
        entry.insert("timeout".to_owned(), value.clone());
    }
    Ok(())
}

fn write_mcp_protocol(
    entry: &mut toml::Table,
    protocol: Option<McpProtocol>,
    previous: Option<&toml::Table>,
) -> Result<(), String> {
    if let Some(protocol) = protocol {
        let value = toml::Value::try_from(protocol)
            .map_err(|_| "Could not save the MCP protocol.".to_owned())?;
        entry.insert("protocol".to_owned(), value);
    } else if let Some(value) = previous.and_then(|saved| saved.get("protocol")) {
        // An older form may omit the field. Never silently downgrade an
        // explicit protocol or echo a malformed value from a hand-edited file.
        let _: McpProtocol = value.clone().try_into().map_err(|_| {
            "Unsupported saved MCP protocol. Choose a protocol before saving.".to_owned()
        })?;
        entry.insert("protocol".to_owned(), value.clone());
    }
    Ok(())
}

/// Validate/normalize an MCP server name (the `[mcp.servers.<name>]` slug):
/// lowercase letters, numbers, `-` or `_`, starting with a letter or number,
/// at most [`MCP_NAME_MAX_CHARS`] characters.
pub fn validate_mcp_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Enter a server name, for example `linear` or `local-tools`.".to_owned());
    }
    if name.chars().count() > MCP_NAME_MAX_CHARS {
        return Err(format!(
            "Server names must be {MCP_NAME_MAX_CHARS} characters or fewer."
        ));
    }
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .map(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        .unwrap_or(false);
    let rest_ok =
        chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_');
    if !first_ok || !rest_ok {
        return Err(
            "Use lowercase letters, numbers, `-` or `_` for the server name (start with a letter or number)."
                .to_owned(),
        );
    }
    Ok(name.to_owned())
}

/// Normalize/validate an MCP transport: `stdio` or `http` (the loader also
/// accepts `streamable_http`; both HTTP spellings normalize to `http`).
pub fn validate_mcp_transport(raw: &str) -> Result<&'static str, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "stdio" => Ok("stdio"),
        "http" | "streamable_http" => Ok("http"),
        _ => Err(format!(
            "Unsupported MCP transport `{raw}`; expected `stdio` or `http`."
        )),
    }
}

fn validate_mcp_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            "Enter the server URL, for example `http://localhost:3000/mcp` or `https://mcp.example.com/mcp`."
                .to_owned(),
        );
    }
    if trimmed.chars().count() > MCP_URL_MAX_CHARS {
        return Err(format!(
            "The server URL must be {MCP_URL_MAX_CHARS} characters or fewer."
        ));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err("The server URL cannot contain spaces or control characters.".to_owned());
    }
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| "The server URL must start with `http://` or `https://`.".to_owned())?;
    if trimmed.matches("://").count() != 1 {
        return Err("Enter a valid server URL such as `https://mcp.example.com/mcp`.".to_owned());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = match authority.rsplit_once('@') {
        Some((_, host)) => host,
        None => authority,
    };
    let host_only = host.split(':').next().unwrap_or("");
    if host_only.is_empty()
        || (!host_only.contains('.') && host_only != "localhost" && !host_only.starts_with('['))
    {
        return Err(
            "Enter a full server URL with a host, for example `http://localhost:3000/mcp` or `https://mcp.example.com/mcp`."
                .to_owned(),
        );
    }
    Ok(trimmed.to_owned())
}

fn validate_mcp_cwd(raw: &str) -> Result<(), String> {
    if raw.chars().count() > MCP_CWD_MAX_CHARS {
        return Err(format!(
            "The working directory must be {MCP_CWD_MAX_CHARS} characters or fewer."
        ));
    }
    if raw.chars().any(char::is_control) {
        return Err("The working directory cannot contain control characters.".to_owned());
    }
    Ok(())
}

fn validate_env_key(key: &str) -> Result<(), String> {
    let mut chars = key.chars();
    let first_ok = chars
        .next()
        .map(|ch| ch.is_ascii_alphabetic() || ch == '_')
        .unwrap_or(false);
    let rest_ok = chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    if !first_ok || !rest_ok {
        return Err(format!(
            "Invalid environment variable name `{key}`: use letters, numbers and `_`, starting with a letter or `_`."
        ));
    }
    Ok(())
}

fn validate_header_key(key: &str) -> Result<(), String> {
    let allowed = |ch: char| ch.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(ch);
    if key.is_empty() || !key.chars().all(allowed) {
        return Err(format!(
            "Invalid header name `{key}`: use letters, numbers and `-` (for example `Authorization`)."
        ));
    }
    Ok(())
}

/// Existing secret map for one server field. Non-string values are a clean
/// error rather than being silently dropped or echoed back.
fn existing_mcp_entries(
    entry: Option<&toml::Table>,
    field: &str,
) -> Result<BTreeMap<String, String>, String> {
    let Some(value) = entry.and_then(|table| table.get(field)) else {
        return Ok(BTreeMap::new());
    };
    let Some(map) = value.as_table() else {
        return Err(format!(
            "`{field}` for this MCP server in the global config is not a table; fix it in the config file first."
        ));
    };
    let mut entries = BTreeMap::new();
    for (key, value) in map {
        let Some(text) = value.as_str() else {
            return Err(format!(
                "`{field}.{key}` for this MCP server in the global config is not a string; fix it in the config file first."
            ));
        };
        entries.insert(key.clone(), text.to_owned());
    }
    Ok(entries)
}

fn merge_mcp_entries(
    kind: &str,
    field: &str,
    existing: BTreeMap<String, String>,
    provided: &[McpKeyValueInput],
    remove_keys: &[String],
) -> Result<BTreeMap<String, String>, String> {
    let mut merged = existing;
    for raw in remove_keys {
        let key = raw.trim();
        if !key.is_empty() {
            merged.remove(key);
        }
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for entry in provided {
        let key = entry.key.trim();
        let value = entry.value.as_str();
        let blank_value = value.trim().is_empty();
        if key.is_empty() {
            if blank_value {
                continue;
            }
            return Err(format!("Enter a name for each {kind}, or remove the row."));
        }
        if key.chars().count() > MCP_KEY_MAX_CHARS {
            return Err(format!(
                "The {kind} name must be {MCP_KEY_MAX_CHARS} characters or fewer."
            ));
        }
        if field == "env" {
            validate_env_key(key)?;
        } else {
            validate_header_key(key)?;
        }
        if !seen.insert(key.to_owned()) {
            return Err(format!("Duplicate {kind} `{key}`; list each key once."));
        }
        if blank_value {
            if merged.contains_key(key) {
                continue;
            }
            return Err(format!(
                "Enter a value for {kind} `{key}`, or remove the row."
            ));
        }
        if value.chars().count() > MCP_VALUE_MAX_CHARS {
            return Err(format!(
                "The value for {kind} `{key}` must be {MCP_VALUE_MAX_CHARS} characters or fewer."
            ));
        }
        if value.chars().any(char::is_control) {
            return Err(format!(
                "The value for {kind} `{key}` cannot contain control characters or line breaks."
            ));
        }
        merged.insert(key.to_owned(), value.to_owned());
    }
    if merged.len() > MCP_LIST_MAX_ENTRIES {
        return Err(format!(
            "Add at most {MCP_LIST_MAX_ENTRIES} {kind}s per server."
        ));
    }
    Ok(merged)
}

/// Validate env/header rows for an explicit import (T29): values are written
/// exactly as supplied, so empty string values are allowed (unlike the
/// add/edit form's blank-means-keep rule). Keys, lengths and control
/// characters use the same rules as [`prepare_mcp_server`].
fn import_mcp_entries(
    kind: &str,
    field: &str,
    provided: &[McpKeyValueInput],
) -> Result<BTreeMap<String, String>, String> {
    if provided.len() > MCP_LIST_MAX_ENTRIES {
        return Err(format!(
            "Add at most {MCP_LIST_MAX_ENTRIES} {kind}s per server."
        ));
    }
    let mut out = BTreeMap::new();
    for entry in provided {
        let key = entry.key.trim();
        if key.is_empty() {
            return Err(format!("Enter a name for each {kind}, or remove the row."));
        }
        if key.chars().count() > MCP_KEY_MAX_CHARS {
            return Err(format!(
                "The {kind} name must be {MCP_KEY_MAX_CHARS} characters or fewer."
            ));
        }
        if field == "env" {
            validate_env_key(key)?;
        } else {
            validate_header_key(key)?;
        }
        let value = entry.value.as_str();
        if value.chars().count() > MCP_VALUE_MAX_CHARS {
            return Err(format!(
                "The value for {kind} `{key}` must be {MCP_VALUE_MAX_CHARS} characters or fewer."
            ));
        }
        if value.chars().any(char::is_control) {
            return Err(format!(
                "The value for {kind} `{key}` cannot contain control characters or line breaks."
            ));
        }
        if out.insert(key.to_owned(), value.to_owned()).is_some() {
            return Err(format!("Duplicate {kind} `{key}`; list each key once."));
        }
    }
    Ok(out)
}

/// Add or **fully replace** one global MCP server from an explicit OpenCode
/// import (T29).
///
/// Unlike [`apply_mcp_server`] (the add/edit form, where a blank value keeps a
/// stored secret), an existing entry with the same name is replaced wholesale:
/// old env/header keys not present in the import are dropped, imported values
/// are written exactly as supplied (empty strings allowed), and an explicit
/// `cwd` is persisted for stdio servers. Name, transport, command/args, URL,
/// env/header names and `enabled` are validated with the same rules as the
/// form. Every other config key and every other server is preserved. Returns
/// `true` when an existing entry was replaced.
pub fn apply_imported_mcp_server(
    table: &mut toml::Table,
    input: &McpServerInput,
) -> Result<bool, String> {
    let name = validate_mcp_name(&input.name)?;
    let transport = validate_mcp_transport(&input.transport)?;
    let mut entry = toml::Table::new();
    write_mcp_protocol(&mut entry, input.protocol, None)?;
    write_mcp_timeout(&mut entry, input.timeout, None)?;
    entry.insert(
        "transport".to_owned(),
        toml::Value::String(transport.to_owned()),
    );
    match transport {
        "stdio" => {
            let command = input.command.trim();
            if command.is_empty() {
                return Err("Enter the command to run for this stdio server.".to_owned());
            }
            if command.chars().count() > MCP_COMMAND_MAX_CHARS {
                return Err(format!(
                    "The command must be {MCP_COMMAND_MAX_CHARS} characters or fewer."
                ));
            }
            if command.chars().any(char::is_control) {
                return Err("The command cannot contain control characters.".to_owned());
            }
            entry.insert(
                "command".to_owned(),
                toml::Value::String(command.to_owned()),
            );
            let mut args: Vec<toml::Value> = Vec::new();
            for raw in &input.args {
                let arg = raw.trim();
                if arg.is_empty() {
                    return Err("Arguments cannot be empty.".to_owned());
                }
                if arg.chars().count() > MCP_ARG_MAX_CHARS {
                    return Err(format!(
                        "Each argument must be {MCP_ARG_MAX_CHARS} characters or fewer."
                    ));
                }
                if arg.chars().any(char::is_control) {
                    return Err("Arguments cannot contain control characters.".to_owned());
                }
                args.push(toml::Value::String(arg.to_owned()));
            }
            if args.len() > MCP_LIST_MAX_ENTRIES {
                return Err(format!(
                    "Add at most {MCP_LIST_MAX_ENTRIES} arguments per server."
                ));
            }
            if !args.is_empty() {
                entry.insert("args".to_owned(), toml::Value::Array(args));
            }
            if let Some(cwd) = input
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                validate_mcp_cwd(cwd)?;
                entry.insert("cwd".to_owned(), toml::Value::String(cwd.to_owned()));
            }
            let env = import_mcp_entries("environment variable", "env", &input.env)?;
            if !env.is_empty() {
                entry.insert(
                    "env".to_owned(),
                    toml::Value::Table(
                        env.into_iter()
                            .map(|(key, value)| (key, toml::Value::String(value)))
                            .collect(),
                    ),
                );
            }
        }
        "http" => {
            let url = validate_mcp_url(&input.url)?;
            entry.insert("url".to_owned(), toml::Value::String(url));
            let headers = import_mcp_entries("header", "headers", &input.headers)?;
            if !headers.is_empty() {
                entry.insert(
                    "headers".to_owned(),
                    toml::Value::Table(
                        headers
                            .into_iter()
                            .map(|(key, value)| (key, toml::Value::String(value)))
                            .collect(),
                    ),
                );
            }
            // T67: an import replaces the whole entry (no existing fallback);
            // imported `oauth` settings (including `oauth = false`) are written.
            apply_mcp_oauth(&mut entry, None, input.oauth.as_ref())?;
        }
        _ => return Err("Unsupported MCP transport; expected `stdio` or `http`.".to_owned()),
    }
    entry.insert("enabled".to_owned(), toml::Value::Boolean(input.enabled));
    let mcp = table
        .entry("mcp".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let Some(mcp) = mcp.as_table_mut() else {
        return Err(
            "`mcp` in the global config is not a table; fix or remove it before editing MCP servers."
                .to_owned(),
        );
    };
    let servers = mcp
        .entry("servers".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let Some(servers) = servers.as_table_mut() else {
        return Err(
            "`[mcp.servers]` in the global config is not a table; fix it before editing MCP servers."
                .to_owned(),
        );
    };
    let replaced = servers.insert(name, toml::Value::Table(entry)).is_some();
    Ok(replaced)
}

fn prepare_mcp_server(
    table: &toml::Table,
    input: &McpServerInput,
) -> Result<PreparedMcpServer, String> {
    let name = validate_mcp_name(&input.name)?;
    let original_name = input
        .original_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let servers = match table.get("mcp") {
        None => None,
        Some(mcp) => {
            let Some(mcp) = mcp.as_table() else {
                return Err(
                    "`mcp` in the global config is not a table; fix or remove it before editing MCP servers."
                        .to_owned(),
                );
            };
            match mcp.get("servers") {
                None => None,
                Some(servers) => {
                    let Some(servers) = servers.as_table() else {
                        return Err(
                            "`[mcp.servers]` in the global config is not a table; fix it before editing MCP servers."
                                .to_owned(),
                        );
                    };
                    Some(servers)
                }
            }
        }
    };
    let existing_entry: Option<&toml::Table> = match original_name.as_deref() {
        Some(old) => {
            if old != name && servers.and_then(|map| map.get(&name)).is_some() {
                return Err(format!(
                    "An MCP server named `{name}` already exists. Choose a different name."
                ));
            }
            match servers.and_then(|map| map.get(old)) {
                None => {
                    return Err(format!(
                        "MCP server `{old}` no longer exists; refresh the list and try again."
                    ));
                }
                Some(value) => match value.as_table() {
                    Some(entry) => Some(entry),
                    None => {
                        return Err(format!(
                            "MCP server `{old}` in the global config is not a table; fix it in the config file first."
                        ));
                    }
                },
            }
        }
        None => {
            if servers.and_then(|map| map.get(&name)).is_some() {
                return Err(format!(
                    "An MCP server named `{name}` already exists. Edit it instead, or choose a different name."
                ));
            }
            None
        }
    };

    let transport = validate_mcp_transport(&input.transport)?;
    let mut entry = toml::Table::new();
    write_mcp_protocol(&mut entry, input.protocol, existing_entry)?;
    write_mcp_timeout(&mut entry, input.timeout, existing_entry)?;
    entry.insert(
        "transport".to_owned(),
        toml::Value::String(transport.to_owned()),
    );
    match transport {
        "stdio" => {
            let command = input.command.trim();
            if command.is_empty() {
                return Err("Enter the command to run for this stdio server.".to_owned());
            }
            if command.chars().count() > MCP_COMMAND_MAX_CHARS {
                return Err(format!(
                    "The command must be {MCP_COMMAND_MAX_CHARS} characters or fewer."
                ));
            }
            if command.chars().any(char::is_control) {
                return Err("The command cannot contain control characters.".to_owned());
            }
            entry.insert(
                "command".to_owned(),
                toml::Value::String(command.to_owned()),
            );
            let mut args: Vec<toml::Value> = Vec::new();
            for raw in &input.args {
                let arg = raw.trim();
                if arg.is_empty() {
                    continue;
                }
                if arg.chars().count() > MCP_ARG_MAX_CHARS {
                    return Err(format!(
                        "Each argument must be {MCP_ARG_MAX_CHARS} characters or fewer."
                    ));
                }
                if arg.chars().any(char::is_control) {
                    return Err("Arguments cannot contain control characters.".to_owned());
                }
                args.push(toml::Value::String(arg.to_owned()));
            }
            if args.len() > MCP_LIST_MAX_ENTRIES {
                return Err(format!(
                    "Add at most {MCP_LIST_MAX_ENTRIES} arguments per server."
                ));
            }
            if !args.is_empty() {
                entry.insert("args".to_owned(), toml::Value::Array(args));
            }
            let cwd = match input.cwd.as_deref() {
                Some(text) => {
                    validate_mcp_cwd(text)?;
                    if !text.is_empty() && text != text.trim() {
                        return Err(
                            "Remove leading and trailing spaces from the working directory."
                                .to_owned(),
                        );
                    }
                    (!text.is_empty()).then(|| text.to_owned())
                }
                None => existing_entry
                    .and_then(|entry| entry.get("cwd"))
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned),
            };
            if let Some(cwd) = cwd {
                validate_mcp_cwd(&cwd)?;
                entry.insert("cwd".to_owned(), toml::Value::String(cwd));
            }
            let existing = existing_mcp_entries(existing_entry, "env")?;
            let env = merge_mcp_entries(
                "environment variable",
                "env",
                existing,
                &input.env,
                &input.remove_env_keys,
            )?;
            if !env.is_empty() {
                entry.insert(
                    "env".to_owned(),
                    toml::Value::Table(
                        env.into_iter()
                            .map(|(key, value)| (key, toml::Value::String(value)))
                            .collect(),
                    ),
                );
            }
            // An older client may preserve the choice for an unchanged local
            // command. Never transfer a grant to a changed command, directory
            // or environment without deliberate renewal.
            let retain = existing_entry.is_some_and(|old| {
                old.get("share_cwd").and_then(toml::Value::as_bool) == Some(true)
                    && old
                        .get("transport")
                        .and_then(toml::Value::as_str)
                        .is_none_or(|kind| kind == "stdio")
                    && ["command", "args", "cwd", "env"]
                        .iter()
                        .all(|key| old.get(*key) == entry.get(*key))
            });
            if input.share_cwd.unwrap_or(retain) {
                if input.share_cwd == Some(true) && input.cwd.is_none() {
                    return Err("Confirm the directory to share with this local server.".to_owned());
                }
                let valid = entry
                    .get("cwd")
                    .and_then(toml::Value::as_str)
                    .is_some_and(|text| {
                        opencode_integrations::mcp::McpServerConfig::can_share_cwd(
                            std::path::Path::new(text),
                        )
                    });
                if !valid {
                    return Err("Sharing requires an accessible absolute local folder without links. Choose the folder again.".to_owned());
                }
                entry.insert("share_cwd".to_owned(), toml::Value::Boolean(true));
            }
        }
        "http" => {
            if input.share_cwd == Some(true) {
                return Err("Only a local server can share its working directory.".to_owned());
            }
            let url = validate_mcp_url(&input.url)?;
            entry.insert("url".to_owned(), toml::Value::String(url));
            let existing = existing_mcp_entries(existing_entry, "headers")?;
            let headers = merge_mcp_entries(
                "header",
                "headers",
                existing,
                &input.headers,
                &input.remove_header_keys,
            )?;
            if !headers.is_empty() {
                entry.insert(
                    "headers".to_owned(),
                    toml::Value::Table(
                        headers
                            .into_iter()
                            .map(|(key, value)| (key, toml::Value::String(value)))
                            .collect(),
                    ),
                );
            }
            // T67: OAuth settings for remote servers. `None` preserves an
            // existing `oauth` key; `Some` merges fields (blank secret keeps).
            apply_mcp_oauth(&mut entry, existing_entry, input.oauth.as_ref())?;
        }
        _ => return Err("Unsupported MCP transport; expected `stdio` or `http`.".to_owned()),
    }
    entry.insert("enabled".to_owned(), toml::Value::Boolean(input.enabled));
    Ok(PreparedMcpServer {
        name,
        original_name,
        entry,
    })
}

/// Validate an OAuth loopback redirect URI: `http://127.0.0.1:<port>/<path>`
/// or `http://localhost:<port>/<path>` with an explicit non-zero port, a
/// non-root callback path, and no credentials/query/fragment. Mirrors the
/// runtime loopback listener's rules so the form cannot save something the
/// sign-in would reject.
pub fn validate_mcp_oauth_redirect_uri(raw: &str) -> Result<(), String> {
    if raw.chars().any(char::is_control) {
        return Err(
            "OAuth redirect URI cannot contain control characters or line breaks.".to_owned(),
        );
    }
    let value = raw.trim();
    if value.is_empty() {
        return Ok(());
    }
    if value.chars().count() > MCP_OAUTH_REDIRECT_URI_MAX_CHARS {
        return Err(format!(
            "OAuth redirect URI must be {MCP_OAUTH_REDIRECT_URI_MAX_CHARS} characters or fewer."
        ));
    }
    if value.chars().any(char::is_control) || value.chars().any(char::is_whitespace) {
        return Err(
            "OAuth redirect URI cannot contain whitespace or control characters.".to_owned(),
        );
    }
    let invalid = || {
        "OAuth redirect URI must be a loopback URL like `http://127.0.0.1:43210/callback` (http, 127.0.0.1 or localhost, explicit port, non-root path, no query or fragment).".to_owned()
    };
    let rest = value.strip_prefix("http://").ok_or_else(invalid)?;
    let (authority, path) = rest.split_once('/').ok_or_else(invalid)?;
    if authority.contains('@') || path.is_empty() || path.starts_with('/') {
        return Err(invalid());
    }
    if path.contains('?') || path.contains('#') {
        return Err(invalid());
    }
    let (host, port) = authority.rsplit_once(':').ok_or_else(invalid)?;
    if !matches!(host, "127.0.0.1" | "localhost") {
        return Err(invalid());
    }
    let port: u16 = port.parse().map_err(|_| invalid())?;
    if port == 0 {
        return Err(invalid());
    }
    Ok(())
}

/// Validate an explicit OAuth authorization-server metadata URL: `https`
/// anywhere, `http` only on loopback; no credentials, fragment or whitespace.
pub fn validate_mcp_oauth_metadata_url(raw: &str) -> Result<(), String> {
    if raw.chars().any(char::is_control) {
        return Err(
            "Authorization server metadata URL cannot contain control characters or line breaks."
                .to_owned(),
        );
    }
    let value = raw.trim();
    if value.is_empty() {
        return Ok(());
    }
    if value.chars().count() > MCP_OAUTH_METADATA_URL_MAX_CHARS {
        return Err(format!(
            "Authorization server metadata URL must be {MCP_OAUTH_METADATA_URL_MAX_CHARS} characters or fewer."
        ));
    }
    if value.chars().any(char::is_control)
        || value.chars().any(char::is_whitespace)
        || value.contains('#')
    {
        return Err(
            "Authorization server metadata URL cannot contain whitespace, control characters or a fragment."
                .to_owned(),
        );
    }
    let (scheme, rest) = value
        .split_once("://")
        .filter(|(_, rest)| !rest.is_empty())
        .ok_or_else(|| {
            "Authorization server metadata URL must be an https URL (or http on 127.0.0.1/localhost for development)."
                .to_owned()
        })?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(
            "Authorization server metadata URL must include a host and no credentials.".to_owned(),
        );
    }
    match scheme {
        "https" => Ok(()),
        "http" => {
            let host = authority
                .rsplit_once(':')
                .map(|(host, _)| host)
                .unwrap_or(authority);
            if matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
                Ok(())
            } else {
                Err(
                    "Authorization server metadata URL must use https (plain http is only allowed for 127.0.0.1/localhost)."
                        .to_owned(),
                )
            }
        }
        _ => Err(
            "Authorization server metadata URL must be an https URL (or http on 127.0.0.1/localhost for development)."
                .to_owned(),
        ),
    }
}

fn set_oauth_text(
    table: &mut toml::Table,
    key: &str,
    value: &str,
    label: &str,
    max_chars: usize,
) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        table.remove(key);
        return Ok(());
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!("{label} must be {max_chars} characters or fewer."));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(format!(
            "{label} cannot contain control characters or line breaks."
        ));
    }
    table.insert(key.to_owned(), toml::Value::String(trimmed.to_owned()));
    Ok(())
}

/// Apply the OAuth part of an MCP add/edit/import (T67).
///
/// * `input = None` → preserve the existing `oauth` key (add/edit form without
///   OAuth fields, or an import entry that does not mention OAuth);
/// * `disabled` → `oauth = false`;
/// * otherwise merge table fields: omitted values keep the stored setting,
///   empty non-secret values remove the key, a blank client secret keeps the
///   stored secret, a non-blank secret replaces it (write-only).
fn apply_mcp_oauth(
    entry: &mut toml::Table,
    existing: Option<&toml::Table>,
    input: Option<&McpOAuthInput>,
) -> Result<(), String> {
    let Some(input) = input else {
        if let Some(existing_oauth) = existing.and_then(|existing| existing.get("oauth")) {
            entry.insert("oauth".to_owned(), existing_oauth.clone());
        }
        return Ok(());
    };
    if input.disabled {
        entry.insert("oauth".to_owned(), toml::Value::Boolean(false));
        return Ok(());
    }
    let existing_oauth = existing.and_then(|existing| existing.get("oauth"));
    let was_explicit_true = matches!(existing_oauth, Some(toml::Value::Boolean(true)));
    let mut table = match existing_oauth {
        Some(toml::Value::Table(table)) => table.clone(),
        _ => toml::Table::new(),
    };
    if let Some(value) = input.client_id.as_deref() {
        set_oauth_text(
            &mut table,
            "client_id",
            value,
            "Client ID",
            MCP_OAUTH_CLIENT_ID_MAX_CHARS,
        )?;
    }
    if let Some(value) = input.scope.as_deref() {
        set_oauth_text(
            &mut table,
            "scope",
            value,
            "OAuth scope",
            MCP_OAUTH_SCOPE_MAX_CHARS,
        )?;
    }
    if let Some(value) = input.redirect_uri.as_deref() {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            table.remove("redirect_uri");
        } else {
            validate_mcp_oauth_redirect_uri(trimmed)?;
            table.insert(
                "redirect_uri".to_owned(),
                toml::Value::String(trimmed.to_owned()),
            );
        }
    }
    if let Some(value) = input.auth_server_metadata_url.as_deref() {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            table.remove("auth_server_metadata_url");
        } else {
            validate_mcp_oauth_metadata_url(trimmed)?;
            table.insert(
                "auth_server_metadata_url".to_owned(),
                toml::Value::String(trimmed.to_owned()),
            );
        }
    }
    if input.remove_client_secret {
        table.remove("client_secret");
    } else if let Some(value) = input.client_secret.as_deref() {
        // Blank keeps the stored secret (same rule as env/header rows).
        if !value.trim().is_empty() {
            if value.chars().count() > MCP_OAUTH_CLIENT_SECRET_MAX_CHARS {
                return Err(format!(
                    "OAuth client secret must be {MCP_OAUTH_CLIENT_SECRET_MAX_CHARS} characters or fewer."
                ));
            }
            if value.chars().any(char::is_control) {
                return Err(
                    "The OAuth client secret cannot contain control characters or line breaks."
                        .to_owned(),
                );
            }
            table.insert(
                "client_secret".to_owned(),
                toml::Value::String(value.to_owned()),
            );
        }
    }
    if table.is_empty() {
        if input.auto || was_explicit_true {
            entry.insert("oauth".to_owned(), toml::Value::Boolean(true));
        } else {
            entry.remove("oauth");
        }
    } else {
        entry.insert("oauth".to_owned(), toml::Value::Table(table));
    }
    Ok(())
}

/// The workbench cannot supply an arbitrary config key or a project path.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LocalFeature {
    AnthropicThinkingTitles,
    AnthropicThinkingUpdates,
    #[serde(rename = "openai_responses_websocket")]
    OpenAiResponsesWebSocket,
    #[serde(rename = "openai_concise_responses")]
    OpenAiConciseResponses,
    McpAppViews,
    // Only dedicated commands may toggle these preferences.
    #[serde(skip_deserializing)]
    CompatibleSkills,
    #[serde(skip_deserializing)]
    GoogleDecisions,
    #[serde(skip_deserializing)]
    OpenAiDecisions,
}

impl LocalFeature {
    fn key(self) -> &'static str {
        match self {
            Self::AnthropicThinkingTitles => "anthropic_thinking_titles",
            Self::AnthropicThinkingUpdates => "anthropic_thinking_updates",
            Self::OpenAiResponsesWebSocket => "openai_responses_websocket",
            Self::OpenAiConciseResponses => "openai_concise_responses",
            Self::McpAppViews => "mcp_app_views",
            Self::CompatibleSkills => "compatible_skills",
            Self::GoogleDecisions => "google_decisions",
            Self::OpenAiDecisions => "openai_decisions",
        }
    }

    pub(crate) fn is_classification(self) -> bool {
        matches!(self, Self::OpenAiDecisions | Self::GoogleDecisions)
    }

    pub(crate) fn effective(self, config: &opencode_integrations::config::Config) -> bool {
        match self {
            Self::AnthropicThinkingTitles => config.anthropic_thinking_titles,
            Self::AnthropicThinkingUpdates => config.anthropic_thinking_updates,
            Self::OpenAiResponsesWebSocket => config.openai_responses_websocket,
            Self::OpenAiConciseResponses => config.openai_concise_responses,
            Self::McpAppViews => config.mcp_app_views,
            Self::CompatibleSkills => config.compatible_skills,
            Self::OpenAiDecisions => config.openai_decisions,
            Self::GoogleDecisions => config.google_decisions,
        }
    }

    fn saved(self, table: &toml::Table) -> bool {
        table.get(self.key()).and_then(toml::Value::as_bool) == Some(true)
    }

    /// Edit exactly one TOML value, keeping comments, whitespace, quoting,
    /// nested keys and multi-line strings byte for byte. Missing booleans
    /// default off. Never overwrite a malformed or non-boolean preference.
    pub(crate) fn edit(self, source: &str, enabled: bool) -> Result<Option<String>, &'static str> {
        const INVALID: &str = "Check your global config before changing this setting.";
        let body = source.strip_prefix('\u{feff}').unwrap_or(source);
        let offset = source.len() - body.len();
        let fields: BTreeMap<String, toml::Spanned<toml::Value>> =
            toml::from_str(body).map_err(|_| INVALID)?;
        let key = self.key();
        let mut updated = source.to_owned();
        if let Some(item) = fields.get(key) {
            let old = item.get_ref().as_bool().ok_or(INVALID)?;
            if old == enabled {
                return Ok(None);
            }
            let span = item.span();
            if body.get(span.clone()) != Some(if old { "true" } else { "false" }) {
                return Err(INVALID);
            }
            updated.replace_range(
                offset + span.start..offset + span.end,
                if enabled { "true" } else { "false" },
            );
        } else if enabled {
            let newline = if body.contains("\r\n") { "\r\n" } else { "\n" };
            updated.insert_str(offset, &format!("{key} = true{newline}"));
        } else {
            return Ok(None);
        }
        Ok(Some(updated))
    }
}

/// Build the settings overview from the global config path + parsed table.
pub fn build_settings_overview(config_path: &Path, table: &toml::Table) -> SettingsOverview {
    SettingsOverview {
        permission_revision: None,
        new_chat_agent: None,
        provider_profiles: None,
        compaction: None,
        lsp_navigation: None,
        lsp_navigation_workspace: None,
        lsp_navigation_blocked: None,
        lsp_navigation_locked: None,
        language_servers: None,
        config_path: config_path.display().to_string(),
        project_model_overrides: None,
        title_model: title_model_setting(table),
        auto_resume: auto_resume_setting(table),
        format_on_edit: opencode_integrations::config::format_on_edit_setting(table),
        local_artifacts: table.get("local_artifacts").and_then(toml::Value::as_bool) == Some(true),
        openai_decisions: LocalFeature::OpenAiDecisions.saved(table),
        decisions_blocked: false,
        openai_decisions_workspace: None,
        google_decisions: LocalFeature::GoogleDecisions.saved(table),
        google_decisions_blocked: false,
        google_decisions_workspace: None,
        compatible_skills: LocalFeature::CompatibleSkills.saved(table),
        compatible_skills_blocked: false,
        compatible_skills_workspace: None,
        compatible_skill_rows: Vec::new(),
        anthropic_thinking_titles: LocalFeature::AnthropicThinkingTitles.saved(table),
        thinking_titles_blocked: false,
        anthropic_thinking_updates: LocalFeature::AnthropicThinkingUpdates.saved(table),
        thinking_updates_blocked: false,
        openai_responses_websocket: LocalFeature::OpenAiResponsesWebSocket.saved(table),
        openai_responses_websocket_blocked: false,
        openai_concise_responses: LocalFeature::OpenAiConciseResponses.saved(table),
        openai_concise_responses_blocked: false,
        mcp_app_views: LocalFeature::McpAppViews.saved(table),
        mcp_app_views_blocked: false,
        session_control: table.get("session_control").and_then(toml::Value::as_bool) == Some(true),
        session_control_blocked: false,
        formatter_count: 0,
        subagent_model: subagent_model_setting(table),
        general_model: general_model_setting(table),
        custom_agents: Vec::new(),
        custom_agent_notices: Vec::new(),
        custom_agent_rows: Vec::new(),
        permissions: permission_settings(table),
        mcp_timeout_defaults: read_mcp_timeout(table.get("mcp").and_then(toml::Value::as_table)),
        mcp_servers: mcp_server_settings(table),
        custom_commands: Vec::new(),
        custom_command_notices: Vec::new(),
        custom_skill_rows: Vec::new(),
        custom_skill_notices: Vec::new(),
        websearch_provider: websearch_provider_setting(table).id().to_owned(),
        // Filled from the T107 env-secret store + process env by the
        // AppRuntime overview attachment; presence-only defaults here.
        tavily_key_set: false,
        exa_key_set: false,
    }
}

/// T86: every custom-skill file row (project + global, including a shadowed
/// global row) for Settings → Skills. The instructions body is user content
/// shown only in the user's own Settings editor.
pub fn custom_skill_rows(entries: &[SkillFileEntry]) -> Vec<CustomSkillRowDto> {
    entries
        .iter()
        .map(|entry| {
            let definition = &entry.definition;
            CustomSkillRowDto {
                id: definition.id.clone(),
                name: definition.name.clone(),
                description: definition.description.clone(),
                body: definition.body.clone(),
                scope: match definition.scope {
                    opencode_integrations::config::ConfigScope::Global => "global",
                    opencode_integrations::config::ConfigScope::Project => "project",
                }
                .to_owned(),
                path: opencode_core::normalize_path(&definition.path),
                overrides_global: entry.overrides_global,
                shadowed: entry.shadowed,
                extra_fields: entry.extra_fields.clone(),
            }
        })
        .collect()
}

/// Custom-command file rows (project + global, T79) for Settings → Commands. Rows stay
/// in the manager's order: for each name the effective project entry first,
/// then a same-named global entry (marked `shadowed`). The template body is
/// user content shown only in the user's own Settings editor; no other file
/// content is exposed.
pub fn custom_command_settings(entries: &[CommandFileEntry]) -> Vec<CustomCommandSettingDto> {
    entries
        .iter()
        .map(|entry| {
            let definition = &entry.definition;
            CustomCommandSettingDto {
                name: definition.name.clone(),
                description: definition.description.clone(),
                argument_hint: definition.argument_hint.clone(),
                agent: definition.agent.clone(),
                model: definition.model.clone(),
                subtask: definition.subtask,
                template: definition.body.clone(),
                scope: match definition.scope {
                    opencode_integrations::config::ConfigScope::Global => "global",
                    opencode_integrations::config::ConfigScope::Project => "project",
                }
                .to_owned(),
                path: opencode_core::normalize_path(&definition.path),
                overrides_global: entry.overrides_global,
                shadowed: entry.shadowed,
                extra_fields: entry.extra_fields.clone(),
            }
        })
        .collect()
}

/// Project loaded custom agent definitions (T52/T65) into the read-only
/// Settings → Models list, sorted by name (the loader map is a `BTreeMap`).
/// Only the name, one-line description, layer scope, mode, configured model
/// override and a compact tool summary are exposed — never the system-prompt
/// body.
pub fn custom_agent_settings(
    agents: &BTreeMap<String, CustomAgentDefinition>,
) -> Vec<CustomAgentSettingDto> {
    agents.values().map(custom_agent_summary).collect()
}

pub(crate) fn custom_agent_summary(agent: &CustomAgentDefinition) -> CustomAgentSettingDto {
    CustomAgentSettingDto {
        name: agent.name.clone(),
        description: agent
            .display_description()
            .unwrap_or("Custom agent")
            .to_owned(),
        scope: match agent.scope {
            opencode_integrations::config::ConfigScope::Global => "global",
            opencode_integrations::config::ConfigScope::Project => "project",
        }
        .to_owned(),
        mode: agent.mode.as_str().to_owned(),
        model: agent.model.clone(),
        tools: agent.tools.summary(),
    }
}

/// T82: every custom-agent file row (project + global, including shadowed,
/// disabled and alias-folder rows) for Settings → Agents. The prompt body is
/// user content shown only in the user's own Settings editor; the old
/// `custom_agents` key keeps its read-only shape.
pub fn custom_agent_rows(entries: &[CustomAgentFileEntry]) -> Vec<CustomAgentRowDto> {
    entries
        .iter()
        .map(|entry| {
            let definition = &entry.definition;
            let (tools_mode, tools_list) = match &definition.tools {
                CustomAgentToolPolicy::Inherit => ("inherit", Vec::new()),
                CustomAgentToolPolicy::Allow(names) => ("allow", names.clone()),
                CustomAgentToolPolicy::Disable(names) => ("except", names.clone()),
            };
            CustomAgentRowDto {
                name: definition.name.clone(),
                description: definition.description.clone(),
                scope: match definition.scope {
                    opencode_integrations::config::ConfigScope::Global => "global",
                    opencode_integrations::config::ConfigScope::Project => "project",
                }
                .to_owned(),
                mode: definition.mode.as_str().to_owned(),
                model: definition.model.clone(),
                tools: definition.tools.summary(),
                tools_mode: tools_mode.to_owned(),
                tools_list,
                temperature: definition.temperature,
                steps: definition.max_steps_per_turn,
                prompt: definition.body.clone(),
                path: opencode_core::normalize_path(&definition.path),
                overrides_global: entry.overrides_global,
                shadowed: entry.shadowed,
                alias: entry.alias,
                hidden: entry.hidden,
                extra_fields: entry.extra_fields.clone(),
                permissions: definition
                    .permissions
                    .iter()
                    .map(agent_permission_rule_dto)
                    .collect(),
            }
        })
        .collect()
}

/// Map one parsed per-agent [`PermissionRule`] (T85) onto the editor DTO:
/// canonical action key, pattern and effect string.
pub fn agent_permission_rule_dto(rule: &PermissionRule) -> AgentPermissionRuleDto {
    AgentPermissionRuleDto {
        action: rule.action.as_str().to_owned(),
        pattern: rule.pattern.clone(),
        effect: match rule.effect {
            PermissionEffect::Allow => "allow",
            PermissionEffect::Ask => "ask",
            PermissionEffect::Deny => "deny",
        }
        .to_owned(),
    }
}

/// Attach the runtime's loaded custom agent definitions and loader notices to
/// a [`SettingsOverview`] built from the global config table.
pub fn attach_custom_agents(
    mut overview: SettingsOverview,
    agents: &BTreeMap<String, CustomAgentDefinition>,
    notices: &[String],
) -> SettingsOverview {
    overview.custom_agents = custom_agent_settings(agents);
    overview.custom_agent_notices = notices.to_vec();
    overview
}

/// Global `title_model` setting: the trimmed non-empty model id, or `None` for
/// **Automatic** (missing/blank/invalid-type entries fall back to Automatic).
pub fn title_model_setting(table: &toml::Table) -> Option<String> {
    table
        .get("title_model")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
}

/// T90: global `auto_resume` setting for background-shell completion
/// auto-resume. Missing, non-boolean or otherwise invalid values fall back to
/// the OpenCode-parity default **on** (`true`).
pub fn auto_resume_setting(table: &toml::Table) -> bool {
    table
        .get("auto_resume")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true)
}

/// T90: persist the top-level global `auto_resume = true|false` preference.
///
/// Only that key is touched; every other key (models, permissions, MCP,
/// custom-agent wiring, unknown keys) is preserved. Project config is never
/// written: auto-resume is a process/desktop-host preference.
pub fn apply_auto_resume(table: &mut toml::Table, enabled: bool) {
    table.insert("auto_resume".to_owned(), toml::Value::Boolean(enabled));
}

/// Persist the global `title_model` preference (`None` = Automatic).
///
/// Only the top-level `title_model` key is touched: `None` removes it (missing
/// means Automatic), `Some(id)` writes the trimmed non-empty id. Every other
/// key is preserved and project config is never touched.
pub fn apply_title_model(table: &mut toml::Table, model: Option<&str>) -> Result<(), String> {
    match model {
        None => {
            table.remove("title_model");
        }
        Some(raw) => {
            let model = raw.trim();
            if model.is_empty() {
                return Err(
                    "Choose a title-generation model, or Automatic to follow the explore model."
                        .to_owned(),
                );
            }
            table.insert(
                "title_model".to_owned(),
                toml::Value::String(model.to_owned()),
            );
        }
    }
    Ok(())
}

/// Largest accepted subagent-role model id length (characters); mirrors the
/// frontend (`SUBAGENT_MODEL_MAX_CHARS` / `GENERAL_MODEL_MAX_CHARS` in
/// `apps/desktop/src/lib/settings.ts`).
const ROLE_MODEL_MAX_CHARS: usize = 200;

/// Largest accepted Explore subagent model id length (characters); mirrors the
/// frontend.
pub const SUBAGENT_MODEL_MAX_CHARS: usize = ROLE_MODEL_MAX_CHARS;

/// Largest accepted General subagent model id length (characters); mirrors the
/// frontend.
pub const GENERAL_MODEL_MAX_CHARS: usize = ROLE_MODEL_MAX_CHARS;

/// Read one global subagent-role model setting: `[agents.<role>] model`.
///
/// Returns the trimmed non-empty model id, or `None` for **Automatic**
/// (missing, blank, non-string or malformed `[agents]` values fall back to
/// Automatic). Other `[agents.*]` entries are ignored here; a project
/// `opencode.toml` override still takes precedence at runtime.
fn role_model_setting(table: &toml::Table, role: &str) -> Option<String> {
    table
        .get("agents")
        .and_then(toml::Value::as_table)
        .and_then(|agents| agents.get(role))
        .and_then(toml::Value::as_table)
        .and_then(|agent| agent.get("model"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
}

/// Global Explore subagent model setting: `[agents.explore] model`.
///
/// Returns the trimmed non-empty model id, or `None` for **Automatic**
/// (missing, blank, non-string or malformed `[agents]` values fall back to
/// Automatic). Other `[agents.*]` entries are ignored here; a project
/// `opencode.toml` `[agents.explore] model` still takes precedence at runtime.
pub fn subagent_model_setting(table: &toml::Table) -> Option<String> {
    role_model_setting(table, "explore")
}

/// Global General subagent model setting (T47): `[agents.general] model`.
///
/// Returns the trimmed non-empty model id, or `None` for **Automatic**
/// (missing, blank, non-string or malformed `[agents]` values fall back to
/// Automatic). A project `opencode.toml` `[agents.general] model` still takes
/// precedence at runtime.
pub fn general_model_setting(table: &toml::Table) -> Option<String> {
    role_model_setting(table, "general")
}

/// Uppercase the first character of a role label for sentence-start messages.
fn sentence_case(label: &str) -> String {
    let mut chars = label.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Validate a desired subagent-role model id: trimmed, non-empty, bounded and
/// free of control characters. Returns the trimmed id; the host command
/// additionally resolves it against the live catalog before anything is
/// written.
fn validate_role_model(raw: &str, label: &str) -> Result<String, String> {
    let model = raw.trim();
    if model.is_empty() {
        return Err(format!(
            "Choose a {label} model, or Automatic to follow the chat model."
        ));
    }
    if model.chars().count() > ROLE_MODEL_MAX_CHARS {
        return Err(format!(
            "{} model ids must be {ROLE_MODEL_MAX_CHARS} characters or fewer.",
            sentence_case(label)
        ));
    }
    if model.chars().any(char::is_control) {
        return Err(format!(
            "{} model ids cannot contain control characters or line breaks.",
            sentence_case(label)
        ));
    }
    Ok(model.to_owned())
}

/// Validate a desired Explore subagent model id: trimmed, non-empty, bounded
/// and free of control characters. Returns the trimmed id; the host command
/// additionally resolves it against the live catalog before anything is
/// written.
pub fn validate_subagent_model(raw: &str) -> Result<String, String> {
    validate_role_model(raw, "subagent")
}

/// Validate a desired General subagent model id (T47): trimmed, non-empty,
/// bounded and free of control characters. Returns the trimmed id; the host
/// command additionally resolves it against the live catalog before anything
/// is written.
pub fn validate_general_model(raw: &str) -> Result<String, String> {
    validate_role_model(raw, "general subagent")
}

/// Persist one global `[agents.<role>] model` preference (`None` = Automatic).
///
/// Only `agents.<role>.model` is touched: `None` removes it (and prunes empty
/// `[agents.<role>]` / `[agents]` tables), `Some(id)` writes the trimmed id
/// into the existing `[agents.<role>]` table (creating it when absent). Every
/// other key — other modes/roles, other keys of the same table and all
/// unrelated keys/tables — is preserved, and project config is never touched.
fn apply_role_model(
    table: &mut toml::Table,
    role: &str,
    label: &str,
    model: Option<&str>,
) -> Result<(), String> {
    match model {
        None => {
            let mut remove_agents = false;
            if let Some(agents_value) = table.get_mut("agents") {
                let Some(agents) = agents_value.as_table_mut() else {
                    return Err(format!(
                        "`[agents]` in the global config is not a table; fix it before changing the {label} model."
                    ));
                };
                if let Some(role_value) = agents.get_mut(role) {
                    let Some(role_table) = role_value.as_table_mut() else {
                        return Err(format!(
                            "`[agents.{role}]` in the global config is not a table; fix it before changing the {label} model."
                        ));
                    };
                    role_table.remove("model");
                    if role_table.is_empty() {
                        agents.remove(role);
                    }
                }
                remove_agents = agents.is_empty();
            }
            if remove_agents {
                table.remove("agents");
            }
        }
        Some(raw) => {
            let model = validate_role_model(raw, label)?;
            let agents = table
                .entry("agents".to_owned())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            let Some(agents_table) = agents.as_table_mut() else {
                return Err(format!(
                    "`[agents]` in the global config is not a table; fix it before changing the {label} model."
                ));
            };
            let role_table = agents_table
                .entry(role.to_owned())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            let Some(role_table) = role_table.as_table_mut() else {
                return Err(format!(
                    "`[agents.{role}]` in the global config is not a table; fix it before changing the {label} model."
                ));
            };
            role_table.insert("model".to_owned(), toml::Value::String(model));
        }
    }
    Ok(())
}

/// Persist the global `[agents.explore] model` preference (`None` = Automatic).
///
/// Only `agents.explore.model` is touched: `None` removes it (and prunes empty
/// `[agents.explore]` / `[agents]` tables), `Some(id)` writes the trimmed id
/// into the existing `[agents.explore]` table (creating it when absent). Every
/// other key — other modes, other `[agents.explore]` keys and all unrelated
/// keys/tables — is preserved, and project config is never touched.
pub fn apply_subagent_model(table: &mut toml::Table, model: Option<&str>) -> Result<(), String> {
    apply_role_model(table, "explore", "subagent", model)
}

/// Persist the global `[agents.general] model` preference (`None` = Automatic,
/// T47).
///
/// Only `agents.general.model` is touched: `None` removes it (and prunes empty
/// `[agents.general]` / `[agents]` tables), `Some(id)` writes the trimmed id
/// into the existing `[agents.general]` table (creating it when absent). Every
/// other key — other modes/roles, other `[agents.general]` keys and all
/// unrelated keys/tables — is preserved, and project config is never touched.
pub fn apply_general_model(table: &mut toml::Table, model: Option<&str>) -> Result<(), String> {
    apply_role_model(table, "general", "general subagent", model)
}

/// Validate a permission pattern the same way the permission engine does.
///
/// Non-empty, bounded, no control characters, and a valid `globset` glob
/// (compiled through the real engine constructor). Returns the trimmed pattern.
pub fn validate_permission_pattern(raw: &str) -> Result<String, String> {
    let pattern = raw.trim();
    if pattern.is_empty() {
        return Err(
            "Enter a permission pattern, for example `git *`, `src/**` or `https://*.example.test`."
                .to_owned(),
        );
    }
    if pattern.chars().count() > PERMISSION_PATTERN_MAX_CHARS {
        return Err(format!(
            "Permission patterns must be {PERMISSION_PATTERN_MAX_CHARS} characters or fewer."
        ));
    }
    if pattern.chars().any(char::is_control) {
        return Err(
            "Permission patterns cannot contain control characters or line breaks.".to_owned(),
        );
    }
    let rule = PermissionRule {
        action: PermissionAction::Read,
        pattern: pattern.to_owned(),
        effect: PermissionEffect::Ask,
        scope: PermissionScope::Global,
    };
    if let Err(error) =
        PermissionEngine::new(EventBus::new(1), [rule], PermissionMode::NonInteractive)
    {
        return Err(error.to_string());
    }
    Ok(pattern.to_owned())
}

/// Add (or update) one global pattern rule for `action`.
///
/// * only the global `[permissions]` table is touched; every other action,
///   unrelated key and the project config are preserved;
/// * a string shorthand (`shell = "ask"`) is converted to a pattern table
///   keeping its effect as the catch-all `"*"` rule, so the existing default
///   is not lost when the first pattern is added;
/// * the `bash` alias for `shell` is normalized to `shell` (like
///   [`apply_permission`]);
/// * setting an existing pattern to the same effect is a no-op (`Ok(false)`),
///   while a different effect updates it in place (`Ok(true)`).
///
/// Returns whether the config changed.
pub fn add_permission_rule(
    table: &mut toml::Table,
    action: &str,
    pattern: &str,
    effect: &str,
) -> Result<bool, String> {
    let action = canonical_action(action)?;
    let effect = canonical_effect(effect)?;
    let pattern = validate_permission_pattern(pattern)?;
    let permissions_value = table
        .entry("permissions".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let Some(permissions) = permissions_value.as_table_mut() else {
        return Err(
            "`permissions` in the global config is not a table; fix or remove it before editing permissions here."
                .to_owned(),
        );
    };
    let keys = permission_keys(action);
    check_single_permission_key(permissions, action)?;
    let existing_key = keys
        .iter()
        .copied()
        .find(|key| permissions.contains_key(*key));
    let mut entries = match existing_key.and_then(|key| permissions.get(key)) {
        Some(toml::Value::String(raw)) => {
            let current = canonical_effect(raw).map_err(|_| {
                format!(
                    "permission `{action}` has an invalid effect `{raw}`; fix or remove it in the global config before adding pattern rules"
                )
            })?;
            let mut entries = toml::Table::new();
            entries.insert("*".to_owned(), toml::Value::String(current.to_owned()));
            entries
        }
        Some(toml::Value::Table(entries)) => entries.clone(),
        Some(_) => {
            return Err(format!(
                "permission `{action}` in the global config must be a string effect or a table of patterns; fix or remove it before adding pattern rules"
            ))
        }
        None => toml::Table::new(),
    };
    let existing_effect = entries
        .get(&pattern)
        .and_then(toml::Value::as_str)
        .and_then(|raw| canonical_effect(raw).ok());
    // Only a no-op when the rule already has this effect, the action is stored
    // under its canonical key and no `bash` alias key would be left behind.
    let only_canonical = existing_key == Some(action)
        && keys
            .iter()
            .all(|key| *key == action || !permissions.contains_key(*key));
    if existing_effect == Some(effect) && only_canonical {
        return Ok(false);
    }
    entries.insert(pattern, toml::Value::String(effect.to_owned()));
    for key in keys {
        permissions.remove(*key);
    }
    permissions.insert(action.to_owned(), toml::Value::Table(entries));
    Ok(true)
}

/// Remove one global pattern rule for `action` (matching both pattern and
/// effect, so a stale UI cannot remove a rule that changed underneath it).
///
/// Removing the last pattern removes the action's table key entirely (a
/// missing action falls back to `ask`, the engine fallback) and normalizes the
/// `bash` alias to `shell`. A string shorthand is not a pattern table and
/// returns a clean error. Every other action/key is preserved.
pub fn remove_permission_rule(
    table: &mut toml::Table,
    action: &str,
    pattern: &str,
    effect: &str,
) -> Result<(), String> {
    let action = canonical_action(action)?;
    let effect = canonical_effect(effect)?;
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return Err("Choose a pattern rule to remove.".to_owned());
    }
    let keys = permission_keys(action);
    let Some(permissions) = table.get("permissions").and_then(toml::Value::as_table) else {
        return Err(format!(
            "No pattern rules are configured for `{action}`; refresh and try again."
        ));
    };
    check_single_permission_key(permissions, action)?;
    let Some(existing_key) = keys
        .iter()
        .copied()
        .find(|key| permissions.contains_key(*key))
    else {
        return Err(format!(
            "No pattern rules are configured for `{action}`; refresh and try again."
        ));
    };
    let Some(toml::Value::Table(current_entries)) = permissions.get(existing_key) else {
        return Err(format!(
            "`{action}` uses a single rule, not a pattern table; nothing to remove."
        ));
    };
    let Some(raw_effect) = current_entries.get(pattern).and_then(toml::Value::as_str) else {
        return Err(format!(
            "Pattern rule `{pattern}` was not found for `{action}`; refresh and try again."
        ));
    };
    if canonical_effect(raw_effect).ok() != Some(effect) {
        return Err(format!(
            "Pattern rule `{pattern}` for `{action}` is `{raw_effect}`, not `{effect}`; refresh and try again."
        ));
    }
    let mut entries = current_entries.clone();
    entries.remove(pattern);
    let Some(permissions) = table
        .get_mut("permissions")
        .and_then(toml::Value::as_table_mut)
    else {
        return Err(
            "`permissions` in the global config is not a table; fix or remove it before editing permissions here."
                .to_owned(),
        );
    };
    for key in keys {
        permissions.remove(*key);
    }
    if !entries.is_empty() {
        permissions.insert(action.to_owned(), toml::Value::Table(entries));
    }
    Ok(())
}

/// Replace one action's global permission rules with a single string entry.
///
/// Only `[permissions]` (and the `bash` alias for `shell`) is touched; an
/// existing `[permissions.<action>]` pattern table for that action is replaced
/// as documented in the UI. Other keys/tables are preserved.
pub fn apply_permission(table: &mut toml::Table, action: &str, effect: &str) -> Result<(), String> {
    let action = canonical_action(action)?;
    let effect = canonical_effect(effect)?;
    let permissions_value = table
        .entry("permissions".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let Some(permissions) = permissions_value.as_table_mut() else {
        return Err(
            "`permissions` in the global config is not a table; fix or remove it before editing permissions here."
                .to_owned(),
        );
    };
    for key in permission_keys(action) {
        permissions.remove(*key);
    }
    permissions.insert(action.to_owned(), toml::Value::String(effect.to_owned()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(source: &str) -> toml::Table {
        source.parse::<toml::Table>().expect("valid toml")
    }

    fn mcp_entry<'a>(parsed: &'a toml::Table, name: &str) -> &'a toml::Table {
        parsed
            .get("mcp")
            .and_then(toml::Value::as_table)
            .and_then(|mcp| mcp.get("servers"))
            .and_then(toml::Value::as_table)
            .and_then(|servers| servers.get(name))
            .and_then(toml::Value::as_table)
            .expect("mcp server entry")
    }

    #[test]
    fn missing_permissions_fall_back_to_ask_and_all_eight_are_listed_in_order() {
        let settings = permission_settings(&table(""));
        assert_eq!(
            settings
                .iter()
                .map(|s| s.action.as_str())
                .collect::<Vec<_>>(),
            PERMISSION_ACTIONS
        );
        assert!(settings
            .iter()
            .all(|s| s.effect == "ask" && !s.has_pattern_rules && s.pattern_count == 0));
    }

    #[test]
    fn pattern_tables_report_catch_all_uniform_and_mixed_effects() {
        let parsed = table(
            r#"
[permissions]
edit = "deny"
read = "allow"

[permissions.glob]
"**/*.rs" = "deny"
"*.md" = "allow"

[permissions.grep]
"src/**" = "allow"
"tests/**" = "allow"

[permissions.shell]
"*" = "allow"
"rm *" = "deny"

[permissions.bash]
"*" = "deny"
"#,
        );
        let glob = permission_setting(&parsed, "glob");
        assert_eq!(glob.effect, "ask", "mixed pattern table is conservative");
        assert!(glob.has_pattern_rules);
        assert_eq!(glob.pattern_count, 2);
        assert_eq!(permission_setting(&parsed, "grep").effect, "allow");
        assert!(permission_setting(&parsed, "grep").has_pattern_rules);
        let shell = permission_setting(&parsed, "shell");
        assert_eq!(
            shell.effect, "allow",
            "catch-all * rule wins; shell key before bash"
        );
        assert_eq!(permission_setting(&parsed, "edit").effect, "deny");
        assert_eq!(permission_setting(&parsed, "read").effect, "allow");
    }

    #[test]
    fn mcp_pattern_rules_allow_ask_and_deny_individual_mcp_tools() {
        let mut parsed = table("[permissions]\nshell = \"allow\"\n");
        // `shell = allow` says nothing about MCP tools: the action is missing and
        // falls back to the engine's Ask default.
        let mcp = permission_setting(&parsed, "mcp");
        assert_eq!(mcp.action, "mcp");
        assert_eq!(mcp.effect, "ask");
        assert!(!mcp.has_pattern_rules);
        assert!(mcp.rules.is_empty());
        assert_eq!(
            permission_setting(&parsed, "shell").effect,
            "allow",
            "shell stays independent of the mcp action"
        );

        // Per-tool pattern rules for `[permissions.mcp]`: catch-all allow, server
        // prefix allow, then specific Ask / Deny overrides.
        assert!(add_permission_rule(&mut parsed, "mcp", "*", "allow").expect("mcp catch-all"));
        assert!(add_permission_rule(&mut parsed, "mcp", "qastdio_*", "allow").expect("prefix"));
        assert!(add_permission_rule(&mut parsed, "mcp", "qastdio_echo", "ask").expect("ask tool"));
        assert!(
            add_permission_rule(&mut parsed, "mcp", "qastdio_danger", "deny").expect("deny tool")
        );
        let mcp = permission_setting(&parsed, "mcp");
        assert!(mcp.has_pattern_rules);
        assert_eq!(mcp.pattern_count, 4);
        assert_eq!(
            mcp.effect, "allow",
            "a catch-all `*` rule reports its effect for the simple setting"
        );
        assert_eq!(
            mcp.rules
                .iter()
                .map(|rule| (rule.pattern.as_str(), rule.effect.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("*", "allow"),
                ("qastdio_*", "allow"),
                ("qastdio_echo", "ask"),
                ("qastdio_danger", "deny"),
            ],
            "rules are listed in engine evaluation order (catch-all first, last match wins)"
        );
        // Other actions are untouched by mcp rule edits.
        assert_eq!(permission_setting(&parsed, "shell").effect, "allow");
        assert!(!permission_setting(&parsed, "shell").has_pattern_rules);

        // Simple replacement writes the `mcp` string key and drops the table.
        apply_permission(&mut parsed, "mcp", "deny").expect("apply mcp");
        let mcp = permission_setting(&parsed, "mcp");
        assert_eq!(mcp.effect, "deny");
        assert!(!mcp.has_pattern_rules);
        assert_eq!(permission_setting(&parsed, "shell").effect, "allow");

        // Removing the last mcp pattern cleans up the action key (Ask fallback).
        let mut mcp_only = table("[permissions.mcp]\n\"qastdio_echo\" = \"ask\"\n");
        remove_permission_rule(&mut mcp_only, "mcp", "qastdio_echo", "ask").expect("remove mcp");
        let mcp = permission_setting(&mcp_only, "mcp");
        assert_eq!(mcp.effect, "ask");
        assert!(!mcp.has_pattern_rules);
        assert!(!mcp_only
            .get("permissions")
            .and_then(toml::Value::as_table)
            .expect("permissions table")
            .contains_key("mcp"));
    }

    #[test]
    fn mcp_disabled_registration_stays_off_until_an_explicit_toggle_clears_stale_skill_access() {
        for flags in [
            "disabled=true",
            "disabled=true\nenabled=true",
            "disabled=false\nenabled=false",
            "disabled='bad'",
        ] {
            let mut parsed=table(&format!("[mcp.servers.docs]\ntransport='stdio'\ncommand='node'\nskills=true\n{flags}\n[mcp.servers.other]\ndisabled=true\n"));
            let rows = mcp_server_settings(&parsed);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].name, "docs");
            assert!(!rows[0].enabled);
            let original = parsed.clone();
            assert!(set_mcp_server_enabled(&mut parsed, "other", true).is_err());
            assert_eq!(parsed, original);
            assert!(set_mcp_server_enabled(&mut parsed, "docs", true).unwrap());
            let entry = mcp_entry(&parsed, "docs");
            assert!(entry.get("disabled").is_none() && entry.get("skills").is_none());
            assert_eq!(
                entry.get("enabled").and_then(toml::Value::as_bool),
                Some(true)
            );
            assert!(mcp_server_settings(&parsed)[0].enabled);
            assert!(!set_mcp_server_enabled(&mut parsed, "docs", true).unwrap());
            assert!(set_mcp_server_enabled(&mut parsed, "docs", false).unwrap());
            assert!(!mcp_server_settings(&parsed)[0].enabled);
            assert_eq!(mcp_entry(&parsed, "other"), mcp_entry(&original, "other"));
        }
    }

    #[test]
    fn mcp_overview_is_global_only_and_never_exposes_env_or_header_values() {
        let parsed = table(
            r#"
[mcp.servers.zeta]
transport = "stdio"
command = "zeta-mcp"
args = ["--stdio", "--verbose"]
env = { ZETA_SECRET = "top-secret-value" }
enabled = true

[mcp.servers.alpha]
transport = "streamable_http"
url = "https://mcp.example.test/sse"
headers = { Authorization = "Bearer super-secret-token" }
enabled = false
"#,
        );
        let servers = mcp_server_settings(&parsed);
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].name, "alpha");
        assert_eq!(servers[0].transport, "http");
        assert_eq!(servers[0].summary, "https://mcp.example.test/sse");
        assert!(!servers[0].enabled);
        assert_eq!(servers[0].url, "https://mcp.example.test/sse");
        assert!(servers[0].command.is_empty());
        assert!(servers[0].args.is_empty());
        assert_eq!(servers[0].header_keys, vec!["Authorization"]);
        assert!(servers[0].env_keys.is_empty());
        assert_eq!(servers[1].name, "zeta");
        assert_eq!(servers[1].transport, "stdio");
        assert_eq!(servers[1].summary, "zeta-mcp --stdio --verbose");
        assert_eq!(servers[1].command, "zeta-mcp");
        assert_eq!(servers[1].args, vec!["--stdio", "--verbose"]);
        assert!(servers[1].url.is_empty());
        assert_eq!(servers[1].env_keys, vec!["ZETA_SECRET"]);
        assert!(servers[1].header_keys.is_empty());
        assert!(servers[1].enabled);
        let json = serde_json::to_string(&servers).expect("serialize servers");
        assert!(
            !json.contains("top-secret-value") && !json.contains("super-secret-token"),
            "no env/header values in DTO: {json}"
        );
        // Key *names* (not values) are exposed so the edit form can show
        // "configured — leave blank to keep" rows without receiving a secret.
        assert!(json.contains("ZETA_SECRET"));
        assert!(json.contains("Authorization"));
    }

    #[test]
    fn mcp_overview_hides_url_credentials_and_query_tokens_in_summary_but_keeps_exact_edit_url() {
        let parsed = table(
            r#"
[mcp.servers.secret-url]
transport = "streamable_http"
url = "https://user:pass@mcp.example.test:8443/mcp?token=query-secret#frag"
headers = { Authorization = "Bearer header-secret" }

[mcp.servers.plain]
transport = "http"
url = "http://localhost:3000/mcp"
"#,
        );
        let servers = mcp_server_settings(&parsed);
        let secret_url = servers
            .iter()
            .find(|server| server.name == "secret-url")
            .expect("secret-url row");
        assert_eq!(
            secret_url.summary, "https://mcp.example.test:8443/mcp",
            "display summary strips userinfo, query and fragment"
        );
        assert!(!secret_url.summary.contains("pass"));
        assert!(!secret_url.summary.contains("query-secret"));
        assert_eq!(
            secret_url.url, "https://user:pass@mcp.example.test:8443/mcp?token=query-secret#frag",
            "the edit form still receives the exact URL to prefill"
        );
        assert_eq!(secret_url.header_keys, vec!["Authorization"]);
        let plain = servers
            .iter()
            .find(|server| server.name == "plain")
            .expect("plain row");
        assert_eq!(plain.summary, "http://localhost:3000/mcp");
        assert_eq!(plain.url, "http://localhost:3000/mcp");
        let row_json = serde_json::to_string(secret_url).expect("row json");
        assert!(
            !row_json.contains("header-secret"),
            "header values never appear in the overview: {row_json}"
        );
    }

    #[test]
    fn apply_permission_replaces_only_that_action_including_bash_alias() {
        let mut parsed = table(
            r#"
default_model = "muse-ember-1.1"
reasoning_effort = "high"

[permissions]
read = "allow"

[permissions.edit]
"src/**" = "allow"

[permissions.glob]
"**/*.rs" = "allow"

[permissions.bash]
"*" = "deny"

[mcp.servers.demo]
transport = "stdio"
command = "demo"
"#,
        );
        apply_permission(&mut parsed, "edit", "ask").expect("edit → ask");
        apply_permission(&mut parsed, "shell", "allow").expect("shell → allow");
        assert_eq!(permission_setting(&parsed, "edit").effect, "ask");
        assert!(!permission_setting(&parsed, "edit").has_pattern_rules);
        assert_eq!(permission_setting(&parsed, "shell").effect, "allow");
        assert!(!permission_setting(&parsed, "shell").has_pattern_rules);
        let permissions = parsed
            .get("permissions")
            .and_then(toml::Value::as_table)
            .expect("permissions table");
        assert!(
            !permissions.contains_key("bash"),
            "bash alias is replaced by shell"
        );
        assert_eq!(
            permissions.get("edit").and_then(toml::Value::as_str),
            Some("ask")
        );
        assert!(
            permissions.contains_key("glob"),
            "other action pattern rules preserved"
        );
        assert_eq!(
            permissions.get("read").and_then(toml::Value::as_str),
            Some("allow")
        );
        assert_eq!(
            parsed.get("default_model").and_then(toml::Value::as_str),
            Some("muse-ember-1.1")
        );
        assert_eq!(
            parsed.get("reasoning_effort").and_then(toml::Value::as_str),
            Some("high")
        );
        assert!(parsed.get("mcp").is_some(), "mcp servers preserved");
    }

    #[test]
    fn invalid_actions_and_effects_are_clean_errors() {
        assert!(canonical_action("bogus")
            .expect_err("bad action")
            .contains("unknown permission action"));
        assert!(canonical_effect("maybe")
            .expect_err("bad effect")
            .contains("unknown permission effect"));
        let mut parsed = table("");
        assert!(apply_permission(&mut parsed, "edit", "always").is_err());
        assert!(apply_permission(&mut parsed, "plugin", "allow").is_err());
        let mut broken = table("permissions = \"wide-open\"\n");
        let error =
            apply_permission(&mut broken, "edit", "ask").expect_err("non-table permissions");
        assert!(
            error.contains("`permissions` in the global config is not a table"),
            "{error}"
        );
    }

    // -----------------------------------------------------------------------
    // T13: MCP server management
    // -----------------------------------------------------------------------

    fn kv(key: &str, value: &str) -> McpKeyValueInput {
        McpKeyValueInput {
            key: key.to_owned(),
            value: value.to_owned(),
        }
    }

    fn stdio_input(name: &str, command: &str, args: &[&str]) -> McpServerInput {
        McpServerInput {
            name: name.to_owned(),
            protocol: None,
            timeout: None,
            original_name: None,
            transport: "stdio".to_owned(),
            command: command.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            url: String::new(),
            env: Vec::new(),
            headers: Vec::new(),
            remove_env_keys: Vec::new(),
            remove_header_keys: Vec::new(),
            enabled: true,
            cwd: None,
            share_cwd: None,
            oauth: None,
        }
    }

    fn http_input(name: &str, url: &str) -> McpServerInput {
        McpServerInput {
            name: name.to_owned(),
            protocol: None,
            timeout: None,
            original_name: None,
            transport: "http".to_owned(),
            command: String::new(),
            args: Vec::new(),
            url: url.to_owned(),
            env: Vec::new(),
            headers: Vec::new(),
            remove_env_keys: Vec::new(),
            remove_header_keys: Vec::new(),
            enabled: true,
            cwd: None,
            share_cwd: None,
            oauth: None,
        }
    }

    fn edit(target: &McpServerInput) -> McpServerInput {
        let mut next = target.clone();
        next.original_name = Some(target.name.clone());
        next
    }

    #[test]
    fn stdio_root_requires_explicit_review_and_preserves_only_the_same_local_launch() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let cwd = path.to_str().unwrap();
        #[cfg(windows)]
        let cwd = cwd.strip_prefix(r"\\?\").unwrap_or(cwd);
        let mut parsed = table("");
        let mut add = stdio_input("tool", "example", &["start"]);
        add.cwd = Some(cwd.to_owned());
        add.share_cwd = Some(true);
        apply_mcp_server(&mut parsed, &add).unwrap();
        let row = mcp_server_settings(&parsed).remove(0);
        assert_eq!(row.cwd.as_deref(), Some(cwd));
        assert!(row.share_cwd);
        let enabled = serde_json::to_value(&row).unwrap();
        assert_eq!(enabled["cwd"], cwd);
        assert_eq!(enabled["share_cwd"], true);
        assert!(!row.summary.contains(cwd));
        let registered = parsed.clone();
        let mut older = edit(&add);
        older.cwd = None;
        older.share_cwd = None;
        older.enabled = false;
        apply_mcp_server(&mut parsed, &older).unwrap();
        assert!(mcp_server_settings(&parsed)[0].share_cwd);
        older.command = "other".to_owned();
        apply_mcp_server(&mut parsed, &older).unwrap();
        assert!(!mcp_server_settings(&parsed)[0].share_cwd);
        assert_eq!(mcp_server_settings(&parsed)[0].cwd.as_deref(), Some(cwd));

        let mut off = edit(&add);
        off.share_cwd = Some(false);
        let mut stored = registered.clone();
        apply_mcp_server(&mut stored, &off).unwrap();
        assert_eq!(mcp_server_settings(&stored)[0].cwd.as_deref(), Some(cwd));
        assert!(!mcp_server_settings(&stored)[0].share_cwd);
        let disabled = serde_json::to_value(&mcp_server_settings(&stored)[0]).unwrap();
        assert_eq!(disabled["cwd"], cwd);
        assert!(disabled.get("share_cwd").is_none());
        off.cwd = Some(String::new());
        apply_mcp_server(&mut stored, &off).unwrap();
        assert_eq!(mcp_server_settings(&stored)[0].cwd, None);

        for path in [
            None,
            Some("".to_owned()),
            Some("relative-sensitive".to_owned()),
        ] {
            let mut bad = edit(&add);
            bad.cwd = path;
            let mut saved = registered.clone();
            assert!(!apply_mcp_server(&mut saved, &bad)
                .unwrap_err()
                .contains("sensitive"));
            assert_eq!(saved, registered);
        }
        let mut remote = http_input("other", "https://example.invalid");
        remote.share_cwd = Some(true);
        assert!(apply_mcp_server(&mut parsed, &remote).is_err());
    }

    fn sample_config() -> toml::Table {
        table(
            r#"
default_model = "muse-ember-1.1"
reasoning_effort = "high"
compaction_threshold = 0.7
future_key = "keep-me"

[permissions]
read = "allow"
edit = "deny"

[permissions.shell]
"*" = "ask"

[agents.build]
model = "muse-ember-1.1"

[future_table]
nested = [1, 2, 3]
flag = true

[mcp.servers.existing]
transport = "stdio"
command = "existing-mcp"
args = ["--serve"]
env = { EXISTING_TOKEN = "existing-secret-value" }
enabled = true
"#,
        )
    }

    #[test]
    fn mcp_add_edit_toggle_remove_round_trip_preserves_other_keys_and_secrets() {
        let mut parsed = sample_config();
        let baseline = parsed.clone();

        // --- add a stdio server with env secrets --------------------------
        let mut add = stdio_input("local", "node", &["server.js", "--stdio"]);
        add.env = vec![
            kv("API_TOKEN", "env-secret-one"),
            kv("MODE", "test"),
            kv("BAD-NAME", "x"),
        ];
        let error = apply_mcp_server(&mut parsed, &add).expect_err("bad env key");
        assert!(
            error.contains("Invalid environment variable name"),
            "{error}"
        );
        assert_eq!(parsed, baseline, "validation error leaves config untouched");
        add.env.retain(|entry| entry.key != "BAD-NAME");
        assert_eq!(
            apply_mcp_server(&mut parsed, &add).expect("add local"),
            "local"
        );
        let overview = mcp_server_settings(&parsed);
        let local = overview
            .iter()
            .find(|server| server.name == "local")
            .expect("local listed");
        assert_eq!(local.transport, "stdio");
        assert_eq!(local.command, "node");
        assert_eq!(local.args, vec!["server.js", "--stdio"]);
        assert_eq!(local.summary, "node server.js --stdio");
        assert_eq!(local.env_keys, vec!["API_TOKEN", "MODE"]);
        assert!(local.header_keys.is_empty());
        assert!(local.enabled);
        let wire = serde_json::to_string(&overview).expect("serialize overview");
        assert!(
            !wire.contains("env-secret-one"),
            "env value must not leak: {wire}"
        );
        assert!(!wire.contains("existing-secret-value"));
        assert!(
            wire.contains("API_TOKEN"),
            "key name is exposed for the form"
        );

        // Adding the same name again is a collision, not an overwrite.
        let collision = apply_mcp_server(&mut parsed, &add).expect_err("add collision");
        assert!(collision.contains("already exists"), "{collision}");

        // --- edit: keep blank secret, replace provided, add keys -----------
        let mut edit_local = edit(&add);
        edit_local.args = vec!["server-v2.js".to_owned()];
        edit_local.env = vec![
            kv("API_TOKEN", ""),
            kv("MODE", "prod"),
            kv("NEW_TOKEN", "env-secret-two"),
        ];
        apply_mcp_server(&mut parsed, &edit_local).expect("edit local");
        let env = parsed
            .get("mcp")
            .and_then(toml::Value::as_table)
            .and_then(|mcp| mcp.get("servers"))
            .and_then(toml::Value::as_table)
            .and_then(|servers| servers.get("local"))
            .and_then(toml::Value::as_table)
            .and_then(|entry| entry.get("env"))
            .and_then(toml::Value::as_table)
            .expect("local env table");
        assert_eq!(
            env.get("API_TOKEN").and_then(toml::Value::as_str),
            Some("env-secret-one"),
            "blank value keeps the stored secret"
        );
        assert_eq!(
            env.get("MODE").and_then(toml::Value::as_str),
            Some("prod"),
            "provided value replaces the stored value"
        );
        assert_eq!(
            env.get("NEW_TOKEN").and_then(toml::Value::as_str),
            Some("env-secret-two")
        );
        let local = mcp_server_settings(&parsed)
            .into_iter()
            .find(|server| server.name == "local")
            .expect("local listed");
        assert_eq!(local.args, vec!["server-v2.js"]);

        // Explicit removal drops only the listed key.
        let mut remove_mode = edit_local;
        remove_mode.env = vec![kv("API_TOKEN", "")];
        remove_mode.remove_env_keys = vec!["MODE".to_owned(), "NEW_TOKEN".to_owned()];
        apply_mcp_server(&mut parsed, &remove_mode).expect("remove MODE + NEW_TOKEN");
        let local = mcp_server_settings(&parsed)
            .into_iter()
            .find(|server| server.name == "local")
            .expect("local listed");
        assert_eq!(local.env_keys, vec!["API_TOKEN"]);
        // Re-providing a key with a value after listing it for removal re-adds it.
        let mut readd = edit(&remove_mode);
        readd.remove_env_keys = vec!["MODE".to_owned()];
        readd.env = vec![kv("API_TOKEN", ""), kv("MODE", "back")];
        apply_mcp_server(&mut parsed, &readd).expect("re-add removed key");
        let env = parsed
            .get("mcp")
            .and_then(toml::Value::as_table)
            .and_then(|mcp| mcp.get("servers"))
            .and_then(toml::Value::as_table)
            .and_then(|servers| servers.get("local"))
            .and_then(toml::Value::as_table)
            .and_then(|entry| entry.get("env"))
            .and_then(toml::Value::as_table)
            .expect("local env table");
        assert_eq!(env.get("MODE").and_then(toml::Value::as_str), Some("back"));
        assert_eq!(
            env.get("API_TOKEN").and_then(toml::Value::as_str),
            Some("env-secret-one")
        );

        // Editing a server that no longer exists is a clean refresh hint.
        let mut missing = edit(&add);
        missing.name = "ghost".to_owned();
        missing.original_name = Some("ghost".to_owned());
        let error = apply_mcp_server(&mut parsed, &missing).expect_err("missing edit");
        assert!(error.contains("no longer exists"), "{error}");
        let mut rename_collision = edit(&add);
        rename_collision.name = "existing".to_owned();
        let error = apply_mcp_server(&mut parsed, &rename_collision).expect_err("rename collision");
        assert!(error.contains("already exists"), "{error}");

        // --- switch to HTTP: env is dropped, headers are kept as secrets ----
        let mut to_http = http_input("local", "https://mcp.example.test/mcp");
        to_http.original_name = Some("local".to_owned());
        to_http.headers = vec![
            kv("Authorization", "Bearer header-secret-one"),
            kv("X-Trace", "on"),
        ];
        apply_mcp_server(&mut parsed, &to_http).expect("switch local to http");
        let local = mcp_server_settings(&parsed)
            .into_iter()
            .find(|server| server.name == "local")
            .expect("local listed");
        assert_eq!(local.transport, "http");
        assert_eq!(local.summary, "https://mcp.example.test/mcp");
        assert_eq!(local.url, "https://mcp.example.test/mcp");
        assert!(local.command.is_empty());
        assert!(local.args.is_empty());
        assert!(
            local.env_keys.is_empty(),
            "stdio env dropped on transport switch"
        );
        assert_eq!(local.header_keys, vec!["Authorization", "X-Trace"]);
        let local_entry = parsed
            .get("mcp")
            .and_then(toml::Value::as_table)
            .and_then(|mcp| mcp.get("servers"))
            .and_then(toml::Value::as_table)
            .and_then(|servers| servers.get("local"))
            .and_then(toml::Value::as_table)
            .expect("local entry");
        assert!(
            local_entry.get("env").is_none(),
            "stdio env must not linger on an HTTP server"
        );
        let headers = local_entry
            .get("headers")
            .and_then(toml::Value::as_table)
            .expect("headers");
        assert_eq!(
            headers.get("Authorization").and_then(toml::Value::as_str),
            Some("Bearer header-secret-one")
        );

        // HTTP edit: keep blank Authorization, add X-New, remove X-Trace via list.
        let mut edit_http = edit(&to_http);
        edit_http.headers = vec![kv("Authorization", ""), kv("X-New", "new-header-value")];
        edit_http.remove_header_keys = vec!["X-Trace".to_owned()];
        apply_mcp_server(&mut parsed, &edit_http).expect("edit http");
        let headers = parsed
            .get("mcp")
            .and_then(toml::Value::as_table)
            .and_then(|mcp| mcp.get("servers"))
            .and_then(toml::Value::as_table)
            .and_then(|servers| servers.get("local"))
            .and_then(toml::Value::as_table)
            .and_then(|entry| entry.get("headers"))
            .and_then(toml::Value::as_table)
            .expect("headers");
        assert_eq!(
            headers.get("Authorization").and_then(toml::Value::as_str),
            Some("Bearer header-secret-one"),
            "blank header keeps the stored secret"
        );
        assert_eq!(
            headers.get("X-New").and_then(toml::Value::as_str),
            Some("new-header-value")
        );
        assert!(headers.get("X-Trace").is_none(), "explicit removal wins");
        let wire = serde_json::to_string(&mcp_server_settings(&parsed)).expect("serialize");
        assert!(!wire.contains("header-secret-one"), "{wire}");
        assert!(!wire.contains("new-header-value"), "{wire}");
        assert!(wire.contains("Authorization"));

        // --- toggle: only the enabled flag changes --------------------------
        assert!(set_mcp_server_enabled(&mut parsed, "local", false).expect("disable"));
        assert!(!set_mcp_server_enabled(&mut parsed, "local", false).expect("already disabled"));
        let local = mcp_server_settings(&parsed)
            .into_iter()
            .find(|server| server.name == "local")
            .expect("local listed");
        assert!(!local.enabled);
        let entry = parsed
            .get("mcp")
            .and_then(toml::Value::as_table)
            .and_then(|mcp| mcp.get("servers"))
            .and_then(toml::Value::as_table)
            .and_then(|servers| servers.get("local"))
            .and_then(toml::Value::as_table)
            .expect("entry");
        assert_eq!(
            entry.get("url").and_then(toml::Value::as_str),
            Some("https://mcp.example.test/mcp")
        );
        assert_eq!(
            entry
                .get("headers")
                .and_then(toml::Value::as_table)
                .and_then(|headers| headers.get("Authorization"))
                .and_then(toml::Value::as_str),
            Some("Bearer header-secret-one"),
            "disable preserves connection config"
        );
        assert!(set_mcp_server_enabled(&mut parsed, "local", true).expect("enable"));
        assert!(
            mcp_server_settings(&parsed)
                .iter()
                .find(|server| server.name == "local")
                .expect("local")
                .enabled
        );

        // --- add a second server and remove only the target -----------------
        let mut zeta = stdio_input("zeta", "zeta-mcp", &[]);
        zeta.enabled = false;
        apply_mcp_server(&mut parsed, &zeta).expect("add zeta");
        assert_eq!(
            remove_mcp_server(&mut parsed, "local").expect("remove local"),
            "local"
        );
        let overview = mcp_server_settings(&parsed);
        assert_eq!(
            overview
                .iter()
                .map(|server| server.name.as_str())
                .collect::<Vec<_>>(),
            vec!["existing", "zeta"],
            "only local removed; existing and zeta kept"
        );
        assert_eq!(
            remove_mcp_server(&mut parsed, "zeta").expect("remove zeta"),
            "zeta"
        );
        assert!(remove_mcp_server(&mut parsed, "zeta")
            .expect_err("already removed")
            .contains("was not found"));
        assert_eq!(
            mcp_server_settings(&parsed)
                .iter()
                .map(|server| server.name.as_str())
                .collect::<Vec<_>>(),
            vec!["existing"]
        );
        // Existing server's secret is intact after all the unrelated edits.
        let existing = parsed
            .get("mcp")
            .and_then(toml::Value::as_table)
            .and_then(|mcp| mcp.get("servers"))
            .and_then(toml::Value::as_table)
            .and_then(|servers| servers.get("existing"))
            .and_then(toml::Value::as_table)
            .and_then(|entry| entry.get("env"))
            .and_then(toml::Value::as_table)
            .expect("existing env");
        assert_eq!(
            existing.get("EXISTING_TOKEN").and_then(toml::Value::as_str),
            Some("existing-secret-value")
        );
        // Removing the last server cleans up empty mcp tables but keeps everything else.
        remove_mcp_server(&mut parsed, "existing").expect("remove existing");
        assert!(parsed.get("mcp").is_none(), "empty mcp tables cleaned up");
        let mut expected = baseline;
        expected.remove("mcp");
        assert_eq!(
            parsed, expected,
            "only MCP servers changed; every other key preserved"
        );
    }

    #[test]
    fn mcp_validation_errors_are_clean_and_do_not_mutate_the_config() {
        let mut parsed = sample_config();
        let before = parsed.clone();

        for bad_name in [
            "",
            "   ",
            "Bad",
            "has space",
            "_leading",
            "-leading",
            "dot.name",
            "Ünicode",
        ] {
            let input = stdio_input(bad_name, "node", &[]);
            let error = apply_mcp_server(&mut parsed, &input).expect_err("bad name");
            assert!(
                error.contains("server name") || error.contains("Server name"),
                "name `{bad_name}`: {error}"
            );
        }
        let long_name = "a".repeat(MCP_NAME_MAX_CHARS + 1);
        assert!(
            apply_mcp_server(&mut parsed, &stdio_input(&long_name, "node", &[]))
                .expect_err("long name")
                .contains("characters or fewer")
        );

        let mut bad_transport = stdio_input("ok", "node", &[]);
        bad_transport.transport = "sse".to_owned();
        assert!(apply_mcp_server(&mut parsed, &bad_transport)
            .expect_err("bad transport")
            .contains("Unsupported MCP transport"));

        // stdio: command required, args bounded, control chars rejected.
        let mut no_command = stdio_input("ok", "   ", &[]);
        no_command.command = "  ".to_owned();
        assert!(apply_mcp_server(&mut parsed, &no_command)
            .expect_err("missing command")
            .contains("Enter the command"));
        let too_many_args: Vec<String> = (0..=MCP_LIST_MAX_ENTRIES)
            .map(|index| format!("--arg{index}"))
            .collect();
        let mut many_args = stdio_input("ok", "node", &[]);
        many_args.args = too_many_args;
        assert!(apply_mcp_server(&mut parsed, &many_args)
            .expect_err("too many args")
            .contains("at most"));
        let mut control_arg = stdio_input("ok", "node", &[]);
        control_arg.args = vec!["bad\u{0007}arg".to_owned()];
        assert!(apply_mcp_server(&mut parsed, &control_arg)
            .expect_err("control arg")
            .contains("control characters"));

        // http: URL required, http/https only, full host, no whitespace.
        for bad_url in [
            "",
            "ftp://mcp.example.test/sse",
            "https://",
            "https:///path",
            "https://mcp example.test/sse",
            "mcp.example.test/sse",
        ] {
            let error =
                apply_mcp_server(&mut parsed, &http_input("ok", bad_url)).expect_err("bad url");
            assert!(
                error.contains("URL") || error.contains("url"),
                "url `{bad_url}`: {error}"
            );
        }
        // Accepted URL spellings: https host, http localhost, http IPv4.
        for good_url in [
            "https://mcp.example.test/sse",
            "http://localhost:3000/mcp",
            "http://127.0.0.1:8080/mcp",
        ] {
            let mut fresh = toml::Table::new();
            apply_mcp_server(&mut fresh, &http_input("ok", good_url)).expect("valid url");
            assert!(set_mcp_server_enabled(&mut fresh, "ok", false).expect("toggle"));
        }

        // env/header entries: key format, value required for new keys, duplicates.
        let mut bad_env = stdio_input("ok", "node", &[]);
        bad_env.env = vec![kv("NOT-VALID", "x")];
        assert!(apply_mcp_server(&mut parsed, &bad_env)
            .expect_err("bad env key")
            .contains("Invalid environment variable name"));
        let mut missing_value = stdio_input("ok", "node", &[]);
        missing_value.env = vec![kv("NEW_SECRET", "   ")];
        assert!(apply_mcp_server(&mut parsed, &missing_value)
            .expect_err("blank new value")
            .contains("Enter a value for environment variable `NEW_SECRET`"));
        let mut duplicate = stdio_input("ok", "node", &[]);
        duplicate.env = vec![kv("A", "1"), kv("A", "2")];
        assert!(apply_mcp_server(&mut parsed, &duplicate)
            .expect_err("duplicate")
            .contains("Duplicate environment variable `A`"));
        let mut control_value = stdio_input("ok", "node", &[]);
        control_value.env = vec![kv("A", "line1\nline2")];
        assert!(apply_mcp_server(&mut parsed, &control_value)
            .expect_err("control value")
            .contains("control characters"));
        let mut huge_value = stdio_input("ok", "node", &[]);
        huge_value.env = vec![kv("A", &"x".repeat(MCP_VALUE_MAX_CHARS + 1))];
        assert!(apply_mcp_server(&mut parsed, &huge_value)
            .expect_err("huge value")
            .contains("characters or fewer"));
        let mut bad_header = http_input("ok", "https://mcp.example.test/sse");
        bad_header.headers = vec![kv("Bad Header", "x")];
        assert!(apply_mcp_server(&mut parsed, &bad_header)
            .expect_err("bad header")
            .contains("Invalid header name"));
        let mut empty_key = stdio_input("ok", "node", &[]);
        empty_key.env = vec![kv("  ", "orphan")];
        assert!(apply_mcp_server(&mut parsed, &empty_key)
            .expect_err("empty key")
            .contains("Enter a name"));

        assert_eq!(parsed, before, "failed validation never mutates the config");

        // Toggling/removing unknown servers is a clean not-found error.
        assert!(set_mcp_server_enabled(&mut parsed, "missing", true)
            .expect_err("missing toggle")
            .contains("was not found"));
        assert!(remove_mcp_server(&mut parsed, "missing")
            .expect_err("missing remove")
            .contains("was not found"));
        assert!(remove_mcp_server(&mut parsed, "   ")
            .expect_err("blank remove")
            .contains("Choose an MCP server"));
        assert_eq!(parsed, before);
    }

    #[test]
    fn malformed_mcp_config_is_a_clean_error_and_never_overwritten() {
        let mut mcp_not_table = table("mcp = \"oops\"\n");
        let original = mcp_not_table.clone();
        let error = apply_mcp_server(&mut mcp_not_table, &stdio_input("ok", "node", &[]))
            .expect_err("mcp not a table");
        assert!(
            error.contains("`mcp` in the global config is not a table"),
            "{error}"
        );
        assert!(set_mcp_server_enabled(&mut mcp_not_table, "ok", true).is_err());
        assert!(remove_mcp_server(&mut mcp_not_table, "ok").is_err());
        assert_eq!(mcp_not_table, original);

        let mut servers_not_table = table("[mcp]\nservers = \"oops\"\n");
        let original = servers_not_table.clone();
        let error = apply_mcp_server(&mut servers_not_table, &stdio_input("ok", "node", &[]))
            .expect_err("servers not a table");
        assert!(
            error.contains("`[mcp.servers]` in the global config is not a table"),
            "{error}"
        );
        assert_eq!(servers_not_table, original);

        let mut entry_not_table = table("[mcp]\nservers = { bad = \"oops\" }\n");
        let error = set_mcp_server_enabled(&mut entry_not_table, "bad", false)
            .expect_err("entry not a table");
        assert!(error.contains("is not a table"), "{error}");

        let mut malformed_env =
            table("[mcp.servers.bad]\ntransport = \"stdio\"\ncommand = \"node\"\nenv = \"oops\"\n");
        let mut edit_bad = stdio_input("bad", "node", &[]);
        edit_bad.original_name = Some("bad".to_owned());
        let error = apply_mcp_server(&mut malformed_env, &edit_bad).expect_err("env not a table");
        assert!(error.contains("`env` for this MCP server"), "{error}");

        let mut non_string_env = table(
            "[mcp.servers.bad]\ntransport = \"stdio\"\ncommand = \"node\"\n[mcp.servers.bad.env]\nTOKEN = 42\n",
        );
        let mut edit_bad = stdio_input("bad", "node", &[]);
        edit_bad.original_name = Some("bad".to_owned());
        let error = apply_mcp_server(&mut non_string_env, &edit_bad).expect_err("env not string");
        assert!(error.contains("`env.TOKEN` for this MCP server"), "{error}");

        // An existing entry without `transport` is repaired by editing it through
        // the form, which writes a valid complete entry.
        let mut legacy = table("[mcp.servers.legacy]\ncommand = \"legacy-mcp\"\n");
        let mut legacy_edit = stdio_input("legacy", "legacy-mcp", &[]);
        legacy_edit.original_name = Some("legacy".to_owned());
        apply_mcp_server(&mut legacy, &legacy_edit).expect("repair legacy entry");
        assert_eq!(
            legacy
                .get("mcp")
                .and_then(toml::Value::as_table)
                .and_then(|mcp| mcp.get("servers"))
                .and_then(toml::Value::as_table)
                .and_then(|servers| servers.get("legacy"))
                .and_then(toml::Value::as_table)
                .and_then(|entry| entry.get("transport"))
                .and_then(toml::Value::as_str),
            Some("stdio")
        );
    }

    #[test]
    fn mcp_timeout_legacy_and_per_phase_values_survive_unrelated_edits_and_reload() {
        use serde_json::json;

        let mut config = table(
            r#"[mcp.timeout]
startup = 8000
catalog = 15000
[mcp.servers.local]
transport = "stdio"
command = "demo"
timeout = 4200
env = { SAMPLE = "private-env" }
[mcp.servers.remote]
transport = "http"
url = "https://mcp.example.test"
headers = { Authorization = "private-header" }
timeout = { execution = 91000 }"#,
        );
        let defaults = config["mcp"]["timeout"].clone();
        let server_rows = mcp_server_settings(&config);
        let wire = serde_json::to_value(&server_rows).unwrap();
        assert_eq!(
            wire[0]["timeout"],
            json!({"startup":4200,"catalog":4200,"execution":4200})
        );
        assert_eq!(wire[1]["timeout"], json!({"execution":91000}));
        assert!(!wire.to_string().contains("private-"));
        for mut form in [
            edit(&stdio_input("local", "updated", &[])),
            edit(&http_input("remote", "https://mcp.example.test")),
        ] {
            let name = form.name.clone();
            let saved = mcp_entry(&config, &name)["timeout"].clone();
            let (key, secret, expected) = if name == "local" {
                ("env", "SAMPLE", "private-env")
            } else {
                ("headers", "Authorization", "private-header")
            };
            let old_client = serde_json::to_value(&form).unwrap();
            assert!(old_client.get("timeout").is_none());
            let legacy_form = serde_json::from_value(old_client).unwrap();
            apply_mcp_server(&mut config, &legacy_form).unwrap();
            assert_eq!(mcp_entry(&config, &name)["timeout"], saved);

            let limits = json!({"startup":1,"execution":43_200_000});
            form.timeout = Some(serde_json::from_value(limits.clone()).unwrap());
            apply_mcp_server(&mut config, &form).unwrap();
            config = table(&toml::to_string(&config).unwrap());
            let entry = mcp_entry(&config, &name);
            assert_eq!(entry[key][secret].as_str(), Some(expected));
            assert!(entry["timeout"].get("catalog").is_none());
            let row = mcp_server_settings(&config)
                .into_iter()
                .find(|row| row.name == name)
                .unwrap();
            assert_eq!(serde_json::to_value(row.timeout).unwrap(), limits);

            form.timeout = Some(McpTimeouts::default());
            apply_mcp_server(&mut config, &form).unwrap();
            assert!(!mcp_entry(&config, &name).contains_key("timeout"));
            assert_eq!(
                mcp_entry(&config, &name)[key][secret].as_str(),
                Some(expected)
            );
            assert_eq!(config["mcp"]["timeout"], defaults);
        }
    }

    #[test]
    fn mcp_timeout_overrides_stay_distinct_from_global_defaults_after_import() {
        use serde_json::json;

        let mut config = table(
            r#"[mcp.timeout]
startup = 4000
catalog = 6000
[mcp.servers.remote]
transport = "http"
url = "https://mcp.example.test"
timeout = 41000"#,
        );
        let preview = |config: &toml::Table| {
            serde_json::to_value(build_settings_overview(Path::new("test.toml"), config)).unwrap()
        };
        let mut imported = http_input("remote", "https://mcp.example.test");
        imported.timeout = Some(serde_json::from_value(json!({"execution": 89000})).unwrap());
        assert!(apply_imported_mcp_server(&mut config, &imported).unwrap());
        let overview = preview(&config);
        assert_eq!(
            overview["mcp_timeout_defaults"],
            json!({"startup":4000,"catalog":6000})
        );
        assert_eq!(
            overview["mcp_servers"][0]["timeout"],
            json!({"execution":89000})
        );
        imported.timeout = Some(McpTimeouts::default());
        assert!(apply_imported_mcp_server(&mut config, &imported).unwrap());
        assert_eq!(preview(&config)["mcp_servers"][0]["timeout"], json!({}));
        assert!(!mcp_entry(&config, "remote").contains_key("timeout"));
        assert_eq!(preview(&table(""))["mcp_timeout_defaults"], json!({}));
        let invalid = preview(&table("mcp.timeout = 'private-invalid'"));
        assert!(invalid["mcp_timeout_defaults"].is_null());
        assert!(!invalid.to_string().contains("private-invalid"));
    }

    #[test]
    fn mcp_timeout_invalid_values_cannot_clear_settings_or_leak_into_overview() {
        use serde_json::json;

        for timeout in [
            json!(null),
            json!(0),
            json!([]),
            json!({"catalog": 1.1}),
            json!({"execution": 43_200_001}),
            json!({"startup": null}),
            json!({"startup": [42]}),
            json!({"startup": 30, "private-unknown": 20}),
            json!({"startup": "private-invalid"}),
        ] {
            let payload = json!({
                "name":"local", "transport":"stdio", "command":"demo", "timeout":timeout
            });
            let error = serde_json::from_value::<McpServerInput>(payload).unwrap_err();
            assert!(!error.to_string().contains("private-"));
        }
        let mut config = table(
            r#"[mcp.servers.local]
transport = "stdio"
command = "demo"
timeout = { startup = "private-invalid" }"#,
        );
        let before = config.clone();
        let wire = serde_json::to_value(mcp_server_settings(&config)).unwrap();
        assert!(wire[0]["timeout"].is_null());
        assert!(!wire.to_string().contains("private-"));
        let form = edit(&stdio_input("local", "updated", &[]));
        let error = apply_mcp_server(&mut config, &form).unwrap_err();
        assert!(!error.contains("private-"));
        assert_eq!(config, before);
    }

    #[test]
    fn mcp_protocol_round_trips_on_import_and_edit_without_disclosing_secrets() {
        for (protocol, expected) in [
            (None, None),
            (Some(McpProtocol::Auto), Some("auto")),
            (Some(McpProtocol::Modern), Some("2026-07-28")),
            (Some(McpProtocol::Legacy), Some("legacy")),
        ] {
            let mut config = table(
                r#"[mcp.servers.remote]
transport = "http"
url = "https://old.example.test"
protocol = "legacy""#,
            );
            let mut imported = http_input("remote", "https://mcp.example.test");
            imported.protocol = protocol;
            imported.headers.push(McpKeyValueInput {
                key: "Authorization".to_owned(),
                value: "private-header".to_owned(),
            });
            imported.oauth = Some(McpOAuthInput {
                client_id: Some("client".to_owned()),
                client_secret: Some("private-client-secret".to_owned()),
                ..McpOAuthInput::default()
            });
            assert!(apply_imported_mcp_server(&mut config, &imported).expect("replace"));
            // A subsequent save from an older client omits the field.
            let edited = edit(&http_input("remote", "https://mcp.example.test/updated"));
            apply_mcp_server(&mut config, &edited).expect("edit server");
            let entry = mcp_entry(&config, "remote");
            assert_eq!(
                entry.get("protocol").and_then(toml::Value::as_str),
                expected
            );
            assert_eq!(
                entry["headers"]["Authorization"].as_str(),
                Some("private-header")
            );
            assert_eq!(
                entry["oauth"]["client_secret"].as_str(),
                Some("private-client-secret")
            );
            let rows = mcp_server_settings(&config);
            assert_eq!(rows[0].protocol, protocol);
            let serialized = serde_json::to_value(&rows[0]).expect("serialize server");
            assert_eq!(serialized["protocol"].as_str(), expected);
            assert!(!serialized.to_string().contains("private-"));
        }
    }

    #[test]
    fn mcp_protocol_rejects_invalid_values_without_downgrading_or_echoing_them() {
        let input = serde_json::json!({
            "name": "local", "transport": "stdio", "command": "test", "protocol": "future"
        });
        assert!(serde_json::from_value::<McpServerInput>(input).is_err());
        let mut config = table(
            r#"[mcp.servers.local]
transport = "stdio"
command = "test"
protocol = "unknown-private-value""#,
        );
        let old = config.clone();
        let mut edited = edit(&stdio_input("local", "test", &[]));
        let error = apply_mcp_server(&mut config, &edited).expect_err("invalid old protocol");
        assert!(!error.contains("unknown-private-value"));
        assert_eq!(config, old);
        let wire = serde_json::to_string(&mcp_server_settings(&config)).expect("serialize");
        assert!(!wire.contains("unknown-private-value"));
        edited.protocol = Some(McpProtocol::Modern);
        apply_mcp_server(&mut config, &edited).expect("explicit protocol");
        assert_eq!(
            mcp_entry(&config, "local")["protocol"].as_str(),
            Some("2026-07-28")
        );
    }

    #[test]
    fn mcp_input_deserializes_from_camel_case_form_payloads() {
        let input: McpServerInput = serde_json::from_value(serde_json::json!({
            "name": "local",
            "originalName": "local",
            "transport": "http",
            "url": "https://mcp.example.test/mcp",
            "headers": [{ "key": "Authorization", "value": "" }],
            "removeHeaderKeys": ["X-Old"],
            "enabled": false
        }))
        .expect("camelCase input");
        assert_eq!(input.original_name.as_deref(), Some("local"));
        assert_eq!(input.remove_header_keys, vec!["X-Old"]);
        assert!(!input.enabled);
        // `enabled` omitted defaults to true.
        let minimal: McpServerInput = serde_json::from_value(serde_json::json!({
            "name": "min",
            "transport": "stdio",
            "command": "min-mcp"
        }))
        .expect("minimal input");
        assert!(minimal.enabled);
        assert!(minimal.original_name.is_none());
        assert!(minimal.args.is_empty());
        assert!(minimal.cwd.is_none());
    }

    // --- T29: explicit OpenCode import writes ---------------------------------

    #[test]
    fn imported_mcp_apply_replaces_existing_wholesale_with_cwd_and_preserves_everything_else() {
        let mut parsed = table(
            r#"
default_model = "muse-ember-1.1"
reasoning_effort = "high"
future_key = "keep-me"

[permissions]
read = "allow"
edit = "ask"

[mcp.servers.existing]
transport = "stdio"
command = "old-command"
args = ["--old"]
cwd = "/old/cwd"
env = { OLD_SECRET = "old-secret-value" }
enabled = false

[mcp.servers.other]
transport = "streamable_http"
url = "https://other.example.test/mcp"
headers = { Authorization = "Bearer other-secret" }
"#,
        );
        let before = parsed.clone();
        let imported = McpServerInput {
            name: "existing".to_owned(),
            protocol: None,
            timeout: None,
            original_name: None,
            transport: "stdio".to_owned(),
            command: "npx".to_owned(),
            args: vec!["-y".to_owned(), "pkg".to_owned()],
            url: String::new(),
            env: vec![kv("EMPTY", ""), kv("NEW_TOKEN", "new-secret-value")],
            headers: Vec::new(),
            remove_env_keys: Vec::new(),
            remove_header_keys: Vec::new(),
            enabled: false,
            cwd: Some("/work/imported".to_owned()),
            share_cwd: None,

            oauth: None,
        };
        assert!(
            apply_imported_mcp_server(&mut parsed, &imported).expect("replace existing"),
            "an existing entry is replaced"
        );
        let servers = parsed
            .get("mcp")
            .and_then(toml::Value::as_table)
            .and_then(|mcp| mcp.get("servers"))
            .and_then(toml::Value::as_table)
            .expect("servers table");
        let entry = servers
            .get("existing")
            .and_then(toml::Value::as_table)
            .expect("existing entry");
        assert_eq!(
            entry.get("transport").and_then(toml::Value::as_str),
            Some("stdio")
        );
        assert_eq!(
            entry.get("command").and_then(toml::Value::as_str),
            Some("npx")
        );
        assert_eq!(
            entry
                .get("args")
                .and_then(toml::Value::as_array)
                .map(Vec::len),
            Some(2)
        );
        assert_eq!(
            entry.get("cwd").and_then(toml::Value::as_str),
            Some("/work/imported")
        );
        assert_eq!(
            entry.get("enabled").and_then(toml::Value::as_bool),
            Some(false)
        );
        let env = entry
            .get("env")
            .and_then(toml::Value::as_table)
            .expect("env table");
        assert_eq!(
            env.len(),
            2,
            "old env keys are replaced, not merged: {env:?}"
        );
        assert!(
            !env.contains_key("OLD_SECRET"),
            "old secret is dropped on replace"
        );
        assert_eq!(env.get("EMPTY").and_then(toml::Value::as_str), Some(""));
        assert_eq!(
            env.get("NEW_TOKEN").and_then(toml::Value::as_str),
            Some("new-secret-value")
        );
        // Other server, permissions and unknown keys survive untouched.
        let before_other = mcp_entry(&before, "other").clone();
        assert_eq!(mcp_entry(&parsed, "other"), &before_other);
        assert_eq!(parsed.get("permissions"), before.get("permissions"));
        assert_eq!(
            parsed.get("reasoning_effort"),
            before.get("reasoning_effort")
        );
        assert_eq!(parsed.get("future_key"), before.get("future_key"));
        assert_eq!(parsed.get("default_model"), before.get("default_model"));
        assert!(
            !parsed.to_string().contains("old-secret-value"),
            "replaced server's old secret is gone"
        );
        // The overview only exposes key names, never values.
        let overview = mcp_server_settings(&parsed);
        let row = overview
            .iter()
            .find(|server| server.name == "existing")
            .expect("row");
        assert_eq!(row.env_keys, vec!["EMPTY", "NEW_TOKEN"]);
        assert!(!serde_json::to_string(&row)
            .expect("row json")
            .contains("new-secret-value"));

        // A brand-new server is inserted (returns false = not a replacement), and
        // an explicit import replaces that new entry too.
        let mut fresh = imported.clone();
        fresh.name = "fresh".to_owned();
        assert!(!apply_imported_mcp_server(&mut parsed, &fresh).expect("insert fresh"));
        assert!(apply_imported_mcp_server(&mut parsed, &fresh).expect("replace fresh"));

        // Remote import: URL is stored verbatim, headers are written, no cwd.
        let remote = McpServerInput {
            name: "remote".to_owned(),
            protocol: None,
            timeout: None,
            original_name: None,
            transport: "http".to_owned(),
            command: String::new(),
            args: Vec::new(),
            url: "https://mcp.example.test/mcp?token=keep-me".to_owned(),
            env: Vec::new(),
            headers: vec![
                kv("Authorization", "Bearer imported-token"),
                kv("X-Empty", ""),
            ],
            remove_env_keys: Vec::new(),
            remove_header_keys: Vec::new(),
            enabled: true,
            cwd: Some("/ignored/for-http".to_owned()),
            share_cwd: None,

            oauth: None,
        };
        assert!(!apply_imported_mcp_server(&mut parsed, &remote).expect("remote import"));
        let entry = mcp_entry(&parsed, "remote");
        assert_eq!(
            entry.get("transport").and_then(toml::Value::as_str),
            Some("http")
        );
        assert_eq!(
            entry.get("url").and_then(toml::Value::as_str),
            Some("https://mcp.example.test/mcp?token=keep-me")
        );
        assert!(entry.get("cwd").is_none(), "HTTP imports never persist cwd");
        let headers = entry
            .get("headers")
            .and_then(toml::Value::as_table)
            .expect("headers");
        assert_eq!(headers.len(), 2);
        assert_eq!(
            headers.get("X-Empty").and_then(toml::Value::as_str),
            Some("")
        );
    }

    #[test]
    fn imported_mcp_apply_rejects_invalid_input_without_mutating_the_config() {
        let mut parsed =
            table("[mcp.servers.existing]\ntransport = \"stdio\"\ncommand = \"old\"\n");
        let before = parsed.clone();
        let base = McpServerInput {
            name: "incoming".to_owned(),
            protocol: None,
            timeout: None,
            original_name: None,
            transport: "stdio".to_owned(),
            command: "echo".to_owned(),
            args: Vec::new(),
            url: String::new(),
            env: Vec::new(),
            headers: Vec::new(),
            remove_env_keys: Vec::new(),
            remove_header_keys: Vec::new(),
            enabled: true,
            cwd: None,
            share_cwd: None,

            oauth: None,
        };
        let mut cases: Vec<(&str, McpServerInput)> = Vec::new();
        let mut bad_name = base.clone();
        bad_name.name = "Bad Name".to_owned();
        cases.push(("invalid name", bad_name));
        let mut bad_command = base.clone();
        bad_command.command = "  ".to_owned();
        cases.push(("empty command", bad_command));
        let mut bad_arg = base.clone();
        bad_arg.args = vec!["ok".to_owned(), "   ".to_owned()];
        cases.push(("empty arg", bad_arg));
        let mut bad_env_key = base.clone();
        bad_env_key.env = vec![kv("BAD-KEY", "x")];
        cases.push(("bad env key", bad_env_key));
        let mut bad_env_value = base.clone();
        bad_env_value.env = vec![kv("TOKEN", "line\nbreak")];
        cases.push(("control in value", bad_env_value));
        let mut dup_env = base.clone();
        dup_env.env = vec![kv("TOKEN", "a"), kv("TOKEN", "b")];
        cases.push(("duplicate env", dup_env));
        let mut bad_cwd = base.clone();
        bad_cwd.cwd = Some("bad\ncwd".to_owned());
        cases.push(("control in cwd", bad_cwd));
        let mut bad_url = base.clone();
        bad_url.transport = "http".to_owned();
        bad_url.command = String::new();
        bad_url.url = "ftp://mcp.example.test/mcp".to_owned();
        cases.push(("bad url", bad_url));
        let mut bad_header = base.clone();
        bad_header.transport = "http".to_owned();
        bad_header.command = String::new();
        bad_header.url = "https://mcp.example.test/mcp".to_owned();
        bad_header.headers = vec![kv("Bad Header", "x")];
        cases.push(("bad header", bad_header));

        for (label, input) in cases {
            let error = apply_imported_mcp_server(&mut parsed, &input).expect_err(label);
            assert!(!error.is_empty(), "{label} must produce a clean error");
            assert_eq!(parsed, before, "{label} must not mutate the config");
        }

        // Malformed `mcp` / `[mcp.servers]` tables stay clean errors.
        let mut malformed = table("mcp = \"oops\"\n");
        let untouched = malformed.clone();
        assert!(apply_imported_mcp_server(&mut malformed, &base)
            .expect_err("mcp not a table")
            .contains("`mcp` in the global config is not a table"));
        assert_eq!(malformed, untouched);
    }

    #[test]
    fn form_edit_preserves_an_imported_cwd_and_can_replace_it() {
        let mut parsed = table(
            r#"
[mcp.servers.imported]
transport = "stdio"
command = "old"
cwd = "/work/imported"
"#,
        );
        let form_edit = McpServerInput {
            name: "imported".to_owned(),
            protocol: None,
            timeout: None,
            original_name: Some("imported".to_owned()),
            transport: "stdio".to_owned(),
            command: "new".to_owned(),
            args: vec!["--new".to_owned()],
            url: String::new(),
            env: Vec::new(),
            headers: Vec::new(),
            remove_env_keys: Vec::new(),
            remove_header_keys: Vec::new(),
            enabled: true,
            cwd: None,
            share_cwd: None,

            oauth: None,
        };
        apply_mcp_server(&mut parsed, &form_edit).expect("edit preserves cwd");
        let entry = mcp_entry(&parsed, "imported");
        assert_eq!(
            entry.get("command").and_then(toml::Value::as_str),
            Some("new")
        );
        assert_eq!(
            entry.get("cwd").and_then(toml::Value::as_str),
            Some("/work/imported")
        );

        let mut explicit = form_edit.clone();
        explicit.cwd = Some("/work/changed".to_owned());
        apply_mcp_server(&mut parsed, &explicit).expect("edit replaces cwd");
        let entry = mcp_entry(&parsed, "imported");
        assert_eq!(
            entry.get("cwd").and_then(toml::Value::as_str),
            Some("/work/changed")
        );

        // Switching the server to HTTP drops the stdio-only cwd.
        let to_http = McpServerInput {
            name: "imported".to_owned(),
            protocol: None,
            timeout: None,
            original_name: Some("imported".to_owned()),
            transport: "http".to_owned(),
            command: String::new(),
            args: Vec::new(),
            url: "https://mcp.example.test/mcp".to_owned(),
            env: Vec::new(),
            headers: Vec::new(),
            remove_env_keys: Vec::new(),
            remove_header_keys: Vec::new(),
            enabled: true,
            cwd: None,
            share_cwd: None,

            oauth: None,
        };
        apply_mcp_server(&mut parsed, &to_http).expect("switch to http");
        let entry = mcp_entry(&parsed, "imported");
        assert!(entry.get("cwd").is_none());
        assert_eq!(
            entry.get("transport").and_then(toml::Value::as_str),
            Some("http")
        );
    }

    // --- T19: title model + permission pattern rules ----------------------

    #[test]
    fn title_model_setting_and_apply_preserve_every_other_key() {
        let mut parsed = table(
            r#"
reasoning_effort = "high"
future_key = "keep-me"

[permissions]
edit = "ask"

[mcp.servers.demo]
transport = "stdio"
command = "demo"
"#,
        );
        assert_eq!(title_model_setting(&parsed), None);
        assert_eq!(
            build_settings_overview(Path::new("/tmp/config.toml"), &parsed).title_model,
            None
        );

        apply_title_model(&mut parsed, Some("  claude-haiku-4-5  ")).expect("set title model");
        assert_eq!(
            title_model_setting(&parsed).as_deref(),
            Some("claude-haiku-4-5")
        );
        assert_eq!(
            build_settings_overview(Path::new("/tmp/config.toml"), &parsed)
                .title_model
                .as_deref(),
            Some("claude-haiku-4-5")
        );
        // Existing keys/tables are preserved.
        assert_eq!(
            parsed.get("reasoning_effort").and_then(toml::Value::as_str),
            Some("high")
        );
        assert_eq!(
            parsed.get("future_key").and_then(toml::Value::as_str),
            Some("keep-me")
        );
        assert_eq!(
            parsed
                .get("permissions")
                .and_then(toml::Value::as_table)
                .and_then(|p| p.get("edit"))
                .and_then(toml::Value::as_str),
            Some("ask")
        );
        assert!(parsed.get("mcp").is_some());

        // Automatic removes only the title_model key.
        let mut expected = parsed.clone();
        expected.remove("title_model");
        apply_title_model(&mut parsed, None).expect("automatic");
        assert_eq!(parsed, expected);
        assert_eq!(title_model_setting(&parsed), None);

        // A blank Some(...) is rejected without mutating the table.
        let before = parsed.clone();
        assert!(apply_title_model(&mut parsed, Some("   "))
            .expect_err("blank model")
            .contains("Choose a title-generation model"));
        assert_eq!(parsed, before);
    }

    // --- T90: auto_resume preference --------------------------------------

    #[test]
    fn auto_resume_setting_defaults_on_and_apply_preserves_every_other_key() {
        // Missing or non-boolean values fall back to the default ON.
        let empty = table("");
        assert!(auto_resume_setting(&empty), "missing key defaults to ON");
        assert!(
            build_settings_overview(Path::new("/tmp/config.toml"), &empty).auto_resume,
            "the overview reports the default ON"
        );
        let wrong_type = table("auto_resume = \"yes\"\n");
        assert!(
            auto_resume_setting(&wrong_type),
            "a non-boolean value falls back to ON"
        );
        let explicit_on = table("auto_resume = true\n");
        assert!(auto_resume_setting(&explicit_on));

        // Explicit OFF is honored and read by the overview.
        let mut parsed = table(
            r#"
reasoning_effort = "high"
title_model = "test-model"
future_key = "keep-me"
auto_resume = false

[permissions]
shell = "allow"

[mcp.servers.demo]
transport = "stdio"
command = "demo"
"#,
        );
        assert!(!auto_resume_setting(&parsed));
        let overview = build_settings_overview(Path::new("/tmp/config.toml"), &parsed);
        assert!(!overview.auto_resume);
        assert_eq!(overview.title_model.as_deref(), Some("test-model"));

        // Toggling writes only the top-level boolean and preserves everything else.
        apply_auto_resume(&mut parsed, true);
        assert!(auto_resume_setting(&parsed));
        assert_eq!(parsed.get("auto_resume"), Some(&toml::Value::Boolean(true)));
        assert_eq!(
            parsed.get("reasoning_effort").and_then(toml::Value::as_str),
            Some("high")
        );
        assert_eq!(
            parsed.get("future_key").and_then(toml::Value::as_str),
            Some("keep-me")
        );
        assert_eq!(
            parsed
                .get("permissions")
                .and_then(toml::Value::as_table)
                .and_then(|table| table.get("shell"))
                .and_then(toml::Value::as_str),
            Some("allow")
        );
        assert!(parsed.get("mcp").is_some());

        apply_auto_resume(&mut parsed, false);
        assert!(!auto_resume_setting(&parsed));
        assert_eq!(
            parsed.get("auto_resume"),
            Some(&toml::Value::Boolean(false))
        );
        // An explicit `true` is written back (not removed): the key always
        // reflects the last saved choice.
        apply_auto_resume(&mut parsed, true);
        assert_eq!(parsed.get("auto_resume"), Some(&toml::Value::Boolean(true)));
    }

    // --- T41: subagent (Explore) model ------------------------------------

    #[test]
    fn subagent_model_setting_and_apply_preserve_every_other_key() {
        let mut parsed = table(
            r#"
reasoning_effort = "high"
future_key = "keep-me"

[agents.build]
model = "gpt-4.1"

[agents.plan]
model = "claude-sonnet-4-5"

[agents.custom]
model = "muse-ember-1.1"

[agents.explore]
temperature = 0.2

[permissions]
edit = "ask"
"#,
        );
        assert_eq!(subagent_model_setting(&parsed), None);
        assert_eq!(
            build_settings_overview(Path::new("/tmp/config.toml"), &parsed).subagent_model,
            None
        );

        apply_subagent_model(&mut parsed, Some("  claude-haiku-4-5  "))
            .expect("set subagent model");
        assert_eq!(
            subagent_model_setting(&parsed).as_deref(),
            Some("claude-haiku-4-5")
        );
        let overview = build_settings_overview(Path::new("/tmp/config.toml"), &parsed);
        assert_eq!(overview.subagent_model.as_deref(), Some("claude-haiku-4-5"));
        assert_eq!(overview.title_model, None, "title model stays Automatic");

        // Other agent entries, other explore keys and unrelated keys survive.
        let agents = parsed
            .get("agents")
            .and_then(toml::Value::as_table)
            .expect("agents table");
        assert_eq!(
            agents
                .get("build")
                .and_then(toml::Value::as_table)
                .and_then(|agent| agent.get("model"))
                .and_then(toml::Value::as_str),
            Some("gpt-4.1")
        );
        assert_eq!(
            agents
                .get("plan")
                .and_then(toml::Value::as_table)
                .and_then(|agent| agent.get("model"))
                .and_then(toml::Value::as_str),
            Some("claude-sonnet-4-5")
        );
        assert_eq!(
            agents
                .get("custom")
                .and_then(toml::Value::as_table)
                .and_then(|agent| agent.get("model"))
                .and_then(toml::Value::as_str),
            Some("muse-ember-1.1")
        );
        assert_eq!(
            agents
                .get("explore")
                .and_then(toml::Value::as_table)
                .and_then(|agent| agent.get("temperature"))
                .and_then(toml::Value::as_float),
            Some(0.2)
        );
        assert_eq!(
            parsed.get("reasoning_effort").and_then(toml::Value::as_str),
            Some("high")
        );
        assert_eq!(
            parsed.get("future_key").and_then(toml::Value::as_str),
            Some("keep-me")
        );
        assert!(parsed.get("permissions").is_some());

        // Automatic removes only `agents.explore.model`; other explore keys stay.
        let mut expected = parsed.clone();
        expected
            .get_mut("agents")
            .and_then(toml::Value::as_table_mut)
            .and_then(|agents| agents.get_mut("explore"))
            .and_then(toml::Value::as_table_mut)
            .expect("explore table")
            .remove("model");
        apply_subagent_model(&mut parsed, None).expect("automatic");
        assert_eq!(parsed, expected);
        assert_eq!(subagent_model_setting(&parsed), None);
        assert!(parsed
            .get("agents")
            .and_then(toml::Value::as_table)
            .is_some_and(|agents| agents.contains_key("explore")));

        // Clearing the last explore key prunes the empty `[agents.explore]`
        // table, while other agents keep `[agents]` alive.
        let mut pruned = table(
            r#"
[agents.explore]
model = "claude-haiku-4-5"

[agents.build]
model = "gpt-4.1"
"#,
        );
        apply_subagent_model(&mut pruned, None).expect("automatic explore only");
        let agents = pruned
            .get("agents")
            .and_then(toml::Value::as_table)
            .expect("agents table kept for build");
        assert!(
            !agents.contains_key("explore"),
            "empty explore table pruned"
        );
        assert!(agents.contains_key("build"));

        // Clearing the only agent prunes the empty `[agents]` table too.
        let mut only_explore = table(
            r#"
future_key = "keep-me"

[agents.explore]
model = "claude-haiku-4-5"
"#,
        );
        apply_subagent_model(&mut only_explore, None).expect("automatic only agent");
        assert!(only_explore.get("agents").is_none(), "empty agents pruned");
        assert_eq!(
            only_explore.get("future_key").and_then(toml::Value::as_str),
            Some("keep-me")
        );

        // A blank id is rejected without mutating the table.
        let before = parsed.clone();
        let blank = apply_subagent_model(&mut parsed, Some("   ")).expect_err("blank subagent");
        assert!(blank.contains("Choose a subagent model"), "{blank}");
        assert_eq!(parsed, before);

        // Length and control-character validation mirror the frontend.
        let long = "a".repeat(SUBAGENT_MODEL_MAX_CHARS + 1);
        let too_long = apply_subagent_model(&mut parsed, Some(&long)).expect_err("too long");
        assert!(too_long.contains("characters or fewer"), "{too_long}");
        assert_eq!(parsed, before);
        let control =
            apply_subagent_model(&mut parsed, Some("bad\nmodel")).expect_err("control chars");
        assert!(control.contains("control characters"), "{control}");
        assert_eq!(parsed, before);
        assert_eq!(
            validate_subagent_model("  ok-model  ").as_deref(),
            Ok("ok-model"),
            "the shared validator trims"
        );

        // Malformed `[agents]` types are clean errors, never overwritten.
        let mut malformed = table("agents = \"not-a-table\"\n");
        assert!(apply_subagent_model(&mut malformed, Some("gpt-4.1"))
            .expect_err("malformed agents")
            .contains("[agents]"));
        assert_eq!(
            malformed.get("agents").and_then(toml::Value::as_str),
            Some("not-a-table")
        );
    }

    // --- T47: general subagent model --------------------------------------

    #[test]
    fn general_model_setting_and_apply_preserve_every_other_key() {
        let mut parsed = table(
            r#"
reasoning_effort = "high"
future_key = "keep-me"

[agents.build]
model = "gpt-4.1"

[agents.plan]
model = "claude-sonnet-4-5"

[agents.custom]
model = "muse-ember-1.1"

[agents.explore]
model = "claude-haiku-4-5"
temperature = 0.2

[agents.general]
temperature = 0.3

[permissions]
edit = "ask"
"#,
        );
        assert_eq!(general_model_setting(&parsed), None);
        let overview = build_settings_overview(Path::new("/tmp/config.toml"), &parsed);
        assert_eq!(overview.general_model, None);
        assert_eq!(
            overview.subagent_model.as_deref(),
            Some("claude-haiku-4-5"),
            "the existing explore setting is reported independently"
        );

        apply_general_model(&mut parsed, Some("  gpt-4.1  ")).expect("set general model");
        assert_eq!(general_model_setting(&parsed).as_deref(), Some("gpt-4.1"));
        let overview = build_settings_overview(Path::new("/tmp/config.toml"), &parsed);
        assert_eq!(overview.general_model.as_deref(), Some("gpt-4.1"));
        assert_eq!(
            overview.subagent_model.as_deref(),
            Some("claude-haiku-4-5"),
            "setting General never changes Explore"
        );
        assert_eq!(overview.title_model, None, "title model stays Automatic");

        // Other agent entries, other keys of each role table and unrelated
        // keys survive a General write.
        let agents = parsed
            .get("agents")
            .and_then(toml::Value::as_table)
            .expect("agents table");
        let agent_model = |name: &str| {
            agents
                .get(name)
                .and_then(toml::Value::as_table)
                .and_then(|agent| agent.get("model"))
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
        };
        assert_eq!(agent_model("build").as_deref(), Some("gpt-4.1"));
        assert_eq!(agent_model("plan").as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(agent_model("custom").as_deref(), Some("muse-ember-1.1"));
        assert_eq!(agent_model("explore").as_deref(), Some("claude-haiku-4-5"));
        assert_eq!(agent_model("general").as_deref(), Some("gpt-4.1"));
        assert_eq!(
            agents
                .get("explore")
                .and_then(toml::Value::as_table)
                .and_then(|agent| agent.get("temperature"))
                .and_then(toml::Value::as_float),
            Some(0.2),
            "other [agents.explore] keys survive"
        );
        assert_eq!(
            agents
                .get("general")
                .and_then(toml::Value::as_table)
                .and_then(|agent| agent.get("temperature"))
                .and_then(toml::Value::as_float),
            Some(0.3),
            "other [agents.general] keys survive"
        );
        assert_eq!(
            parsed.get("reasoning_effort").and_then(toml::Value::as_str),
            Some("high")
        );
        assert_eq!(
            parsed.get("future_key").and_then(toml::Value::as_str),
            Some("keep-me")
        );
        assert!(parsed.get("permissions").is_some());

        // Automatic removes only `agents.general.model`; other general and
        // explore keys stay.
        let mut expected = parsed.clone();
        expected
            .get_mut("agents")
            .and_then(toml::Value::as_table_mut)
            .and_then(|agents| agents.get_mut("general"))
            .and_then(toml::Value::as_table_mut)
            .expect("general table")
            .remove("model");
        apply_general_model(&mut parsed, None).expect("automatic");
        assert_eq!(parsed, expected);
        assert_eq!(general_model_setting(&parsed), None);
        assert_eq!(
            build_settings_overview(Path::new("/tmp/config.toml"), &parsed).subagent_model,
            Some("claude-haiku-4-5".to_owned()),
            "clearing General leaves Explore reported"
        );

        // Clearing the last general key prunes the empty `[agents.general]`
        // table while explore keeps `[agents]` alive.
        let mut pruned = table(
            r#"
[agents.explore]
model = "claude-haiku-4-5"

[agents.general]
model = "gpt-4.1"
"#,
        );
        apply_general_model(&mut pruned, None).expect("automatic general only");
        let agents = pruned
            .get("agents")
            .and_then(toml::Value::as_table)
            .expect("agents table kept for explore");
        assert!(
            !agents.contains_key("general"),
            "empty general table pruned"
        );
        assert!(agents.contains_key("explore"));

        // Clearing the only role prunes the empty `[agents]` table too.
        let mut only_general = table(
            r#"
future_key = "keep-me"

[agents.general]
model = "gpt-4.1"
"#,
        );
        apply_general_model(&mut only_general, None).expect("automatic only agent");
        assert!(only_general.get("agents").is_none(), "empty agents pruned");
        assert_eq!(
            only_general.get("future_key").and_then(toml::Value::as_str),
            Some("keep-me")
        );

        // A blank id is rejected without mutating the table.
        let before = parsed.clone();
        let blank = apply_general_model(&mut parsed, Some("   ")).expect_err("blank general");
        assert!(blank.contains("Choose a general subagent model"), "{blank}");
        assert_eq!(parsed, before);

        // Length and control-character validation mirror the frontend.
        let long = "a".repeat(GENERAL_MODEL_MAX_CHARS + 1);
        let too_long = apply_general_model(&mut parsed, Some(&long)).expect_err("too long");
        assert!(too_long.contains("characters or fewer"), "{too_long}");
        assert_eq!(parsed, before);
        let control =
            apply_general_model(&mut parsed, Some("bad\nmodel")).expect_err("control chars");
        assert!(control.contains("control characters"), "{control}");
        assert_eq!(parsed, before);
        assert_eq!(
            validate_general_model("  ok-model  ").as_deref(),
            Ok("ok-model"),
            "the shared validator trims"
        );

        // Malformed `[agents]` / `[agents.general]` types are clean errors,
        // never overwritten.
        let mut malformed = table("agents = \"not-a-table\"\n");
        assert!(apply_general_model(&mut malformed, Some("gpt-4.1"))
            .expect_err("malformed agents")
            .contains("[agents]"));
        assert_eq!(
            malformed.get("agents").and_then(toml::Value::as_str),
            Some("not-a-table")
        );
        let mut malformed_role = table("[agents]\ngeneral = \"not-a-table\"\n");
        assert!(apply_general_model(&mut malformed_role, Some("gpt-4.1"))
            .expect_err("malformed general")
            .contains("[agents.general]"));
        assert_eq!(
            malformed_role
                .get("agents")
                .and_then(toml::Value::as_table)
                .and_then(|agents| agents.get("general"))
                .and_then(toml::Value::as_str),
            Some("not-a-table")
        );
    }

    #[test]
    fn permission_rules_report_engine_order_and_string_entries_have_no_rules() {
        let parsed = table(
            r#"
[permissions]
read = "allow"
edit = "ask"

[permissions.shell]
"git *" = "allow"
"rm *" = "deny"
"*" = "allow"
"npm *" = "deny"

[permissions.bash]
"make *" = "allow"
"#,
        );
        // String shorthands have no explicit pattern rules.
        let read = permission_setting(&parsed, "read");
        assert_eq!(read.effect, "allow");
        assert!(read.rules.is_empty());
        assert!(!read.has_pattern_rules);
        let edit = permission_setting(&parsed, "edit");
        assert_eq!(edit.effect, "ask");
        assert!(edit.rules.is_empty());

        // Engine order: specificity ascending, stable for equal specificity,
        // declaration order across `shell` / `bash` alias keys (`shell` first).
        let shell = permission_setting(&parsed, "shell");
        assert_eq!(
            shell.effect, "allow",
            "catch-all * wins as the effective effect"
        );
        assert!(shell.has_pattern_rules);
        assert_eq!(shell.pattern_count, 5);
        let rules: Vec<(&str, &str)> = shell
            .rules
            .iter()
            .map(|rule| (rule.pattern.as_str(), rule.effect.as_str()))
            .collect();
        assert_eq!(
            rules,
            vec![
                ("*", "allow"),
                ("rm *", "deny"),
                ("git *", "allow"),
                ("npm *", "deny"),
                ("make *", "allow"),
            ],
            "least specific first; equal specificity keeps declared order"
        );
        assert!(shell.rules.iter().all(|rule| rule.action == "shell"));
        assert_eq!(permission_rules(&parsed, "bogus"), Vec::new());
    }

    #[test]
    fn add_permission_rule_converts_string_shorthand_and_preserves_other_keys() {
        let mut parsed = table(
            r#"
reasoning_effort = "high"
future_key = "keep-me"

[permissions]
read = "allow"
edit = "deny"
shell = "ask"
webfetch = "allow"

[permissions.glob]
"**/*.rs" = "deny"

[mcp.servers.demo]
transport = "stdio"
command = "demo"
"#,
        );
        // First pattern converts the string shorthand into a catch-all rule.
        assert!(add_permission_rule(&mut parsed, "shell", " git * ", "allow").expect("add"));
        let shell = permission_setting(&parsed, "shell");
        assert_eq!(shell.effect, "ask", "shorthand stays as the * catch-all");
        assert!(shell.has_pattern_rules);
        assert_eq!(shell.pattern_count, 2);
        assert_eq!(
            shell
                .rules
                .iter()
                .map(|rule| (rule.pattern.as_str(), rule.effect.as_str()))
                .collect::<Vec<_>>(),
            vec![("*", "ask"), ("git *", "allow")]
        );
        let shell_table = parsed
            .get("permissions")
            .and_then(toml::Value::as_table)
            .and_then(|p| p.get("shell"))
            .and_then(toml::Value::as_table)
            .expect("shell pattern table");
        assert_eq!(
            shell_table.get("*").and_then(toml::Value::as_str),
            Some("ask")
        );
        assert_eq!(
            shell_table.get("git *").and_then(toml::Value::as_str),
            Some("allow")
        );
        // Other actions, keys and MCP servers are untouched.
        assert_eq!(
            parsed
                .get("permissions")
                .and_then(toml::Value::as_table)
                .and_then(|p| p.get("read"))
                .and_then(toml::Value::as_str),
            Some("allow")
        );
        assert_eq!(
            parsed
                .get("permissions")
                .and_then(toml::Value::as_table)
                .and_then(|p| p.get("edit"))
                .and_then(toml::Value::as_str),
            Some("deny")
        );
        assert_eq!(
            parsed
                .get("permissions")
                .and_then(toml::Value::as_table)
                .and_then(|p| p.get("glob"))
                .and_then(toml::Value::as_table)
                .and_then(|t| t.get("**/*.rs"))
                .and_then(toml::Value::as_str),
            Some("deny")
        );
        assert_eq!(
            parsed.get("reasoning_effort").and_then(toml::Value::as_str),
            Some("high")
        );
        assert_eq!(
            parsed.get("future_key").and_then(toml::Value::as_str),
            Some("keep-me")
        );
        assert!(parsed.get("mcp").is_some());
        // Re-adding the same pattern+effect is a no-op.
        let after_first = parsed.clone();
        assert!(!add_permission_rule(&mut parsed, "shell", "git *", "allow").expect("no-op"));
        assert_eq!(parsed, after_first);

        // A different effect updates the existing rule in place.
        assert!(add_permission_rule(&mut parsed, "shell", "git *", "deny").expect("update"));
        assert_eq!(
            permission_setting(&parsed, "shell")
                .rules
                .iter()
                .map(|rule| (rule.pattern.as_str(), rule.effect.as_str()))
                .collect::<Vec<_>>(),
            vec![("*", "ask"), ("git *", "deny")]
        );

        // Adding to an action with no rule creates a table (uniform → its effect).
        assert!(add_permission_rule(&mut parsed, "grep", "src/**", "allow").expect("grep rule"));
        let grep = permission_setting(&parsed, "grep");
        assert!(grep.has_pattern_rules);
        assert_eq!(grep.effect, "allow");
        assert_eq!(grep.rules.len(), 1);
        assert_eq!(grep.rules[0].pattern, "src/**");
        // Mixed patterns are conservative (`ask`) unless a catch-all exists.
        assert!(add_permission_rule(&mut parsed, "grep", "tests/**", "deny").expect("grep deny"));
        let grep = permission_setting(&parsed, "grep");
        assert_eq!(grep.effect, "ask");
        assert_eq!(
            grep.rules
                .iter()
                .map(|rule| rule.pattern.as_str())
                .collect::<Vec<_>>(),
            vec!["src/**", "tests/**"],
            "specificity order: src (3) before tests (5)"
        );
        assert!(add_permission_rule(&mut parsed, "grep", "*", "ask").expect("grep catch-all"));
        assert_eq!(permission_setting(&parsed, "grep").rules[0].pattern, "*");
        assert_eq!(permission_setting(&parsed, "grep").effect, "ask");
    }

    #[test]
    fn add_and_remove_permission_rules_normalize_bash_alias_and_clean_up() {
        let mut parsed = table(
            r#"
[permissions.bash]
"*" = "deny"
"#,
        );
        assert!(add_permission_rule(&mut parsed, "shell", "git *", "allow").expect("add alias"));
        let permissions = parsed
            .get("permissions")
            .and_then(toml::Value::as_table)
            .expect("permissions");
        assert!(
            !permissions.contains_key("bash"),
            "bash alias normalized to shell"
        );
        let shell_table = permissions
            .get("shell")
            .and_then(toml::Value::as_table)
            .expect("shell table");
        assert_eq!(
            shell_table.get("*").and_then(toml::Value::as_str),
            Some("deny")
        );
        assert_eq!(
            shell_table.get("git *").and_then(toml::Value::as_str),
            Some("allow")
        );
        assert_eq!(permission_setting(&parsed, "shell").effect, "deny");

        // Removing requires pattern + effect to match the stored rule.
        let before = parsed.clone();
        assert!(
            remove_permission_rule(&mut parsed, "shell", "git *", "deny")
                .expect_err("stale effect")
                .contains("is `allow`, not `deny`")
        );
        assert!(
            remove_permission_rule(&mut parsed, "shell", "missing *", "allow")
                .expect_err("missing")
                .contains("was not found")
        );
        assert_eq!(parsed, before, "failed removals never mutate");

        remove_permission_rule(&mut parsed, "shell", "git *", "allow").expect("remove git");
        let shell = permission_setting(&parsed, "shell");
        assert_eq!(shell.effect, "deny");
        assert_eq!(
            shell
                .rules
                .iter()
                .map(|rule| (rule.pattern.as_str(), rule.effect.as_str()))
                .collect::<Vec<_>>(),
            vec![("*", "deny")]
        );

        // Removing the last pattern removes the action key entirely → ask fallback.
        remove_permission_rule(&mut parsed, "shell", "*", "deny").expect("remove last");
        let shell = permission_setting(&parsed, "shell");
        assert_eq!(shell.effect, "ask");
        assert!(!shell.has_pattern_rules);
        assert!(shell.rules.is_empty());
        assert!(!parsed
            .get("permissions")
            .and_then(toml::Value::as_table)
            .expect("permissions table")
            .contains_key("shell"));

        // A string shorthand is not a pattern table.
        let mut simple = table("[permissions]\nedit = \"allow\"\n");
        assert!(remove_permission_rule(&mut simple, "edit", "*", "allow")
            .expect_err("string shorthand")
            .contains("single rule"));
        assert!(remove_permission_rule(&mut simple, "glob", "*", "allow")
            .expect_err("no rules")
            .contains("No pattern rules"));
    }

    #[test]
    fn permission_rule_validation_rejects_bad_input_without_mutating() {
        let mut parsed = table(
            r#"
[permissions]
edit = "allow"
"#,
        );
        let before = parsed.clone();

        assert!(add_permission_rule(&mut parsed, "plugin", "git *", "allow")
            .expect_err("bad action")
            .contains("unknown permission action"));
        assert!(add_permission_rule(&mut parsed, "shell", "git *", "always")
            .expect_err("bad effect")
            .contains("unknown permission effect"));
        for bad in ["", "   ", "\t\n"] {
            let error =
                add_permission_rule(&mut parsed, "shell", bad, "allow").expect_err("blank pattern");
            assert!(
                error.contains("Enter a permission pattern"),
                "`{bad}`: {error}"
            );
        }
        let long = "a".repeat(PERMISSION_PATTERN_MAX_CHARS + 1);
        assert!(add_permission_rule(&mut parsed, "shell", &long, "allow")
            .expect_err("long pattern")
            .contains("characters or fewer"));
        assert!(
            add_permission_rule(&mut parsed, "shell", "git *\nrm *", "allow")
                .expect_err("control chars")
                .contains("control characters")
        );
        let invalid_glob =
            add_permission_rule(&mut parsed, "shell", "[", "allow").expect_err("invalid glob");
        assert!(
            invalid_glob.contains("invalid permission pattern") || invalid_glob.contains("pattern"),
            "{invalid_glob}"
        );
        assert!(remove_permission_rule(&mut parsed, "edit", "", "allow")
            .expect_err("blank remove")
            .contains("Choose a pattern rule"));
        assert_eq!(parsed, before, "failed validation never mutates the config");

        // A non-table `permissions` value is a clean error.
        let mut malformed = table("permissions = \"oops\"\n");
        let original = malformed.clone();
        assert!(
            add_permission_rule(&mut malformed, "shell", "git *", "allow")
                .expect_err("permissions not a table")
                .contains("`permissions` in the global config is not a table")
        );
        assert!(remove_permission_rule(&mut malformed, "shell", "git *", "allow").is_err());
        assert_eq!(malformed, original);
    }
    // -----------------------------------------------------------------------
    // T67: MCP OAuth settings (secret-free DTO, write-only secret, validation)
    // -----------------------------------------------------------------------

    #[test]
    fn mcp_oauth_settings_dto_is_secret_free_and_maps_bool_and_table_shapes() {
        let parsed = table(
            r#"
[mcp.servers.remote]
transport = "streamable_http"
url = "https://mcp.example.test/mcp"

[mcp.servers.remote.oauth]
client_id = "cid-1"
client_secret = "super-secret-value"
scope = "mcp:tools"
redirect_uri = "http://127.0.0.1:43210/callback"
auth_server_metadata_url = "https://auth.example.test/.well-known/oauth-authorization-server"

[mcp.servers.auto]
transport = "streamable_http"
url = "https://auto.example.test/mcp"
oauth = true

[mcp.servers.plain]
transport = "streamable_http"
url = "https://plain.example.test/mcp"
oauth = false

[mcp.servers.local]
transport = "stdio"
command = "echo"
"#,
        );
        let servers = mcp_server_settings(&parsed);
        let find = |name: &str| {
            servers
                .iter()
                .find(|server| server.name == name)
                .unwrap_or_else(|| panic!("missing `{name}`"))
        };
        let remote = find("remote");
        assert_eq!(remote.auth, opencode_integrations::mcp::McpAuthState::None);
        assert!(remote.auth_message.is_none());
        assert!(remote.oauth.enabled && remote.oauth.configured);
        assert_eq!(remote.oauth.client_id.as_deref(), Some("cid-1"));
        assert!(remote.oauth.has_client_secret);
        assert_eq!(remote.oauth.scope.as_deref(), Some("mcp:tools"));
        assert_eq!(
            remote.oauth.redirect_uri.as_deref(),
            Some("http://127.0.0.1:43210/callback")
        );
        assert_eq!(
            remote.oauth.auth_server_metadata_url.as_deref(),
            Some("https://auth.example.test/.well-known/oauth-authorization-server")
        );
        let auto = find("auto");
        assert!(auto.oauth.enabled && auto.oauth.configured);
        assert!(auto.oauth.client_id.is_none() && !auto.oauth.has_client_secret);
        let plain = find("plain");
        assert!(!plain.oauth.enabled && plain.oauth.configured);
        let local = find("local");
        assert!(local.oauth.enabled && !local.oauth.configured);
        let wire = serde_json::to_string(&servers).expect("serialize");
        assert!(
            !wire.contains("super-secret-value"),
            "DTO leaked the OAuth client secret: {wire}"
        );
        assert!(wire.contains("\"has_client_secret\":true"));
        assert!(wire.contains("\"auth\":\"none\""));
    }

    #[test]
    fn mcp_oauth_form_edit_is_write_only_and_preserves_omitted_settings() {
        let mut parsed = sample_config();
        let mut input = http_input("oauth_srv", "https://mcp.example.test/mcp");
        input.oauth = Some(McpOAuthInput {
            auto: true,
            client_id: Some("client-1".to_owned()),
            client_secret: Some("secret-one".to_owned()),
            scope: Some("mcp:tools".to_owned()),
            ..McpOAuthInput::default()
        });
        apply_mcp_server(&mut parsed, &input).expect("apply oauth");
        let entry = mcp_entry(&parsed, "oauth_srv");
        let oauth = entry
            .get("oauth")
            .and_then(toml::Value::as_table)
            .expect("oauth table");
        assert_eq!(
            oauth.get("client_id").and_then(toml::Value::as_str),
            Some("client-1")
        );
        assert_eq!(
            oauth.get("client_secret").and_then(toml::Value::as_str),
            Some("secret-one")
        );
        assert_eq!(
            oauth.get("scope").and_then(toml::Value::as_str),
            Some("mcp:tools")
        );

        // Edit with a blank secret: the stored secret and omitted fields are kept.
        let mut edit_input = edit(&input);
        edit_input.oauth = Some(McpOAuthInput {
            client_secret: Some("   ".to_owned()),
            ..McpOAuthInput::default()
        });
        apply_mcp_server(&mut parsed, &edit_input).expect("blank secret keeps");
        let oauth = mcp_entry(&parsed, "oauth_srv")
            .get("oauth")
            .and_then(toml::Value::as_table)
            .expect("oauth table");
        assert_eq!(
            oauth.get("client_secret").and_then(toml::Value::as_str),
            Some("secret-one"),
            "blank write-only secret keeps the stored value"
        );
        assert_eq!(
            oauth.get("client_id").and_then(toml::Value::as_str),
            Some("client-1")
        );
        assert_eq!(
            oauth.get("scope").and_then(toml::Value::as_str),
            Some("mcp:tools")
        );

        // Edit with `oauth: None` (a form/import that omits OAuth) preserves the block.
        edit_input.oauth = None;
        apply_mcp_server(&mut parsed, &edit_input).expect("preserve oauth");
        assert_eq!(
            mcp_entry(&parsed, "oauth_srv")
                .get("oauth")
                .and_then(toml::Value::as_table)
                .and_then(|oauth| oauth.get("client_secret"))
                .and_then(toml::Value::as_str),
            Some("secret-one"),
            "omitted oauth preserves the stored block"
        );

        // A non-blank secret replaces it; an empty client id clears the key.
        edit_input.oauth = Some(McpOAuthInput {
            client_id: Some(String::new()),
            client_secret: Some("secret-two".to_owned()),
            ..McpOAuthInput::default()
        });
        apply_mcp_server(&mut parsed, &edit_input).expect("replace secret");
        let oauth = mcp_entry(&parsed, "oauth_srv")
            .get("oauth")
            .and_then(toml::Value::as_table)
            .expect("oauth table");
        assert_eq!(
            oauth.get("client_secret").and_then(toml::Value::as_str),
            Some("secret-two")
        );
        assert!(
            oauth.get("client_id").is_none(),
            "empty client id clears it"
        );
        assert_eq!(
            oauth.get("scope").and_then(toml::Value::as_str),
            Some("mcp:tools")
        );

        // Explicit removal of the secret keeps the rest of the table.
        edit_input.oauth = Some(McpOAuthInput {
            remove_client_secret: true,
            ..McpOAuthInput::default()
        });
        apply_mcp_server(&mut parsed, &edit_input).expect("remove secret");
        let oauth = mcp_entry(&parsed, "oauth_srv")
            .get("oauth")
            .and_then(toml::Value::as_table)
            .expect("oauth table");
        assert!(oauth.get("client_secret").is_none());
        assert_eq!(
            oauth.get("scope").and_then(toml::Value::as_str),
            Some("mcp:tools")
        );

        // Disabling writes `oauth = false`; `auto` writes `oauth = true`.
        edit_input.oauth = Some(McpOAuthInput {
            disabled: true,
            ..McpOAuthInput::default()
        });
        apply_mcp_server(&mut parsed, &edit_input).expect("disable oauth");
        assert_eq!(
            mcp_entry(&parsed, "oauth_srv")
                .get("oauth")
                .and_then(toml::Value::as_bool),
            Some(false)
        );
        edit_input.oauth = Some(McpOAuthInput {
            auto: true,
            ..McpOAuthInput::default()
        });
        apply_mcp_server(&mut parsed, &edit_input).expect("auto oauth");
        assert_eq!(
            mcp_entry(&parsed, "oauth_srv")
                .get("oauth")
                .and_then(toml::Value::as_bool),
            Some(true)
        );

        // Switching the server to stdio drops the remote-only OAuth block.
        let mut to_stdio = edit(&input);
        to_stdio.transport = "stdio".to_owned();
        to_stdio.command = "echo".to_owned();
        apply_mcp_server(&mut parsed, &to_stdio).expect("switch to stdio");
        assert!(
            mcp_entry(&parsed, "oauth_srv").get("oauth").is_none(),
            "stdio servers never keep OAuth settings"
        );
    }

    #[test]
    fn mcp_oauth_validation_rejects_unsafe_urls_and_import_maps_oauth() {
        for good in [
            "http://127.0.0.1:43210/callback",
            "http://localhost:8080/oauth/cb",
        ] {
            validate_mcp_oauth_redirect_uri(good).expect(good);
        }
        for bad in [
            "https://example.com/callback",
            "http://127.0.0.1/callback",
            "http://127.0.0.1:0/callback",
            "http://127.0.0.1:43210/",
            "http://127.0.0.1:43210/cb?x=1",
            "http://127.0.0.1:43210/cb#frag",
            "http://evil.example:43210/callback",
            "http://user@127.0.0.1:43210/cb",
            "http://127.0.0.1:43210/cb\r\n",
        ] {
            assert!(
                validate_mcp_oauth_redirect_uri(bad).is_err(),
                "redirect `{bad}` must be rejected"
            );
        }
        for good in [
            "https://auth.example.com/.well-known/oauth-authorization-server",
            "http://127.0.0.1:8080/meta",
            "http://localhost:8080/meta",
        ] {
            validate_mcp_oauth_metadata_url(good).expect(good);
        }
        for bad in [
            "http://auth.example.com/meta",
            "ftp://auth.example.com/meta",
            "https://user:pw@auth.example.com/meta",
            "https://auth.example.com/meta#frag",
            "not a url",
        ] {
            assert!(
                validate_mcp_oauth_metadata_url(bad).is_err(),
                "metadata URL `{bad}` must be rejected"
            );
        }

        // Import path: imported oauth settings are written as-is; `oauth = false`
        // is honoured; an invalid redirect URI rejects the whole import with no
        // mutation.
        let mut parsed = sample_config();
        let mut imported = http_input("imported", "https://imported.example.test/mcp");
        imported.oauth = Some(McpOAuthInput {
            client_id: Some("imp-client".to_owned()),
            client_secret: Some("imp-secret".to_owned()),
            scope: Some("mcp:tools".to_owned()),
            redirect_uri: Some("http://127.0.0.1:43210/callback".to_owned()),
            ..McpOAuthInput::default()
        });
        assert!(!apply_imported_mcp_server(&mut parsed, &imported).expect("import"));
        let oauth = mcp_entry(&parsed, "imported")
            .get("oauth")
            .and_then(toml::Value::as_table)
            .expect("imported oauth table");
        assert_eq!(
            oauth.get("client_id").and_then(toml::Value::as_str),
            Some("imp-client")
        );
        assert_eq!(
            oauth.get("client_secret").and_then(toml::Value::as_str),
            Some("imp-secret")
        );
        assert_eq!(
            oauth.get("redirect_uri").and_then(toml::Value::as_str),
            Some("http://127.0.0.1:43210/callback")
        );

        let mut off = http_input("off", "https://off.example.test/mcp");
        off.oauth = Some(McpOAuthInput {
            disabled: true,
            ..McpOAuthInput::default()
        });
        apply_imported_mcp_server(&mut parsed, &off).expect("import oauth=false");
        assert_eq!(
            mcp_entry(&parsed, "off")
                .get("oauth")
                .and_then(toml::Value::as_bool),
            Some(false)
        );

        let before = parsed.clone();
        let mut bad = http_input("bad", "https://bad.example.test/mcp");
        bad.oauth = Some(McpOAuthInput {
            redirect_uri: Some("http://evil.example/callback".to_owned()),
            ..McpOAuthInput::default()
        });
        assert!(apply_imported_mcp_server(&mut parsed, &bad).is_err());
        assert_eq!(parsed, before, "invalid imported OAuth writes nothing");
    }
}
