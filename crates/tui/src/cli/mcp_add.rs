//! Register a trusted global MCP server without connecting to it. Keep
//! existing TOML bytes intact and validate the proposed file before replacing it.

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use opencode_core::PermissionEffect;
use opencode_integrations::config::{
    load_config, parse_opencode_mcp_import, replace_mcp_registration, ConfigPaths, McpServerConfig,
    McpTransport,
};
use opencode_integrations::mcp::{OAuthTokenStore, MCP_OAUTH_FILE_NAME};
use opencode_storage::repository::ReadOnlyApprovals;
use serde_json::json;
use uuid::Uuid;

use super::{runtime, CliError};
use crate::local_context::file::{stamp, verify, Stamp};

/// Add either a local executable and arguments after -- or a remote endpoint.
#[derive(Clone, PartialEq, Eq, clap::Args)]
#[command(after_help = format!(
    "Use whole milliseconds from 1 to {}. Omitted phases inherit the global value, then the built-in default.",
    opencode_integrations::mcp::McpTimeout::MAX_MS
))]
pub struct McpAddArgs {
    /// Lowercase server name. May include digits, hyphens and underscores.
    name: String,
    /// Confirm registration in the trusted global config. Project MCP is disabled.
    #[arg(long, required = true)]
    global: bool,
    /// Replace an existing registration in full. Supply all settings again.
    /// A saved account or matching allow rule prevents replacement.
    #[arg(long)]
    replace: bool,
    /// Register without enabling the server.
    #[arg(long)]
    disabled: bool,
    /// Allow this trusted server to advertise skills for explicit inspection.
    #[arg(long)]
    skills: bool,
    /// Probe for stateless MCP, require that revision, or use legacy sessions.
    #[arg(long, value_parser = ["auto", "2026-07-28", "legacy"], default_value = "auto")]
    protocol: String,
    #[command(flatten)]
    timeouts: super::mcp_timeout::TimeoutArgs,
    /// Share this registration directory as the local server's fixed MCP root in every workspace.
    #[arg(long)]
    share_cwd: bool,
    /// Streamable HTTP endpoint.
    #[arg(long, value_name = "URL")]
    url: Option<String>,
    /// HTTP header for a remote server. Repeat for multiple headers.
    #[arg(long, value_name = "NAME=VALUE")]
    header: Vec<String>,
    /// Environment variable for a local server. Repeat for multiple variables.
    #[arg(long, value_name = "KEY=VALUE")]
    env: Vec<String>,
    /// PATH name or absolute executable. Arguments run from this registration directory.
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<String>,
}

// Even accidental debug logging of CLI arguments must not expose credentials.
impl std::fmt::Debug for McpAddArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpAddArgs")
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

fn error(message: &str) -> CliError {
    CliError::Message(message.into())
}

fn pairs(values: &[String], case_insensitive: bool) -> Result<BTreeMap<&str, &str>, CliError> {
    let mut result = BTreeMap::new();
    for pair in values {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| error("Expected a NAME=VALUE pair."))?;
        if (case_insensitive
            && result
                .keys()
                .any(|other: &&str| other.eq_ignore_ascii_case(key)))
            || result.insert(key, value).is_some()
        {
            return Err(error("Duplicate environment variable or HTTP header."));
        }
    }
    Ok(result)
}

