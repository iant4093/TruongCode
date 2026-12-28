//! Connect a reviewed, global MCP sign-in group. Only the chosen existing
//! registration reaches the browser flow. No answer becomes a URL or header.

use super::{browse, catalog_for, interactive, unavailable, Environment, OAuthTokenStore};
use crate::cli::{mcp_add, mcp_auth, read_masked_input, CliError, LoginArgs};
use opencode_integrations::config::{McpLogin, McpLoginError as Error, McpLoginField};
use std::io;

mod checklist;

fn problem(error: Error) -> CliError {
    CliError::Message(error.to_string())
}

fn ask(field: &McpLoginField, public: &impl Fn(&str) -> bool) -> Result<Option<String>, Error> {
    if !interactive() {
        return Err(Error::Terminal);
    }
    if !public(field.title())
        || !field.description().is_none_or(public)
        || !field.options().iter().all(|s| public(s))
    {
        return Err(Error::Configuration);
    }
    if field.has_checklist() {
        return checklist::choose(field);
    }
    let policy = if field.has_default() {
        "Enter uses the configured default"
    } else if field.required() {
        "Required"
    } else {
        "Enter skips this field"
    };
    let mut prompt = format!("MCP sign-in · {}\r\n", field.title());
    if let Some(description) = field.description() {
        prompt.push_str(description);
        prompt.push_str("\r\n");
    }
    if !field.options().is_empty() {
        prompt.push_str(&field.options().join(" · "));
        prompt.push_str("\r\n");
    }
    prompt.push_str(&format!(
        "{} · {policy} · Esc cancels\r\nLocal choice (hidden, never enter a key) ",
        field.hint()
    ));
    loop {
        let result = read_masked_input(Some(&prompt), 2048);
        eprintln!();
        let value = result.map_err(|error| match error.kind() {
            io::ErrorKind::Interrupted => Error::Cancelled,
            io::ErrorKind::InvalidInput => Error::Invalid,
            _ => Error::Terminal,
        })?;
        let input = (!value.is_empty()).then_some(value);
        match field.check_input(input.as_deref()) {
            Ok(()) => return Ok(input),
            Err(reason) => eprintln!("{reason}"),
        }
    }
}

pub(in crate::cli) async fn run(args: &LoginArgs) -> Result<i32, CliError> {
    let name = args
        .provider
        .as_deref()
        .ok_or_else(|| problem(Error::Arguments))?;
    let paths = mcp_add::global_paths()?;
    let group = McpLogin::load(&paths, name).map_err(problem)?;
    let store = OAuthTokenStore::for_paths(&paths)?;
    let mut saved = store.read_all_servers().map_err(|_| unavailable())?;
    let server = {
        let catalog = catalog_for(&paths).map_err(|_| unavailable())?;
        let environment = Environment::capture(&catalog)?;
        let auth = paths.auth_store().load().map_err(|_| unavailable())?;
        let public = |text: &str| {
            environment.public(&auth, text) && !browse::private(text, group.servers(), &saved)
        };
        let server = group
            .select(&args.answer, |field| ask(field, &public))
            .map_err(problem)?;
        if !mcp_auth::selectable(server) || !public(&server.name) {
            return Err(problem(Error::Configuration));
        }
        server
    };
    let previous = saved.remove(&server.name);
    drop(saved);
    mcp_auth::from_group(
        paths,
        store,
        (name, &group),
        server,
        previous,
        args.no_browser,
    )
    .await
}
