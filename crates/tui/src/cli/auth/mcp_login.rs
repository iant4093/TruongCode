//! Connect a reviewed, global MCP sign-in group. Only the chosen existing
//! registration reaches the browser flow. No answer becomes a URL or header.

use super::{browse, catalog_for, interactive, unavailable, Environment, OAuthTokenStore};
use crate::cli::{masked::read_checked_input, mcp_add, mcp_auth, CliError, LoginArgs};
use opencode_integrations::config::{McpLogin, McpLoginError as Error, McpLoginField};
use opencode_integrations::mcp::StoredServerAuth;
use std::collections::BTreeMap;
use std::io;

mod checklist;
mod single;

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
    let choices = field.single_choices();
    if !choices.is_empty() && choices.iter().all(|s| public(s)) {
        return single::choose(field, choices);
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
    let result = read_checked_input(Some(&prompt), 2048, |value| {
        field
            .check_input((!value.is_empty()).then_some(value))
            .map_err(|reason| reason.to_string())
    });
    eprintln!();
    let value = result.map_err(|error| match error.kind() {
        io::ErrorKind::Interrupted => Error::Cancelled,
        io::ErrorKind::InvalidInput => Error::Invalid,
        _ => Error::Terminal,
    })?;
    Ok((!value.is_empty()).then_some(value))
}

pub(in crate::cli) async fn run(args: &LoginArgs) -> Result<i32, CliError> {
    let name = args
        .provider
        .as_deref()
        .ok_or_else(|| problem(Error::Arguments))?;
    connect(name, &args.answer, args.no_browser, None).await
}

type Accounts = BTreeMap<String, StoredServerAuth>;

pub(super) async fn from_picker(
    name: &str,
    group: &McpLogin,
    previous: Accounts,
    no_browser: bool,
) -> Result<i32, CliError> {
    connect(name, &[], no_browser, Some((group, previous))).await
}

async fn connect(
    name: &str,
    answers: &[String],
    no_browser: bool,
    reviewed: Option<(&McpLogin, Accounts)>,
) -> Result<i32, CliError> {
    let paths = mcp_add::global_paths()?;
    let group = McpLogin::load(&paths, name).map_err(problem)?;
    let store = OAuthTokenStore::for_paths(&paths)?;
    let mut saved = store.read_all_servers().map_err(|_| unavailable())?;
    if let Some((displayed, previous)) = reviewed {
        if displayed != &group || previous != saved {
            return Err(CliError::Message(
                "The MCP sign-in changed. Review it again.".into(),
            ));
        }
    }
    let server = {
        let catalog = catalog_for(&paths).map_err(|_| unavailable())?;
        let environment = Environment::capture(&catalog)?;
        let auth = paths.auth_store().load().map_err(|_| unavailable())?;
        let public = |text: &str| {
            environment.public(&auth, text) && !browse::private(text, group.servers(), &saved)
        };
        let server = group
            .select(answers, |field| ask(field, &public))
            .map_err(problem)?;
        if !mcp_auth::selectable(server) || !public(&server.name) {
            return Err(problem(Error::Configuration));
        }
        server
    };
    let previous = saved.remove(&server.name);
    drop(saved);
    mcp_auth::from_group(paths, store, (name, &group), server, previous, no_browser).await
}
