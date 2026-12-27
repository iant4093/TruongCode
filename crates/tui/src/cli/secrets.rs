//! `opencode-rs secrets list|set|remove` (T107): manage the write-only
//! env-secret store shared with the desktop Settings → Secrets page and the
//! TUI/CLI runtime.
//!
//! The store lives at `${XDG_DATA_HOME:-~/.local/share}/opencode-rs/secrets.json`
//! (`0600`, directory `0700`); see
//! [`opencode_integrations::env_secrets`]. Project scope is keyed by the
//! canonical workspace root (the current directory unless `--workspace` is
//! given), global scope applies to every workspace, and project entries
//! override global ones with the same name.
//!
//! **Values are write-only.** `set` reads the value from stdin: on a terminal
//! the input is hidden (raw mode, no echo); when piped, one trailing newline
//! (`\n` or `\r\n`) is stripped so `printf '%s\n' "$value" | opencode-rs
//! secrets set NAME` stores the exact value. The value is never echoed, never
//! written to logs, never printed and never listed. `list` prints only name,
//! scope and update time (as a table or `--json`). `remove` is idempotent: a
//! missing name prints a note and exits `0`.
//!
//! Secrets are injected into the next `bash` (foreground or background) spawn
//! in the workspace — and into `opencode-rs run`/TUI tool calls — without a
//! restart, and are redacted from shell output/logs/notices and tool results.
//! Injection does not reach MCP servers or other child processes; redaction is
//! best-effort and values shorter than 6 bytes are not redacted.

use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use opencode_integrations::config::ConfigPaths;
use opencode_integrations::env_secrets::{
    validate_env_secret_name, EnvSecretError, EnvSecretScope, EnvSecretStore,
    MAX_ENV_SECRET_NAME_LEN, MAX_ENV_SECRET_VALUE_BYTES,
};

use super::display::label;
use super::stats::layout::{cells, columns, wrap};
use crate::cli::{read_masked_input, CliError, ListArgs, SecretsArgs, SecretsCommand};
use crate::runtime;

/// One metadata row of `secrets list` (`--json` and the human table). Never
/// contains a value, length or hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretRow {
    /// Environment variable name.
    pub name: String,
    /// `global` or `project`.
    pub scope: String,
    /// Unix epoch milliseconds when the value was last set or rotated.
    pub updated_at: i64,
}

/// `secrets list --json` payload. Metadata only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretsListPayload {
    /// Path of the `0600` secrets store (reported for context only).
    pub store_path: String,
    /// Canonical workspace root the project scope is keyed by.
    pub workspace_path: String,
    /// Global-scope metadata, sorted by name.
    pub global: Vec<SecretRow>,
    /// Project-scope metadata for `workspace_path`, sorted by name.
    pub project: Vec<SecretRow>,
}

/// `opencode-rs secrets <set|list|remove>`.
pub async fn secrets_command(args: SecretsArgs) -> Result<i32, CliError> {
    match args.command {
        SecretsCommand::Set {
            name,
            global,
            workspace,
        } => set_command(&name, global, workspace.as_deref()),
        SecretsCommand::List(list) => list_command(list),
        SecretsCommand::Remove {
            name,
            global,
            workspace,
        } => remove_command(&name, global, workspace.as_deref()),
    }
}

/// Resolve the workspace root (canonical) and the environment-derived config
/// paths for it. `--workspace` overrides the current directory.
fn resolve(workspace: Option<&Path>) -> Result<(PathBuf, ConfigPaths), CliError> {
    let workspace_root = match workspace {
        Some(path) => runtime::canonicalize_workspace(path)?,
        None => runtime::current_workspace_root()?,
    };
    let paths = runtime::config_paths(&workspace_root)?;
    Ok((workspace_root, paths))
}

fn scope_for(global: bool) -> EnvSecretScope {
    if global {
        EnvSecretScope::Global
    } else {
        EnvSecretScope::Project
    }
}

