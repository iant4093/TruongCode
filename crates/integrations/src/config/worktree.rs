//! T48: project-level worktree startup script (`[worktree] startup`).
//!
//! OpenCode lets a project define a one-shot command that runs after a new
//! worktree is created (`dialog.project.edit.worktree.startup`). TruongCode
//! stores the same setting **per project** in the repository's `opencode.toml`:
//!
//! ```toml
//! [worktree]
//! startup = "npm install"
//! ```
//!
//! The file lives in the primary checkout (the base repository), so a linked
//! worktree's own committed/uncommitted `opencode.toml` can never change the
//! startup script used when creating more worktrees. `[worktree] startup` is
//! project-scoped only: the global `config.toml` is ignored for worktrees.
//!
//! Parsing is deliberately **tolerant**: a missing `[worktree]` table, a
//! non-table `worktree` value, a non-string `startup`, a blank script or an
//! invalid script (too long / control characters) never fail config loading —
//! they simply yield no startup script. Unknown keys in `[worktree]` and every
//! other section are untouched by [`apply_worktree_startup`].
//!
//! The script itself is user-authored shell text: newlines, tabs and carriage
//! returns are allowed so multi-command scripts work; NUL and other control
//! characters are rejected. An empty (or whitespace-only) script clears the
//! setting.

use std::fmt;

/// Largest accepted startup script length, in Unicode scalar values.
pub const WORKTREE_STARTUP_MAX_CHARS: usize = 2000;

/// Effective project-level worktree preferences loaded from `opencode.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeConfig {
    /// The validated startup script; `None` when missing, blank or invalid.
    pub startup: Option<String>,
}

impl WorktreeConfig {
    /// The effective one-shot startup script, when one is configured.
    pub fn startup_script(&self) -> Option<&str> {
        self.startup.as_deref()
    }
}

/// Why a startup script cannot be stored or run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeStartupError {
    /// Longer than [`WORKTREE_STARTUP_MAX_CHARS`] characters.
    TooLong,
    /// Contains a control character other than `\n`, `\r` or `\t`.
    ControlCharacter,
}

impl fmt::Display for WorktreeStartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => write!(
                f,
                "Startup scripts must be {WORKTREE_STARTUP_MAX_CHARS} characters or fewer."
            ),
            Self::ControlCharacter => f.write_str(
                "Startup scripts cannot contain control characters other than newlines and tabs.",
            ),
        }
    }
}

impl std::error::Error for WorktreeStartupError {}

/// Structural conflict while editing `[worktree]` in a parsed project config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeConfigError {
    /// The script itself is invalid (see [`WorktreeStartupError`]).
    Startup(WorktreeStartupError),
    /// `worktree = <non-table>` already exists; refuse to clobber it.
    WorktreeNotTable,
}

impl fmt::Display for WorktreeConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Startup(error) => error.fmt(f),
            Self::WorktreeNotTable => f.write_str(
                "`worktree` in the project config is not a table; fix or remove it before editing the startup script.",
            ),
        }
    }
}

impl std::error::Error for WorktreeConfigError {}

/// Validate a user-authored startup script (length and control characters).
///
/// An empty or whitespace-only script is valid and means "no startup script".
/// `\n`, `\r` and `\t` are allowed so multi-line scripts and CRLF files work;
/// every other control character (including NUL) is rejected.
pub fn validate_worktree_startup(script: &str) -> Result<(), WorktreeStartupError> {
    if script.chars().count() > WORKTREE_STARTUP_MAX_CHARS {
        return Err(WorktreeStartupError::TooLong);
    }
    if script
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(WorktreeStartupError::ControlCharacter);
    }
    Ok(())
}

/// Tolerant raw extraction of `[worktree] startup` from a parsed `opencode.toml`
/// table: `None` when missing, non-table, non-string or blank. The value is
/// returned exactly as stored (no length/control validation) so the Settings
/// editor can show an invalid hand-edited script and let the user fix it.
pub fn raw_worktree_startup(table: &toml::Table) -> Option<String> {
    raw_worktree_startup_from_worktree_table(table.get("worktree")?.as_table()?)
}

/// Tolerant effective worktree config used by the config loader and by worktree
/// creation: an invalid script is ignored (treated as not configured) instead
/// of failing the whole config load or blocking a worktree.
pub fn worktree_config_from_table(table: &toml::Table) -> WorktreeConfig {
    match table.get("worktree") {
        Some(value) => worktree_config_from_value(value),
        None => WorktreeConfig::default(),
    }
}

/// Tolerant effective worktree config from the raw `worktree` value captured
/// while deserializing a config layer (a non-table value yields the default).
pub fn worktree_config_from_value(value: &toml::Value) -> WorktreeConfig {
    let startup = value
        .as_table()
        .and_then(raw_worktree_startup_from_worktree_table)
        .filter(|script| validate_worktree_startup(script).is_ok());
    WorktreeConfig { startup }
}

