//! User-requested inspection only. Keep server identities and untrusted
//! instructions out of model context, the skill store and diagnostic logs.

use std::io::Write;

use crate::skills::mcp::TextGuard;
use opencode_integrations::{
    config::{load_config, provider_roots, ConfigPaths, McpServerConfig},
    mcp::{
        skills::McpSkill, McpManager, McpServerOutcome, McpSkillSource, OAuthTokenStore,
        MAX_NAME_CHARS, MAX_RESOURCE_READ_BYTES, MAX_RESOURCE_URI_CHARS, MCP_OAUTH_FILE_NAME,
    },
};
use serde::Serialize;

use super::{display, mcp_add, print_listing, CliError};

#[derive(Clone, PartialEq, Eq, clap::Args)]
#[command(
    after_help = "Only enabled global servers with skills = true are contacted. Register one with mcp add --global --skills. Inspection never installs or runs a skill."
)]
pub struct McpSkillsArgs {
    /// Exact global server name. Omit to list all opted-in sources.
    server: Option<String>,
    /// Inspect a verified SKILL.md on the named server, including an unlisted skill.
    /// Use a server identifier such as skill://docs/guide/SKILL.md or
    /// docs://team/guide/SKILL.md. The CLI never opens the identifier as a URL.
    #[arg(long, value_name = "SCHEME://.../SKILL.md", requires = "server")]
    uri: Option<String>,
    /// Inspect this listed supporting file instead of SKILL.md (UTF-8 text up to 64 KiB).
    #[arg(long, value_name = "REL", requires = "uri")]
    file: Option<String>,
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

impl std::fmt::Debug for McpSkillsArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpSkillsArgs")
            .field("json", &self.json)
            .finish_non_exhaustive()
    }
}

fn error(message: &'static str) -> CliError {
    CliError::Message(message.into())
}

fn valid_uri(uri: &str) -> bool {
    // A resource ID is opaque to the CLI. Exclude common URL transports
    // and drive letters before listing or sending the exact original ID.
    McpSkill::valid_uri(uri)
        && uri.split_once("://").is_some_and(|(scheme, _)| {
            scheme.len() > 1
                && !scheme.to_ascii_lowercase().split('+').any(|part| {
                    matches!(
                        part,
                        "http"
                            | "https"
                            | "ws"
                            | "wss"
                            | "ftp"
                            | "ftps"
                            | "sftp"
                            | "ssh"
                            | "git"
                            | "smb"
                            | "file"
                    )
                })
        })
}

fn validate(args: &McpSkillsArgs) -> Result<(), CliError> {
    if let Some(uri) = args.uri.as_deref() {
        if args.server.is_none() || !valid_uri(uri) {
            return Err(error(
                "Use a named server and a custom MCP resource identifier ending in /SKILL.md.",
            ));
        }
    }
    if let Some(file) = args.file.as_deref() {
        if args.uri.is_none()
            || file == "SKILL.md"
            || file.len() > MAX_RESOURCE_URI_CHARS
            || !file.split('/').all(|part| {
                !part.is_empty()
                    && !part.ends_with('.')
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
            })
        {
            return Err(error(
                "Use --file with a relative supporting path from this skill.",
            ));
        }
    }
    Ok(())
}

fn selected(
    paths: &ConfigPaths,
    requested: Option<&str>,
) -> Result<Vec<McpServerConfig>, CliError> {
    let servers = load_config(paths)
        .map_err(|_| error("Could not read the global MCP configuration."))?
        .mcp_servers;
    let mut selected = Vec::new();
    for (name, server) in &servers {
        if !server.enabled || !server.skills || requested.is_some_and(|key| key != name) {
            continue;
        }
        // MCP uses a trimmed identity for sessions and OAuth. Never let a
        // second registration collapse onto the same server behind a label.
        if server.name != *name
            || name.trim() != name
            || name.chars().count() > MAX_NAME_CHARS
            || display::label(name) != name.as_str()
            || name.contains(['\u{200b}', '\u{feff}'])
            || servers.keys().any(|key| key != name && key.trim() == name)
        {
            return Err(error(
                "Choose a unique, unambiguous global MCP server name.",
            ));
        }
        selected.push(server.clone());
    }
    if requested.is_some() && selected.is_empty() {
        return Err(error(
            "No enabled global MCP server with this exact name has skills = true.",
        ));
    }
    Ok(selected)
}

fn check(guard: &TextGuard, value: &str) -> Result<(), CliError> {
    guard
        .allows(value)
        .then_some(())
        .ok_or_else(|| error("MCP skill content withheld because it contains private values."))
}

#[derive(Serialize)]
struct Summary {
    name: String,
    description: String,
    uri: String,
    file_count: usize,
}

impl From<&McpSkill> for Summary {
    fn from(skill: &McpSkill) -> Self {
        Self {
            name: skill.name().into(),
            description: skill.description().into(),
            uri: skill.uri().into(),
            file_count: skill.files().count(),
        }
    }
}

