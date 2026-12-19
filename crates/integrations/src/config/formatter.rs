//! Opt-in formatting after a successful edit. Only the trusted global
//! configuration can name a process. A project can disable formatting.
//!
//! `formatter = true` enables the built-in programs if installed. A table
//! selects specific formatters instead. A custom entry can contain for example
//! `extensions = [".rs"]` and `command = ["rustfmt", "--edition", "2021", "$FILE"]`.
//! The placeholder is an isolated copy. Commands without it are stdin filters.

use std::{collections::BTreeMap, fmt, path::Path};

use serde::Deserialize;
use toml::Value;

use super::ConfigError;

#[derive(Clone, PartialEq, Eq)]
pub struct FormatterSetting {
    pub name: String,
    pub extensions: Vec<String>,
    pub command: Vec<String>,
    pub environment: BTreeMap<String, String>,
    pub timeout_ms: u64,
}

impl fmt::Debug for FormatterSetting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FormatterSetting")
            .field("name", &self.name)
            .field("extensions", &self.extensions)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Entry {
    disabled: bool,
    extensions: Option<Vec<String>>,
    command: Option<Vec<String>>,
    environment: BTreeMap<String, String>,
    timeout_ms: Option<u64>,
}

struct Builtin {
    name: &'static str,
    extensions: &'static [&'static str],
    command: &'static [&'static str],
}

// No package installation, workspace executable lookup or project scripts.
// Programs see a private draft and cannot pick up the repository's config
// from an ancestor of the actual source file.
const BUILTINS: &[Builtin] = &[
    Builtin {
        name: "rustfmt",
        extensions: &["rs"],
        command: &["rustfmt", "--edition", "2021", "$FILE"],
    },
    Builtin {
        name: "gofmt",
        extensions: &["go"],
        command: &["gofmt", "-w", "$FILE"],
    },
    Builtin {
        name: "ruff",
        extensions: &["py", "pyi"],
        command: &["ruff", "format", "--isolated", "$FILE"],
    },
    Builtin {
        name: "black",
        extensions: &["py", "pyi"],
        command: &["black", "-q", "$FILE"],
    },
    Builtin {
        name: "clang-format",
        extensions: &["c", "cc", "cpp", "cxx", "h", "hpp", "m", "mm", "java"],
        command: &["clang-format", "-i", "$FILE"],
    },
    Builtin {
        name: "prettier",
        extensions: &[
            "js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "html", "htm", "css", "scss",
            "less", "vue", "svelte", "json", "jsonc", "yaml", "yml", "md", "mdx", "graphql", "gql",
        ],
        command: &[
            "prettier",
            "--no-config",
            "--no-editorconfig",
            "--write",
            "$FILE",
        ],
    },
    Builtin {
        name: "biome",
        extensions: &[
            "js", "jsx", "ts", "tsx", "mjs", "cjs", "json", "jsonc", "css",
        ],
        command: &["biome", "format", "--write", "$FILE"],
    },
    Builtin {
        name: "shfmt",
        extensions: &["sh", "bash"],
        command: &["shfmt", "-w", "$FILE"],
    },
    Builtin {
        name: "stylua",
        extensions: &["lua", "luau"],
        command: &["stylua", "$FILE"],
    },
    Builtin {
        name: "zig",
        extensions: &["zig", "zon"],
        command: &["zig", "fmt", "$FILE"],
    },
];

