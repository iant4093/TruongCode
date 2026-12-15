//! Settings overview helpers (T6.3): read-only projection of the **global**
//! config for the Permissions editor and MCP server list, plus the safe
//! in-place permission write used by `set_permission`.
//!
//! Security notes:
//! * only the global config file is read here; project `opencode.toml`
//!   `[mcp.servers]` are never surfaced (project MCP is ignored by the loader);
//! * MCP `env` and `headers` values are intentionally never copied into the
//!   overview DTO — only name, transport, command/args or URL and enabled;
//! * setting a permission replaces only that action's global rules with a
//!   single `action = "allow|ask|deny"` entry. Other actions, pattern tables
//!   for other actions, `default_model`, `reasoning_effort`, MCP servers and
//!   every unrelated key are preserved. Project rules remain narrowing-only.
//! * `set_permission` never touches project config.

use std::collections::BTreeSet;
use std::path::Path;

use crate::dto::{McpServerSettingDto, PermissionSettingDto, SettingsOverview};

/// The seven canonical permission actions exposed by the desktop editor.
pub const PERMISSION_ACTIONS: [&str; 7] = [
    "read", "edit", "glob", "grep", "shell", "webfetch", "subagent",
];

/// Accepted permission effects.
pub const PERMISSION_EFFECTS: [&str; 3] = ["allow", "ask", "deny"];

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
fn permission_keys(action: &str) -> &'static [&'static str] {
    match action {
        "read" => &["read"],
        "edit" => &["edit"],
        "glob" => &["glob"],
        "grep" => &["grep"],
        "shell" => &["shell", "bash"],
        "webfetch" => &["webfetch"],
        "subagent" => &["subagent"],
        _ => &[],
    }
}

fn effect_from_value(value: &toml::Value) -> Option<&'static str> {
    value.as_str().and_then(|text| canonical_effect(text).ok())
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
    let permissions = table.get("permissions").and_then(toml::Value::as_table);
    let mut value = None;
    for key in permission_keys(action) {
        if let Some(found) = permissions.and_then(|map| map.get(*key)) {
            value = Some(found);
            break;
        }
    }
    match value {
        Some(toml::Value::String(raw)) => PermissionSettingDto {
            action: action.to_owned(),
            effect: canonical_effect(raw).unwrap_or("ask").to_owned(),
            has_pattern_rules: false,
            pattern_count: 0,
        },
        Some(toml::Value::Table(rules)) => {
            let pattern_count = u32::try_from(rules.len()).unwrap_or(u32::MAX);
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
                pattern_count,
            }
        }
        _ => PermissionSettingDto {
            action: action.to_owned(),
            effect: "ask".to_owned(),
            has_pattern_rules: false,
            pattern_count: 0,
        },
    }
}

/// All seven permission settings in canonical order.
pub fn permission_settings(table: &toml::Table) -> Vec<PermissionSettingDto> {
    PERMISSION_ACTIONS
        .iter()
        .map(|action| permission_setting(table, action))
        .collect()
}

/// Global MCP servers for the read-only settings list.
///
/// Reads only the global config's `[mcp.servers]` table; project MCP entries are
/// never consulted. `env` and `headers` are never read or returned. The
/// transport is normalized to `stdio` or `http`; `summary` is `command args…`
/// for stdio and the URL for HTTP servers. Names are sorted.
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
        let enabled = entry
            .get("enabled")
            .and_then(toml::Value::as_bool)
            .unwrap_or(true);
        let summary = if http {
            entry
                .get("url")
                .and_then(toml::Value::as_str)
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .unwrap_or("(no URL configured)")
                .to_owned()
        } else {
            let command = entry
                .get("command")
                .and_then(toml::Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if command.is_empty() {
                "(no command configured)".to_owned()
            } else {
                let args: Vec<&str> = entry
                    .get("args")
                    .and_then(toml::Value::as_array)
                    .map(|args| args.iter().filter_map(toml::Value::as_str).collect())
                    .unwrap_or_default();
                if args.is_empty() {
                    command.to_owned()
                } else {
                    format!("{command} {}", args.join(" "))
                }
            }
        };
        servers.push(McpServerSettingDto {
            name: name.clone(),
            transport,
            summary,
            enabled,
        });
    }
    servers.sort_by(|left, right| left.name.cmp(&right.name));
    servers
}

/// Build the settings overview from the global config path + parsed table.
pub fn build_settings_overview(config_path: &Path, table: &toml::Table) -> SettingsOverview {
    SettingsOverview {
        config_path: config_path.display().to_string(),
        permissions: permission_settings(table),
        mcp_servers: mcp_server_settings(table),
    }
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

    #[test]
    fn missing_permissions_fall_back_to_ask_and_all_seven_are_listed_in_order() {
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
    fn mcp_overview_is_global_only_and_never_exposes_env_or_headers() {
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
        assert_eq!(servers[1].name, "zeta");
        assert_eq!(servers[1].transport, "stdio");
        assert_eq!(servers[1].summary, "zeta-mcp --stdio --verbose");
        assert!(servers[1].enabled);
        let json = serde_json::to_string(&servers).expect("serialize servers");
        assert!(
            !json.contains("secret"),
            "no env/header values in DTO: {json}"
        );
        assert!(!json.contains("Authorization"));
        assert!(!json.contains("ZETA_SECRET"));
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
}
