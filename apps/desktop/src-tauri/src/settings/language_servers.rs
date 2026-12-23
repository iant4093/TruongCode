//! The only editable value is a boolean at lsp.tool in the global document.
use crate::dto::SettingsOverview;
use opencode_tui::runtime::Runtime;
use toml_edit::{DocumentMut, InlineTable, Value};

pub(crate) const CHANGED: &str = "Language settings changed. Reload the workspace before saving.";
pub(crate) const FAILED: &str =
    "Could not save language navigation. Check the global config and try again.";
const LOCKED: &str = "This global language server configuration cannot be changed here.";

fn locked(table: &toml::Table) -> bool {
    match table.get("lsp") {
        None | Some(toml::Value::Boolean(true)) => false,
        Some(toml::Value::Table(t)) => t.get("tool").is_some_and(|v| !v.is_bool()),
        _ => true,
    }
}

pub(crate) fn attach(runtime: &Runtime, raw: &toml::Table, overview: &mut SettingsOverview) {
    let config = &runtime.loaded.config.lsp;
    let routes = config.server_routes();
    overview.lsp_navigation = Some(config.navigation_requested());
    overview.lsp_navigation_workspace = Some(runtime.workspace_key.clone());
    overview.lsp_navigation_blocked =
        Some(config.navigation_vetoed() || routes.iter().all(|r| r.disabled));
    overview.lsp_navigation_locked = Some(locked(raw));
    overview.language_servers = Some(routes);
}

/// Keep annotations, inline and dotted tables, and every other setting.
pub(crate) fn edit(source: &str, enabled: bool) -> Result<Option<String>, &'static str> {
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut expected = body.parse::<toml::Table>().map_err(|_| FAILED)?;
    if locked(&expected) {
        return Err(LOCKED);
    }
    let mut doc = body.parse::<DocumentMut>().map_err(|_| FAILED)?;
    if let Some(toml::Value::Table(table)) = expected.get("lsp") {
        if table.get("tool").and_then(toml::Value::as_bool) == Some(enabled) {
            return Ok(None);
        }
    } else {
        if expected.contains_key("lsp") {
            // Preserve the explicit enablement and the line's annotation.
            super::compaction::put(
                doc.as_table_mut(),
                &[],
                "lsp",
                Some(InlineTable::new().into()),
            )
            .map_err(|_| FAILED)?;
        }
        expected.insert("lsp".to_owned(), toml::Value::Table(toml::Table::new()));
    }
    expected
        .get_mut("lsp")
        .and_then(toml::Value::as_table_mut)
        .ok_or(FAILED)?
        .insert("tool".into(), toml::Value::Boolean(enabled));
    super::compaction::put(
        doc.as_table_mut(),
        &["lsp"],
        "tool",
        Some(Value::from(enabled)),
    )
    .map_err(|_| FAILED)?;
    let rendered = doc.to_string();
    if rendered.parse::<toml::Table>().map_err(|_| FAILED)? != expected {
        return Err(FAILED);
    }
    let prefix = &source[..source.len() - body.len()];
    Ok(Some(format!("{prefix}{rendered}")))
}