fn setting(name: &str, raw: Entry, path: &Path) -> Result<FormatterSetting, ConfigError> {
    let invalid = |message: &str| ConfigError::Invalid {
        path: path.to_path_buf(),
        message: format!("[formatter.{name}] {message}"),
    };
    let default = BUILTINS.iter().find(|item| item.name == name);
    let strings = |values: &[&str]| values.iter().copied().map(str::to_owned).collect();
    let command = raw
        .command
        .or_else(|| default.map(|item| strings(item.command)))
        .unwrap_or_default();
    if command
        .first()
        .is_none_or(|s| s.trim().is_empty() || s.contains("$FILE"))
        || command.iter().any(|s| s.chars().any(char::is_control))
    {
        return Err(invalid(
            "expected a non-empty command array without control characters",
        ));
    }
    let mut extensions = raw
        .extensions
        .or_else(|| default.map(|item| strings(item.extensions)))
        .unwrap_or_default();
    if extensions.is_empty() {
        return Err(invalid("provide at least one extension"));
    }
    for ext in &mut extensions {
        let suffix = ext.strip_prefix('.').unwrap_or(ext);
        if suffix.is_empty()
            || suffix.len() > 32
            || !suffix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"+-_".contains(&c))
        {
            return Err(invalid("use simple file extensions such as .rs or py"));
        }
        *ext = suffix.to_ascii_lowercase();
    }
    let timeout_ms = raw.timeout_ms.unwrap_or(10_000);
    if !(1..=60_000).contains(&timeout_ms) {
        return Err(invalid("timeout_ms must be between 1 and 60000"));
    }
    if raw.environment.iter().any(|(k, v)| {
        k.is_empty()
            || k.contains(['=', '\0'])
            || v.contains('\0')
            || k.eq_ignore_ascii_case("PATH")
            || k.to_ascii_uppercase().ends_with("_API_KEY")
    }) {
        return Err(invalid("invalid or reserved environment variable"));
    }
    Ok(FormatterSetting {
        name: name.to_owned(),
        extensions,
        command,
        environment: raw.environment,
        timeout_ms,
    })
}

/// Global preference. Projects may still suppress all or individual rules.
pub fn format_on_edit_setting(table: &toml::Table) -> bool {
    table.get("format_on_edit").and_then(Value::as_bool) != Some(false)
        && matches!(
            table.get("formatter"),
            Some(Value::Boolean(true) | Value::Table(_))
        )
}

/// Pause custom rules without losing their commands, extensions or environment.
pub fn apply_format_on_edit(table: &mut toml::Table, enabled: bool) {
    if table.get("formatter").is_some_and(Value::is_table) {
        table.insert("format_on_edit".into(), Value::Boolean(enabled));
    } else {
        table.remove("format_on_edit");
        table.insert("formatter".into(), Value::Boolean(enabled));
    }
}

pub(super) fn resolve(
    global: Option<Value>,
    project: Option<Value>,
    path: &Path,
) -> Result<Vec<FormatterSetting>, ConfigError> {
    let mut settings = match global {
        None | Some(Value::Boolean(false)) => Vec::new(),
        Some(Value::Boolean(true)) => BUILTINS
            .iter()
            .map(|b| setting(b.name, Entry::default(), path))
            .collect::<Result<_, _>>()?,
        Some(Value::Table(table)) => {
            let mut entries = Vec::new();
            for (name, value) in table {
                if name.is_empty()
                    || name.len() > 64
                    || !name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
                {
                    return Err(ConfigError::Invalid {path:path.to_path_buf(),message:"Use a short formatter name with letters, numbers, dots, underscores or hyphens.".into()});
                }
                let entry = value.try_into::<Entry>().map_err(|_| ConfigError::Invalid {
                    path:path.to_path_buf(), message:format!("Invalid [formatter.{name}] entry. Check command, extensions, disabled, environment and timeout_ms."),
                })?;
                if !entry.disabled {
                    entries.push(setting(&name, entry, path)?);
                }
            }
            entries
        }
        _ => {
            return Err(ConfigError::Invalid {
                path: path.to_path_buf(),
                message: "formatter must be a boolean or a table of formatter settings".into(),
            })
        }
    };
    match project {
        Some(Value::Boolean(false)) => settings.clear(),
        Some(Value::Table(table)) => settings.retain(|f| {
            table
                .get(&f.name)
                .and_then(|item| item.get("disabled"))
                .and_then(Value::as_bool)
                != Some(true)
        }),
        _ => {}
    }
    Ok(settings)
}