fn prepare(args: &McpAddArgs) -> Result<McpServerConfig, CliError> {
    if !args.global {
        return Err(error("MCP registration requires --global."));
    }
    if args.share_cwd && args.url.is_some() {
        return Err(error("Only local commands can use --share-cwd."));
    }
    let mut entry = match (&args.url, args.command.is_empty()) {
        (Some(url), true) if args.env.is_empty() => json!({
            "type":"remote", "url":url, "headers":pairs(&args.header,true)?, "enabled":!args.disabled
        }),
        (None, false) if args.header.is_empty() => {
            let program = &args.command[0];
            // A global entry is loaded from many workspaces. Never rediscover
            // a relative executable against a later process's launch directory.
            if !Path::new(program).is_absolute()
                && (program.contains(['/', '\\', ':']) || matches!(program.as_str(), "." | ".."))
            {
                return Err(error("Use a bare executable name on PATH or an absolute executable path."));
            }
            // A script, module, or config path can be embedded in any argument.
            // Pin the directory once instead of trying to interpret the argv.
            let cwd = if args.command.len() > 1 || args.share_cwd {
                let directory = runtime::current_workspace_root()
                    .map_err(|_| error("Could not resolve the registration directory."))?;
                let text = directory.to_str()
                    .filter(|text| text.trim() == *text)
                    .ok_or_else(|| error("Cannot represent this directory in global config.toml."))?;
                Some(text.to_owned())
            } else {
                None
            };
            json!({
                "type":"local", "command":args.command, "cwd":cwd,
                "environment":pairs(&args.env,cfg!(windows))?, "enabled":!args.disabled
            })
        }
        _ => return Err(error("Use --url URL with optional --header, or -- COMMAND ARGS with optional --env before --.")),
    };
    entry["protocol"] = json!(args.protocol);
    let source = json!({"mcp":{"servers":{(args.name.clone()):entry}}}).to_string();
    let server = parse_opencode_mcp_import(&source)
        .ok()
        .and_then(|outcome| outcome.servers.into_iter().next())
        .filter(|server| server.importable && server.name == args.name)
        .ok_or_else(|| {
            error("Invalid MCP server. Check the name, command or HTTP(S) URL and key/value pairs.")
        })?;
    let mut config = server.config;
    // Imports cannot grant consent. Only this explicit global registration can.
    config.skills = args.skills;
    // Only persist explicit per-server choices. The settings loader resolves
    // inherited phases when it loads the trusted global file.
    config.timeout = args.timeouts.overrides();
    // Import trims values for a form. CLI argv is already tokenized. Keep
    // significant argument whitespace and reject controls before persistence.
    if let Some((program, argv)) = args.command.split_first() {
        if config.command.as_ref() != Some(program)
            || argv
                .iter()
                .any(|arg| arg.chars().any(char::is_control) || arg.chars().count() > 2048)
        {
            return Err(error("Invalid command or argument."));
        }
        config.args = argv.to_vec();
        if args.share_cwd {
            if !config
                .cwd
                .as_deref()
                .is_some_and(|cwd| McpServerConfig::can_share_cwd(Path::new(cwd)))
            {
                return Err(error(
                    "Choose a direct, accessible local directory to share.",
                ));
            }
            config.share_cwd = true;
        }
    }
    Ok(config)
}

fn direct_entry(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject junctions and other reparse points as well as symlinks.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        !metadata.is_symlink()
    }
}

fn verify_directory(path: &Path) -> Result<(), CliError> {
    if fs::symlink_metadata(path).is_ok_and(|meta| direct_entry(&meta) && meta.is_dir()) {
        Ok(())
    } else {
        Err(error(
            "The global config directory must be a real directory.",
        ))
    }
}

fn changed() -> CliError {
    error("Global config.toml changed during registration. Retry the command.")
}

fn read_current(path: &Path) -> Result<Option<(Stamp, String)>, CliError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if direct_entry(&metadata) && metadata.is_file() => {
            let initial = stamp(path, false).map_err(|_| changed())?;
            let mut file = fs::File::open(path).map_err(|_| changed())?;
            verify(path, &file, initial).map_err(|_| changed())?;
            let mut content = String::new();
            file.read_to_string(&mut content)
                .map_err(|_| error("Could not read the global configuration."))?;
            verify(path, &file, initial).map_err(|_| changed())?;
            Ok(Some((initial, content)))
        }
        Ok(_) => Err(error(
            "Global config.toml must be a regular file, not a link.",
        )),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(error("Could not inspect the global configuration.")),
    }
}

struct Pending {
    path: PathBuf,
    file: fs::File,
    published: bool,
}

impl Pending {
    fn owns(&self) -> bool {
        stamp(&self.path, false)
            .and_then(|current| verify(&self.path, &self.file, current))
            .is_ok()
    }