/// Raw `startup` string from a parsed `[worktree]` table (the value of the
/// `worktree` key, not the whole document). `None` when non-string or blank.
fn raw_worktree_startup_from_worktree_table(worktree: &toml::Table) -> Option<String> {
    let startup = worktree.get("startup")?.as_str()?;
    if startup.trim().is_empty() {
        return None;
    }
    Some(startup.to_owned())
}

/// Apply a startup script to a parsed `opencode.toml` table in place.
///
/// * Blank/whitespace-only `script` clears the setting: `startup` is removed
///   from `[worktree]` and an empty `[worktree]` table is dropped. Other keys
///   in `[worktree]` (if any) are preserved.
/// * Otherwise `[worktree] startup` is set to the script exactly as given.
///
/// Every unrelated key/table in `opencode.toml` is preserved. An existing
/// non-table `worktree` value is a [`WorktreeConfigError::WorktreeNotTable`]
/// error rather than being silently overwritten.
pub fn apply_worktree_startup(
    table: &mut toml::Table,
    script: &str,
) -> Result<(), WorktreeConfigError> {
    validate_worktree_startup(script).map_err(WorktreeConfigError::Startup)?;
    if let Some(existing) = table.get("worktree") {
        if !existing.is_table() {
            return Err(WorktreeConfigError::WorktreeNotTable);
        }
    }
    if script.trim().is_empty() {
        let remove_table = match table
            .get_mut("worktree")
            .and_then(toml::Value::as_table_mut)
        {
            Some(worktree) => {
                worktree.remove("startup");
                worktree.is_empty()
            }
            None => false,
        };
        if remove_table {
            table.remove("worktree");
        }
        return Ok(());
    }
    let Some(worktree) = table
        .get_mut("worktree")
        .and_then(toml::Value::as_table_mut)
    else {
        table.insert(
            "worktree".to_owned(),
            toml::Value::Table(toml::Table::new()),
        );
        let Some(inserted) = table
            .get_mut("worktree")
            .and_then(toml::Value::as_table_mut)
        else {
            return Err(WorktreeConfigError::WorktreeNotTable);
        };
        inserted.insert("startup".to_owned(), toml::Value::String(script.to_owned()));
        return Ok(());
    };
    worktree.insert("startup".to_owned(), toml::Value::String(script.to_owned()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(source: &str) -> toml::Table {
        source.parse::<toml::Table>().expect("valid test toml")
    }

    #[test]
    fn validation_allows_multiline_scripts_and_rejects_long_or_control_text() {
        assert_eq!(validate_worktree_startup(""), Ok(()));
        assert_eq!(validate_worktree_startup("   \n\t "), Ok(()));
        assert_eq!(validate_worktree_startup("npm install"), Ok(()));
        assert_eq!(
            validate_worktree_startup("npm ci\r\nnpm run build\n\techo ok"),
            Ok(())
        );
        let longest = "x".repeat(WORKTREE_STARTUP_MAX_CHARS);
        assert_eq!(validate_worktree_startup(&longest), Ok(()));
        let too_long = "x".repeat(WORKTREE_STARTUP_MAX_CHARS + 1);
        assert_eq!(
            validate_worktree_startup(&too_long),
            Err(WorktreeStartupError::TooLong)
        );
        assert_eq!(
            WorktreeStartupError::TooLong.to_string(),
            "Startup scripts must be 2000 characters or fewer."
        );
        for bad in ["echo\0hi", "echo\u{0007}hi", "echo\u{001b}[31m"] {
            assert_eq!(
                validate_worktree_startup(bad),
                Err(WorktreeStartupError::ControlCharacter),
                "{bad:?}"
            );
        }
        assert!(WorktreeStartupError::ControlCharacter
            .to_string()
            .contains("control characters"));
        // The limit counts characters (scalar values), not UTF-8 bytes.
        let unicode = "é".repeat(WORKTREE_STARTUP_MAX_CHARS);
        assert_eq!(validate_worktree_startup(&unicode), Ok(()));
    }

    #[test]
    fn tolerant_extraction_ignores_missing_wrong_shapes_and_blank_values() {
        assert_eq!(raw_worktree_startup(&table("")), None);
        assert_eq!(raw_worktree_startup(&table("[worktree]")), None);
        assert_eq!(raw_worktree_startup(&table("worktree = \"nope\"")), None);
        assert_eq!(
            raw_worktree_startup(&table("[worktree]\nstartup = 42")),
            None
        );
        assert_eq!(
            raw_worktree_startup(&table("[worktree]\nstartup = \"  \\n \"")),
            None
        );
        assert_eq!(
            raw_worktree_startup(&table("[worktree]\nstartup = \"npm install\"\nother = 1")),
            Some("npm install".to_owned())
        );
        // Unknown keys and unrelated tables never break extraction.
        assert_eq!(
            raw_worktree_startup(&table(
                "default_model = \"m\"\n[worktree]\nstartup = \"pnpm i\"\n[other]\nx = 1"
            )),
            Some("pnpm i".to_owned())
        );
    }

    #[test]
    fn effective_config_filters_invalid_scripts_without_failing_the_loader() {
        let valid = table("[worktree]\nstartup = \"npm install\"");
        assert_eq!(
            worktree_config_from_table(&valid).startup_script(),
            Some("npm install")
        );
        let too_long = table(&format!("[worktree]\nstartup = \"{}\"", "x".repeat(2001)));
        assert_eq!(
            worktree_config_from_table(&too_long),
            WorktreeConfig::default()
        );
        let control = table("[worktree]\nstartup = \"echo\\u0000x\"");
        assert_eq!(
            worktree_config_from_table(&control),
            WorktreeConfig::default()
        );
        let broken = table("[worktree]\nstartup = [1, 2]");
        assert_eq!(
            worktree_config_from_table(&broken),
            WorktreeConfig::default()
        );
        assert_eq!(
            worktree_config_from_table(&table("worktree = 7")),
            WorktreeConfig::default()
        );
    }

    #[test]
    fn apply_sets_preserves_unknown_keys_and_trims_nothing() {
        let mut parsed = table(
            "default_model = \"m\"\n[permissions]\nread = \"allow\"\n[worktree]\n# keep me\nstartup = \"old\"\ncustom = \"kept\"\n[agents.build]\nmodel = \"m\"\n",
        );
        apply_worktree_startup(&mut parsed, "npm ci\nnpm run build").expect("apply startup");
        assert_eq!(
            raw_worktree_startup(&parsed).as_deref(),
            Some("npm ci\nnpm run build")
        );
        assert_eq!(
            parsed
                .get("worktree")
                .and_then(toml::Value::as_table)
                .and_then(|worktree| worktree.get("custom"))
                .and_then(toml::Value::as_str),
            Some("kept")
        );
        let serialized = toml::to_string_pretty(&parsed).expect("serialize");
        let reparsed = table(&serialized);
        assert_eq!(
            reparsed.get("default_model").and_then(toml::Value::as_str),
            Some("m")
        );
        assert_eq!(
            reparsed
                .get("permissions")
                .and_then(toml::Value::as_table)
                .and_then(|permissions| permissions.get("read"))
                .and_then(toml::Value::as_str),
            Some("allow")
        );
        assert_eq!(
            reparsed
                .get("agents")
                .and_then(toml::Value::as_table)
                .and_then(|agents| agents.get("build"))
                .and_then(toml::Value::as_table)
                .and_then(|build| build.get("model"))
                .and_then(toml::Value::as_str),
            Some("m")
        );
        // Exact text is stored (outer whitespace included) and runs trimmed.
        apply_worktree_startup(&mut parsed, "  npm test\n").expect("apply padded");
        assert_eq!(
            raw_worktree_startup(&parsed).as_deref(),
            Some("  npm test\n")
        );
    }

    #[test]
    fn apply_creates_a_missing_table_and_clears_without_touching_others() {
        let mut parsed = table("default_model = \"m\"\n");
        apply_worktree_startup(&mut parsed, "npm install").expect("create table");
        assert_eq!(
            raw_worktree_startup(&parsed).as_deref(),
            Some("npm install")
        );
        assert_eq!(
            parsed.get("default_model").and_then(toml::Value::as_str),
            Some("m")
        );
        apply_worktree_startup(&mut parsed, "  \n ").expect("clear");
        assert_eq!(raw_worktree_startup(&parsed), None);
        assert!(parsed.get("worktree").is_none());
        assert_eq!(
            parsed.get("default_model").and_then(toml::Value::as_str),
            Some("m")
        );

        // Clearing keeps sibling keys in [worktree].
        let mut with_sibling = table("[worktree]\nstartup = \"x\"\nkeep = true\n");
        apply_worktree_startup(&mut with_sibling, "").expect("clear keeps sibling");
        assert_eq!(raw_worktree_startup(&with_sibling), None);
        assert_eq!(
            with_sibling
                .get("worktree")
                .and_then(toml::Value::as_table)
                .and_then(|worktree| worktree.get("keep"))
                .and_then(toml::Value::as_bool),
            Some(true)
        );
    }

    #[test]
    fn apply_rejects_invalid_scripts_and_non_table_worktree_without_mutating() {
        let mut parsed = table("default_model = \"m\"\n");
        let before = parsed.clone();
        assert_eq!(
            apply_worktree_startup(&mut parsed, &"x".repeat(2001)),
            Err(WorktreeConfigError::Startup(WorktreeStartupError::TooLong))
        );
        assert_eq!(
            apply_worktree_startup(&mut parsed, "echo\0bad"),
            Err(WorktreeConfigError::Startup(
                WorktreeStartupError::ControlCharacter
            ))
        );
        assert_eq!(parsed, before);

        let mut conflict = table("worktree = \"not a table\"\nother = 1\n");
        let snapshot = conflict.clone();
        assert_eq!(
            apply_worktree_startup(&mut conflict, "npm install"),
            Err(WorktreeConfigError::WorktreeNotTable)
        );
        assert_eq!(
            apply_worktree_startup(&mut conflict, ""),
            Err(WorktreeConfigError::WorktreeNotTable)
        );
        assert_eq!(conflict, snapshot);
        assert!(WorktreeConfigError::WorktreeNotTable
            .to_string()
            .contains("not a table"));
    }
}