#[derive(Serialize)]
struct Server {
    server: String,
    status: &'static str,
    skills: Vec<Summary>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Report {
    Catalog {
        servers: Vec<Server>,
    },
    File {
        server: String,
        #[serde(flatten)]
        skill: Summary,
        file: String,
        files: Vec<String>,
        text: String,
    },
}

impl Report {
    fn render(&self, json: bool) -> Result<String, CliError> {
        if json {
            return Ok(format!("{}\n", serde_json::to_string(self)?));
        }
        let mut output = String::new();
        match self {
            Self::Catalog { servers } => {
                if servers.is_empty() {
                    output.push_str("No enabled global MCP servers have skills = true.\n");
                }
                for row in servers {
                    output.push_str(&format!(
                        "{}  {}  ({} listed)\n",
                        row.server,
                        row.status,
                        row.skills.len()
                    ));
                    for skill in &row.skills {
                        output.push_str(&format!(
                            "  {}  {}\n    {}\n",
                            skill.name, skill.uri, skill.description
                        ));
                    }
                }
            }
            Self::File {
                server,
                skill,
                file,
                files,
                text,
            } => {
                output.push_str(&format!("{}  {}  {}\n", server, skill.uri, file));
                if file == "SKILL.md" && !files.is_empty() {
                    output.push_str("Supporting files\n");
                    for path in files {
                        output.push_str(&format!("  {path}\n"));
                    }
                }
                output.push('\n');
                output.push_str(text);
                if !text.ends_with('\n') {
                    output.push('\n');
                }
            }
        }
        Ok(output)
    }
}

fn catalog(
    manager: &McpManager,
    outcomes: &[McpServerOutcome],
    sources: &[McpSkillSource],
) -> Result<Report, CliError> {
    let listed = manager.listed_skills();
    if listed.len() > 1024 {
        return Err(error(
            "Too many MCP skills to display. Specify a server name.",
        ));
    }
    let mut servers = Vec::new();
    for outcome in outcomes {
        let name = outcome.name();
        let source = sources.iter().find(|source| source.server() == name);
        let status = if !outcome.is_connected() {
            "unavailable"
        } else if source.is_none() {
            "unsupported"
        } else {
            "connected"
        };
        let mut skills: Vec<_> = listed
            .iter()
            .filter(|binding| Some(binding.source()) == source)
            .map(|binding| binding.entry())
            .filter(|skill| valid_uri(skill.uri()))
            .map(Summary::from)
            .collect();
        skills.sort_by(|a, b| a.uri.cmp(&b.uri));
        servers.push(Server {
            server: name.to_owned(),
            status,
            skills,
        });
    }
    Ok(Report::Catalog { servers })
}

fn stale() -> CliError {
    error("MCP skill settings or source changed. Inspect the server again.")
}

async fn inspect(
    manager: &McpManager,
    args: &McpSkillsArgs,
    servers: &[McpServerConfig],
    paths: &ConfigPaths,
    guard: &TextGuard,
) -> Result<Report, CliError> {
    let current = || {
        if selected(paths, args.server.as_deref())? != servers {
            return Err(stale());
        }
        Ok(())
    };
    let outcomes = manager.connect_all(servers).await;
    current()?;
    let sources = manager.skill_sources();
    let report =
        if let (Some(name), Some(uri)) = (args.server.as_deref(), args.uri.as_deref()) {
            let source = sources.iter().find(|s| s.server() == name).ok_or_else(|| {
                error("The selected MCP server is unavailable or did not negotiate Skills.")
            })?;
            let binding = match manager
                .listed_skills()
                .into_iter()
                .find(|b| b.source() == source && b.entry().uri() == uri)
            {
                Some(binding) => binding,
                None => manager.resolve_skill(source, uri).await.map_err(|_| {
                    error("Could not verify the requested MCP skill on this server.")
                })?,
            };
            let file = args.file.as_deref();
            let entry = binding.entry();
            if entry.file_uri(file).is_none() {
                return Err(error(
                    "This file is not listed in the verified skill manifest.",
                ));
            }
            current()?;
            let bytes = manager.read_skill_file(&binding, file).await.map_err(|_| {
                error("Could not verify the requested MCP skill file on this server.")
            })?;
            let text = std::str::from_utf8(&bytes)
                .ok()
                .filter(|_| bytes.len() <= MAX_RESOURCE_READ_BYTES)
                .ok_or_else(|| error("Only verified UTF-8 text up to 64 KiB can be displayed."))?;
            let text = text.replace("\r\n", "\n");
            if display::prose(&text) != text || text.contains(['\u{200b}', '\u{feff}']) {
                return Err(error(
                    "MCP skill file contains binary data or unsafe display characters.",
                ));
            }
            check(guard, &text)?;
            Report::File {
                server: name.into(),
                skill: entry.into(),
                file: file.unwrap_or("SKILL.md").into(),
                files: entry.files().map(str::to_owned).collect(),
                text,
            }
        } else {
            catalog(manager, &outcomes, &sources)?
        };
    if sources
        .iter()
        .any(|source| !manager.current_skill_source(source))
    {
        return Err(stale());
    }
    Ok(report)
}

pub(super) async fn command(args: McpSkillsArgs) -> Result<i32, CliError> {
    provider_roots::capture();
    validate(&args)?;
    let paths = mcp_add::global_paths()?;
    if !paths.data_dir.is_absolute() {
        return Err(error("The global data directory must be absolute."));
    }
    let servers = selected(&paths, args.server.as_deref())?;
    if servers.is_empty() {
        let output = Report::Catalog {
            servers: Vec::new(),
        }
        .render(args.json)?;
        return print_listing(|out| out.write_all(output.as_bytes()));
    }
    // Global inspection deliberately skips workspace configuration.
    let mut global = paths.clone();
    global.workspace_root = global.global_config_dir.clone();
    let guard = TextGuard::new(&global, &servers)
        .ok_or_else(|| error("Could not safely check MCP skill text for private values."))?;
    for value in args.uri.iter().chain(&args.file) {
        check(&guard, value)?;
    }
    let manager = McpManager::new().with_oauth_store(OAuthTokenStore::new(
        paths.data_dir.join(MCP_OAUTH_FILE_NAME),
    ));
    let result = inspect(&manager, &args, &servers, &paths, &guard).await;
    manager.shutdown().await;
    let report = result?;
    if selected(&paths, args.server.as_deref())? != servers {
        return Err(stale());
    }
    let output = report.render(args.json)?;
    check(&guard, &output)?;
    print_listing(|out| out.write_all(output.as_bytes()))
}