// Rejected names may themselves contain private input. A corrupt store can
// also report a nested validation failure for a different secret.
fn store_error(error: EnvSecretError) -> CliError {
    CliError::Message(match error {
        EnvSecretError::InvalidName { .. } => format!(
            "invalid secret name. Use 1-{MAX_ENV_SECRET_NAME_LEN} uppercase letters, digits or underscores, starting with a letter."
        ),
        EnvSecretError::ReservedName { .. } =>
            "That secret name is reserved. Choose a dedicated variable name.".into(),
        EnvSecretError::InvalidValue { reason, .. } => reason,
        EnvSecretError::Corrupt { .. } =>
            "The env secret store is unreadable or corrupt. It was not modified.".into(),
        other => other.to_string(),
    })
}

/// `opencode-rs secrets list [--json]` — metadata only, never values.
fn list_command(args: ListArgs) -> Result<i32, CliError> {
    let (workspace_root, paths) = resolve(None)?;
    let store = EnvSecretStore::from_paths(&paths);
    let rows = store.list(&workspace_root).map_err(store_error)?;
    let mut global = Vec::new();
    let mut project = Vec::new();
    for row in rows {
        let entry = SecretRow {
            name: row.name,
            scope: row.scope.as_str().to_owned(),
            updated_at: row.updated_at,
        };
        if row.scope == EnvSecretScope::Global {
            global.push(entry);
        } else {
            project.push(entry);
        }
    }
    let payload = SecretsListPayload {
        store_path: normalized_path(store.path()),
        workspace_path: normalized_path(&workspace_root),
        global,
        project,
    };
    if args.json {
        return super::print_json_listing(&payload);
    }
    let width = columns().unwrap_or(usize::MAX);
    super::print_listing(|out| {
        wrap(
            out,
            width,
            "",
            "Env secrets (write-only; values are never listed)",
        )?;
        wrap(
            out,
            width,
            "",
            &format!("Store: {}", label(&payload.store_path)),
        )?;
        wrap(
            out,
            width,
            "",
            &format!("Workspace: {}", label(&payload.workspace_path)),
        )?;
        if payload.global.is_empty() && payload.project.is_empty() {
            return wrap(
                out,
                width,
                "",
                "No env secrets are configured for this workspace or globally.",
            );
        }
        for row in payload.global.iter().chain(payload.project.iter()) {
            let scope = if row.scope == "global" {
                "GLOBAL"
            } else {
                "PROJECT"
            };
            let name = label(&row.name);
            let updated = format!("updated {}", format_utc(row.updated_at));
            let full = format!("{scope:<7} {name:<36} {updated}");
            if cells(&full) <= width {
                writeln!(out, "{full}")?;
            } else {
                wrap(out, width, "", &format!("{scope} {name}"))?;
                wrap(out, width, if width >= 20 { "  " } else { "" }, &updated)?;
            }
        }
        Ok(())
    })
}

// Wrap only the human receipt. Preserve the original line endings for pipes
// and the committed-change diagnostic even if rendering or writing fails.
fn receipt(text: String, failed: &'static str) -> Result<i32, CliError> {
    let Some(width) = columns() else {
        return super::write_mutation_receipt(io::stdout().lock(), text, failed);
    };
    let mut bytes = Vec::new();
    for line in text.lines() {
        wrap(&mut bytes, width, "", line).map_err(|_| CliError::Message(failed.into()))?;
    }
    let output = String::from_utf8_lossy(&bytes);
    super::write_mutation_receipt(io::stdout().lock(), output.trim_end_matches('\n'), failed)
}

/// `opencode-rs secrets set <name>` — store or rotate one secret.
fn set_command(name: &str, global: bool, workspace: Option<&Path>) -> Result<i32, CliError> {
    // Validate the name before prompting for a value.
    validate_env_secret_name(name).map_err(store_error)?;
    let (workspace_root, paths) = resolve(workspace)?;
    let scope = scope_for(global);
    let store = EnvSecretStore::from_paths(&paths);
    let value = read_secret_value(name, scope)?;
    let meta = store
        .set(&workspace_root, name, &value, scope)
        .map_err(store_error)?;
    // Never print the value: only the name, scope, store path and update time.
    receipt(
        format!(
            "Saved {scope} secret `{name}` (updated {}) to {}\n\
             Shell commands in `{}` receive it on their next spawn; the value is write-only and was not printed.",
            format_utc(meta.updated_at),
            label(&store.path().to_string_lossy()),
            label(&workspace_root.to_string_lossy())
        ),
        "The secret was saved but printing failed. Check secrets list before retrying.",
    )
}

