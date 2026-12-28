//! CLI phase limits use the same checked millisecond values as global settings.
use super::{inventory, CliError};
use opencode_integrations::config::{load_config, ConfigPaths, McpServerConfig};
use opencode_integrations::mcp::{
    McpTimeout, McpTimeouts, DEFAULT_REQUEST_TIMEOUT, DEFAULT_STARTUP_TIMEOUT,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, clap::Args)]
pub(super) struct TimeoutArgs {
    /// Limit server startup in milliseconds.
    #[arg(long, value_name = "MS", value_parser = Milliseconds)]
    startup_timeout_ms: Option<McpTimeout>,
    /// Limit catalog requests in milliseconds.
    #[arg(long, value_name = "MS", value_parser = Milliseconds)]
    catalog_timeout_ms: Option<McpTimeout>,
    /// Limit tool, prompt and resource calls in milliseconds.
    #[arg(long, value_name = "MS", value_parser = Milliseconds)]
    execution_timeout_ms: Option<McpTimeout>,
}

// Clap's standard value validator prints the rejected token. An accidentally
// misplaced --header or --env value here may contain a credential.
#[derive(Clone)]
struct Milliseconds;

impl clap::builder::TypedValueParser for Milliseconds {
    type Value = McpTimeout;

    fn parse_ref(
        &self,
        _: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &std::ffi::OsStr,
    ) -> Result<Self::Value, clap::Error> {
        value
            .to_str()
            .filter(|s| s.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|s| s.parse().ok())
            .and_then(McpTimeout::from_millis)
            .ok_or_else(|| {
                clap::Error::raw(
                    clap::error::ErrorKind::ValueValidation,
                    format!(
                        "--{} requires a whole number from 1 to {} milliseconds",
                        arg.and_then(clap::Arg::get_long).unwrap_or("timeout"),
                        McpTimeout::MAX_MS
                    ),
                )
            })
    }
}

impl TimeoutArgs {
    pub(super) fn overrides(self) -> McpTimeouts {
        McpTimeouts {
            startup: self.startup_timeout_ms,
            catalog: self.catalog_timeout_ms,
            execution: self.execution_timeout_ms,
        }
    }
}

// Serializing the inventory fields directly keeps the existing MCP JSON
// schema, including omitted diagnostics and the redacted auth projection.
#[derive(serde::Serialize)]
pub(super) struct Report {
    pub(super) servers: Vec<Entry>,
}

#[derive(serde::Serialize)]
pub(super) struct Entry {
    #[serde(flatten)]
    pub(super) server: inventory::McpServerRow,
    pub(super) timeout_ms: Effective,
}

#[derive(serde::Serialize)]
pub(super) struct Effective {
    pub(super) startup: u128,
    pub(super) catalog: u128,
    pub(super) execution: u128,
}

impl From<McpTimeouts> for Effective {
    fn from(limits: McpTimeouts) -> Self {
        Self {
            startup: limits
                .startup
                .map_or(DEFAULT_STARTUP_TIMEOUT, McpTimeout::duration)
                .as_millis(),
            catalog: limits
                .catalog
                .map_or(DEFAULT_REQUEST_TIMEOUT, McpTimeout::duration)
                .as_millis(),
            execution: limits
                .execution
                .map_or(DEFAULT_REQUEST_TIMEOUT, McpTimeout::duration)
                .as_millis(),
        }
    }
}

fn snapshot(paths: &ConfigPaths) -> Result<BTreeMap<String, McpServerConfig>, CliError> {
    Ok(load_config(paths)?.mcp_servers)
}

fn settings_changed() -> CliError {
    CliError::Message("Could not verify the same global MCP settings. Run mcp list again.".into())
}

pub(super) async fn report(
    paths: &ConfigPaths,
    progress: bool,
    json: bool,
) -> Result<Report, CliError> {
    // Connect and project timeouts from the same trusted registrations.
    // Check the full map after shutdown, including fields we never display.
    let config = load_config(paths)?;
    let rows = inventory::mcp_inventory(&config, paths, progress)
        .await?
        .servers;
    let visible = super::mcp_list::visible_names(paths, &config.mcp_servers);
    let mut report = complete(paths, config.mcp_servers, rows)?;
    for entry in &mut report.servers {
        if !visible.contains(&entry.server.name) {
            if json {
                // A replacement identity could target the wrong server in a script.
                return Err(CliError::Message(
                    "MCP server names cannot be shown safely in JSON. Check local registrations and account settings.".into(),
                ));
            }
            // A failure diagnostic can repeat the registration name.
            entry.server.name = super::mcp_list::HIDDEN.into();
            entry.server.error = None;
            entry.server.auth.message = None;
        }
    }
    Ok(report)
}

fn complete(
    paths: &ConfigPaths,
    before: BTreeMap<String, McpServerConfig>,
    rows: Vec<inventory::McpServerRow>,
) -> Result<Report, CliError> {
    if before.len() != rows.len() || before != snapshot(paths).map_err(|_| settings_changed())? {
        return Err(settings_changed());
    }
    let mut servers = Vec::with_capacity(rows.len());
    for (server, config) in rows.into_iter().zip(before.into_values()) {
        if server.name != config.name
            || server.enabled != config.enabled
            || server.transport != inventory::transport_label(config.transport)
        {
            return Err(settings_changed());
        }
        servers.push(Entry {
            server,
            timeout_ms: config.timeout.into(),
        });
    }
    Ok(Report { servers })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_server_outcomes_cannot_acquire_new_phase_limits() {
        let root = tempfile::TempDir::new().unwrap();
        let paths =
            ConfigPaths::from_roots(root.path(), root.path(), root.path().join("workspace"));
        std::fs::create_dir_all(&paths.global_config_dir).unwrap();
        let settings = concat!(
            "[mcp.servers.demo]\n",
            "transport='stdio'\ncommand='safe-bin'\n",
            "enabled=false\ntimeout=10200\n",
        );
        std::fs::write(&paths.global_config, settings).unwrap();
        let server = inventory::McpServerRow {
            name: "demo".into(),
            transport: "stdio".into(),
            enabled: false,
            connected: false,
            status: "disabled".into(),
            auth: inventory::McpAuthRow {
                state: "none".into(),
                message: None,
            },
            tools: 0,
            prompts: 0,
            resources: 0,
            resource_templates: 0,
            error: None,
        };
        // Keep the old size and modification time to prove the guard compares
        // settings, not filesystem timestamps.
        let original = snapshot(&paths).unwrap();
        let first = complete(&paths, snapshot(&paths).unwrap(), vec![server.clone()]).unwrap();
        assert_eq!(first.servers[0].timeout_ms.startup, 10200);
        let modified = std::fs::metadata(&paths.global_config)
            .unwrap()
            .modified()
            .unwrap();
        std::fs::write(&paths.global_config, settings.replace("10200", "30200")).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&paths.global_config)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert!(complete(&paths, original, vec![server.clone()]).is_err());
        let mut other = server.clone();
        other.name = "different".into();
        assert!(complete(&paths, snapshot(&paths).unwrap(), vec![other]).is_err());
        let mut transport = server.clone();
        transport.transport = "streamable_http".into();
        assert!(complete(&paths, snapshot(&paths).unwrap(), vec![transport]).is_err());
        let report = complete(&paths, snapshot(&paths).unwrap(), vec![server]).unwrap();
        assert_eq!(report.servers[0].timeout_ms.execution, 30200);
    }
}
