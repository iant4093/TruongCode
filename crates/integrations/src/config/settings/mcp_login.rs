//! Offline sign-in routing for multiple environments of one MCP integration.
//! Answers select an exact existing registration. Nothing here performs
//! discovery or augments an authorization request.

use super::{load_layer, merge_layers, ConfigPaths, McpServerConfig, PermissionScope};
use crate::{config::fs_util::definition::read_trust_file, mcp::safe_form_label};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

mod field;
pub use field::McpLoginField;

/// Private data, including option values, must not appear in diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum McpLoginError {
    #[error("Check the named MCP login group and its registrations in global config.toml.")]
    Configuration,
    #[error("Supply each declared field once with --answer FIELD=VALUE.")]
    Arguments,
    #[error("This field is inactive for the selected options.")]
    Inactive,
    #[error("This field requires a nonempty answer.")]
    Required,
    #[error("Expected a JSON value for this field.")]
    Json,
    #[error("Expected selections as a JSON array of distinct names.")]
    Selections,
    #[error("Choose only available options for this field.")]
    Choice,
    #[error("Check the answer type, length or numeric range.")]
    Invalid,
    #[error("Use an interactive terminal or supply every visible MCP login field with --answer.")]
    Terminal,
    #[error("Cancelled.")]
    Cancelled,
    #[error("These answers do not identify a unique configured MCP server.")]
    Route,
}

use McpLoginError as Error;
type Answers = BTreeMap<String, Value>;
const LIMIT: u64 = 1024 * 1024;

#[derive(PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    server: String,
    answers: Answers,
}

#[derive(PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    fields: Vec<McpLoginField>,
    routes: Vec<Route>,
}

type Servers = Arc<BTreeMap<String, McpServerConfig>>;

/// A snapshot of a trusted global login form and the corresponding server
/// registry. Never derive a URL, authorization parameter or scope from input.
#[derive(PartialEq)]
pub struct McpLogin {
    group: Group,
    servers: Servers,
}

fn identifier(value: &str) -> bool {
    value.len() <= 64
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && safe_form_label(value, 64)
}

impl McpLogin {
    /// Load only the global file, using the same bounded, non-following
    /// read for the field definitions and all registration checks.
    pub fn load(paths: &ConfigPaths, name: &str) -> Result<Self, Error> {
        if !identifier(name) {
            return Err(Error::Configuration);
        }
        let (mut forms, servers) = Self::registrations(paths)?;
        Self::checked(forms.remove(name).ok_or(Error::Configuration)?, servers)
    }

    /// One bounded global snapshot for the local sign-in picker. A broken
    /// entry stays unavailable without suppressing unrelated connections.
    /// All forms share the same server settings, including inactive ones.
    pub fn choices(paths: &ConfigPaths) -> Result<BTreeMap<String, Self>, Error> {
        let (forms, servers) = Self::registrations(paths)?;
        Ok(forms
            .into_iter()
            .filter_map(|(name, form)| {
                if !identifier(&name) {
                    return None;
                }
                let group = Self::checked(form, Arc::clone(&servers)).ok()?;
                Some((name, group))
            })
            .collect())
    }

    fn registrations(paths: &ConfigPaths) -> Result<(toml::Table, Servers), Error> {
        let path = &paths.global_config;
        let (_, text) = read_trust_file(path, LIMIT).map_err(|_| Error::Configuration)?;
        let mut raw: toml::Table = toml::from_str(&text).map_err(|_| Error::Configuration)?;
        let forms = raw
            .get_mut("mcp")
            .and_then(|mcp| mcp.get_mut("logins"))
            .and_then(toml::Value::as_table_mut)
            .map(std::mem::take)
            .unwrap_or_default();
        drop(raw);
        let global = load_layer(path, PermissionScope::Global, Some(text))
            .map_err(|_| Error::Configuration)?;
        let empty = load_layer(&paths.project_config, PermissionScope::Project, None)
            .map_err(|_| Error::Configuration)?;
        let servers = merge_layers(global, empty, path)
            .map_err(|_| Error::Configuration)?
            .mcp_servers;
        Ok((forms, Arc::new(servers)))
    }

    fn checked(form: toml::Value, servers: Servers) -> Result<Self, Error> {
        let mut group: Group = form.try_into().map_err(|_| Error::Configuration)?;
        if !(1..=12).contains(&group.fields.len()) || !(1..=32).contains(&group.routes.len()) {
            return Err(Error::Configuration);
        }
        for i in 0..group.fields.len() {
            let (previous, current) = group.fields.split_at_mut(i);
            current[0].validate(previous)?;
        }
        for i in 0..group.routes.len() {
            let (prior, current) = group.routes.split_at_mut(i);
            let route = &mut current[0];
            if !identifier(&route.server)
                || !servers.get(&route.server).is_some_and(|s| {
                    s.enabled
                        && s.oauth_enabled()
                        && s.url.as_ref().is_some_and(|u| !u.trim().is_empty())
                })
            {
                return Err(Error::Configuration);
            }
            // Validate configuration and input with the same constraints.
            // Missing optional fields differ from explicit empty selections.
            let mut remainder = std::mem::take(&mut route.answers);
            for field in &group.fields {
                if !field.active(&route.answers) {
                    continue;
                }
                let value = field
                    .checked(remainder.remove(&field.key))
                    .map_err(|_| Error::Configuration)?;
                if let Some(value) = value {
                    route.answers.insert(field.key.clone(), value);
                }
            }
            if !remainder.is_empty() || prior.iter().any(|r| r.answers == route.answers) {
                return Err(Error::Configuration);
            }
        }
        Ok(Self { group, servers })
    }

    /// Read-only snapshot used for checking public labels against all local
    /// account settings, including inactive registrations.
    pub fn servers(&self) -> &BTreeMap<String, McpServerConfig> {
        &self.servers
    }

    /// Resolve supplied fields in declaration order. Ask only when the field
    /// is visible and active. The callback may decline before any connection.
    pub fn select(
        &self,
        supplied: &[String],
        mut ask: impl FnMut(&McpLoginField) -> Result<Option<String>, Error>,
    ) -> Result<&McpServerConfig, Error> {
        let fields = &self.group.fields;
        if supplied.len() > fields.len() {
            return Err(Error::Arguments);
        }
        let mut inputs = BTreeMap::new();
        for argument in supplied {
            let (key, value) = argument.split_once('=').ok_or(Error::Arguments)?;
            if value.len() > field::MAX_INPUT
                || !fields.iter().any(|f| f.key == key)
                || inputs.insert(key, value).is_some()
            {
                return Err(Error::Arguments);
            }
        }
        let mut answers = Answers::new();
        for field in fields {
            let input = inputs.remove(field.key.as_str());
            if !field.active(&answers) {
                if input.is_some() {
                    return Err(Error::Inactive);
                }
                continue;
            }
            let answer = if let Some(raw) = input {
                field.parse(raw)?
            } else if field.hidden {
                field.default.clone()
            } else {
                match ask(field)? {
                    Some(raw) => field.parse(&raw)?,
                    None => field.default.clone(),
                }
            };
            if let Some(value) = field.checked(answer)? {
                answers.insert(field.key.clone(), value);
            }
        }
        let route = self
            .group
            .routes
            .iter()
            .find(|route| route.answers == answers)
            .ok_or(Error::Route)?;
        self.servers.get(&route.server).ok_or(Error::Configuration)
    }
}