    fn publish(
        mut self,
        destination: &Path,
        original: Option<(Stamp, String)>,
        expected: &str,
    ) -> Result<(), CliError> {
        if !self.owns()
            || read_current(&self.path)?.is_none_or(|(_, content)| content != expected)
            || read_current(destination)? != original
        {
            return Err(changed());
        }
        fs::rename(&self.path, destination)
            .map_err(|_| error("Could not atomically replace global config.toml."))?;
        self.published = true;
        Ok(())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.published && self.owns() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn check_bindings(paths: &ConfigPaths, name: &str) -> Result<(), CliError> {
    if !paths.data_dir.is_absolute() {
        return Err(error("The global data directory must be absolute."));
    }
    let store = OAuthTokenStore::new(paths.data_dir.join(MCP_OAUTH_FILE_NAME));
    if store
        .read_server(name)
        .map_err(|_| error("Could not verify saved MCP accounts."))?
        .is_some()
    {
        return Err(error(
            "Sign out of this MCP server before replacing it or use a new name.",
        ));
    }
    if ReadOnlyApprovals::has_mcp_allow(&runtime::database_path(paths), name)
        .map_err(|_| error("Could not verify saved project permissions."))?
    {
        return Err(error("A saved project permission could apply to this server. Review permissions or use a new name."));
    }
    Ok(())
}

fn register(
    mut paths: ConfigPaths,
    mut config: McpServerConfig,
    replace: bool,
) -> Result<(), CliError> {
    let dir = &paths.global_config_dir;
    if !replace {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(dir)
            .map_err(|_| error("Could not create the global config directory."))?;
    } else if matches!(fs::symlink_metadata(dir), Err(e) if e.kind() == ErrorKind::NotFound) {
        return Err(error(
            "No global registration exists. Omit --replace to add one.",
        ));
    }
    verify_directory(dir)?;
    let destination = paths.global_config.clone();
    let original = read_current(&destination)?;
    let mut table =
        toml::Table::try_from(&config).map_err(|_| error("Could not encode the MCP server."))?;
    table.remove("name");
    match config.transport {
        McpTransport::Stdio => {
            table.remove("headers");
        }
        McpTransport::StreamableHttp => {
            table.remove("env");
            table.remove("args");
        }
    }
    let existing = original.as_ref().map_or("", |(_, text)| text.as_str());
    let parsed = toml::from_str::<toml::Table>(existing)
        .map_err(|_| error("Invalid global config.toml."))?;
    let exists = parsed
        .get("mcp")
        .and_then(|m| m.get("servers"))
        .and_then(|s| s.get(&config.name))
        .is_some();
    let proposed = if replace {
        if !exists {
            return Err(error(
                "No global registration with that exact name. Omit --replace to add one.",
            ));
        }
        let loaded = load_config(&paths).map_err(|_| error("Invalid global MCP configuration."))?;
        if loaded.mcp_server(&config.name).is_none() {
            return Err(error("Could not verify the existing global registration."));
        }
        check_bindings(&paths, &config.name)?;
        replace_mcp_registration(existing, &config.name, &table).ok_or_else(|| {
            error("Could not replace this MCP server without changing other settings.")
        })?
    } else {
        if exists {
            return Err(error("This MCP server is already registered. Use --replace to supply all settings again."));
        }
        let servers = BTreeMap::from([(&config.name, table)]);
        let addition = toml::to_string(&BTreeMap::from([(
            "mcp",
            BTreeMap::from([("servers", servers)]),
        )]))
        .map_err(|_| error("Could not encode the MCP settings."))?;
        format!("{existing}\n{addition}\n")
    };

    // A fixed sibling opened exclusively also serializes concurrent add calls.
    // Acquire ownership before installing our cleanup guard.
    let temp = dir.join(".config.toml.mcp-add.tmp");
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&temp).map_err(|_| {
        error("Could not create a private temporary file. Check directory permissions and concurrent registrations.")
    })?;
    let mut pending = Pending {
        path: temp,
        file,
        published: false,
    };
    pending
        .file
        .write_all(proposed.as_bytes())
        .and_then(|()| pending.file.sync_all())
        .map_err(|_| error("Could not save the proposed MCP configuration."))?;
    // Use the production settings loader on exactly the staged global file.
    paths.global_config = pending.path.clone();
    let loaded = load_config(&paths)
        .map_err(|_| error("Invalid global config.toml or incompatible MCP table."))?;
    // Compare against exactly the inherited phases in the original bytes.
    // Filling them before encoding would pin the server to today's defaults.
    let defaults = parsed
        .get("mcp")
        .and_then(|m| m.get("timeout"))
        .map(|raw| raw.clone().try_into())
        .transpose()
        .map_err(|_| error("Invalid global MCP timeouts."))?
        .unwrap_or_default();
    config.timeout = config.timeout.with_defaults(defaults);
    if loaded.mcp_server(&config.name) != Some(&config) {
        return Err(error(
            "MCP registration did not round-trip through the settings loader.",
        ));
    }
    if replace {
        if loaded.permission_rules().iter().any(|rule| {
            rule.effect == PermissionEffect::Allow
                && ReadOnlyApprovals::mcp_allow_overlaps(&config.name, rule.action, &rule.pattern)
        }) {
            return Err(error("A global permission could apply to this server. Review permissions or use a new name."));
        }
        check_bindings(&paths, &config.name)?;
    }
    verify_directory(dir)?;
    pending.publish(&destination, original, &proposed)
}

// Registering and listing global servers must not consult project settings.
pub(super) fn global_paths() -> Result<ConfigPaths, CliError> {
    let mut paths = ConfigPaths::from_env(".")
        .map_err(|_| error("Could not locate the global configuration."))?;
    // A relative XDG_CONFIG_HOME or APPDATA could otherwise start a server
    // from the invoking project as if it were a trusted global registration.
    if !paths.global_config_dir.is_absolute() {
        return Err(error("The global config directory must be absolute."));
    }
    paths.workspace_root = paths.global_config_dir.join(Uuid::new_v4().to_string());
    paths.project_config = paths.workspace_root.join("opencode.toml");
    Ok(paths)
}

pub(super) fn command(args: McpAddArgs) -> Result<i32, CliError> {
    let config = prepare(&args)?;
    let paths = global_paths()?;
    let enabled = config.enabled;
    register(paths, config, args.replace)?;
    let (action, failed) = if args.replace {
        (
            "Replaced",
            "The global MCP server was replaced but printing failed. Review your global configuration before retrying.",
        )
    } else {
        (
            "Registered",
            "The global MCP server was registered but printing failed. Review your global configuration before retrying.",
        )
    };
    let state = if enabled { "" } else { "disabled " };
    super::write_mutation_receipt(
        std::io::stdout().lock(),
        format_args!("{action} a {state}global MCP server."),
        failed,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_config_changes_and_staging_replacements_cannot_publish_an_earlier_review() {
        for race in ["destination", "same bytes", "stage", "substitute"] {
            let dir = tempfile::tempdir().unwrap();
            let destination = dir.path().join("config.toml");
            fs::write(&destination, "original").unwrap();
            let original = read_current(&destination).unwrap();
            let path = dir.path().join("pending");
            fs::write(&path, "proposal").unwrap();
            let pending = Pending {
                file: fs::File::open(&path).unwrap(),
                path: path.clone(),
                published: false,
            };
            match race {
                "destination" => fs::write(&destination, "changed").unwrap(),
                "same bytes" => {
                    fs::rename(&destination, dir.path().join("old")).unwrap();
                    fs::write(&destination, "original").unwrap();
                }
                "stage" => fs::write(&path, "changed").unwrap(),
                _ => {
                    fs::rename(&path, dir.path().join("old")).unwrap();
                    fs::write(&path, "proposal").unwrap();
                }
            }
            assert!(pending.publish(&destination, original, "proposal").is_err());
            assert_eq!(
                fs::read_to_string(destination).unwrap(),
                if race == "destination" {
                    "changed"
                } else {
                    "original"
                }
            );
            assert_eq!(path.exists(), race == "substitute");
        }
    }
}