/// Read the write-only value: hidden prompt on a terminal, exact piped bytes
/// minus one trailing newline otherwise. Never echoes or prints the value.
fn read_secret_value(name: &str, scope: EnvSecretScope) -> Result<String, CliError> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        let prompt = format!("Value for {name} ({scope} scope, input hidden): ");
        let value =
            read_masked_input(Some(&prompt), MAX_ENV_SECRET_VALUE_BYTES).map_err(|error| {
                CliError::Message(format!("could not read the secret value: {error}"))
            })?;
        eprintln!();
        return Ok(value);
    }
    // Allow CRLF at the exact limit, then one extra byte to distinguish
    // oversized input without waiting for a still-open pipe to close.
    let mut bytes = Vec::new();
    stdin
        .lock()
        .take((MAX_ENV_SECRET_VALUE_BYTES + 3) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            CliError::Message(format!(
                "could not read the secret value from stdin: {error}"
            ))
        })?;
    // Strip exactly one trailing line ending so `printf '%s\n' "$secret" | ...`
    // stores the secret itself; all other whitespace is preserved exactly.
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }
    if bytes.len() > MAX_ENV_SECRET_VALUE_BYTES {
        return Err(CliError::Message(
            "Secret value is too large (max 16 KiB).".into(),
        ));
    }
    String::from_utf8(bytes)
        .map_err(|_| CliError::Message("Secret value must be valid UTF-8.".into()))
}

/// `opencode-rs secrets remove <name>` — remove one secret (idempotent).
fn remove_command(name: &str, global: bool, workspace: Option<&Path>) -> Result<i32, CliError> {
    let (workspace_root, paths) = resolve(workspace)?;
    let scope = scope_for(global);
    let store = EnvSecretStore::from_paths(&paths);
    let removed = store
        .remove(&workspace_root, name, scope)
        .map_err(store_error)?;
    if !removed {
        let width = columns().unwrap_or(usize::MAX);
        return super::print_listing(|out| {
            wrap(
                out,
                width,
                "",
                &format!("No {scope} secret named `{name}` is stored (nothing to remove)."),
            )
        });
    }
    receipt(
        format!(
            "Removed {scope} secret `{name}` from {}",
            label(&store.path().to_string_lossy())
        ),
        "The secret was removed but printing failed. Check secrets list before retrying.",
    )
}

/// Normalized (`/`-separated) path string for the JSON payload.
fn normalized_path(path: &Path) -> String {
    opencode_core::normalize_path(path)
}

/// `YYYY-MM-DD HH:MM UTC` for an epoch-millisecond timestamp (human tables).
fn format_utc(updated_at: i64) -> String {
    let seconds = updated_at.div_euclid(1_000);
    let days = seconds.div_euclid(86_400);
    let within_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        within_day / 3_600,
        (within_day % 3_600) / 60
    )
}

/// Convert days since the Unix epoch into a proleptic Gregorian `(year, month,
/// day)` (Howard Hinnant's `civil_from_days` algorithm; no chrono dependency).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_epoch_milliseconds_as_utc() {
        assert_eq!(format_utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_utc(1_000), "1970-01-01 00:00 UTC");
        assert_eq!(format_utc(86_400_000), "1970-01-02 00:00 UTC");
        // 2026-12-16T06:49:42Z (the T107 implementation day).
        assert_eq!(format_utc(1_797_403_782_000), "2026-12-16 06:49 UTC");
        // Leap day.
        assert_eq!(format_utc(1_709_164_800_000), "2024-02-29 00:00 UTC");
    }

    #[test]
    fn civil_from_days_matches_known_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(1), (1970, 1, 2));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days(19_783), (2024, 3, 1));
        assert_eq!(civil_from_days(20_803), (2026, 12, 16));
    }
}
