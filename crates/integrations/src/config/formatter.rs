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
        extensions: &[
            "c", "cc", "cpp", "cxx", "c++", "h", "hh", "hpp", "hxx", "h++", "ino", "m", "mm",
            "java",
        ],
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
            "js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "json", "jsonc", "css",
            "graphql", "gql",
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
    // Additional standalone tools follow existing choices. In particular a
    // successful web formatter still wins over a newly installed oxfmt.
    Builtin {
        name: "oxfmt",
        extensions: &["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"],
        command: &["oxfmt", "--write", "$FILE"],
    },
    Builtin {
        name: "mix",
        extensions: &["ex", "exs", "eex", "heex", "leex", "neex", "sface"],
        command: &["mix", "format", "$FILE"],
    },
    Builtin {
        name: "ktlint",
        extensions: &["kt", "kts"],
        command: &["ktlint", "-F", "$FILE"],
    },
    Builtin {
        name: "dart",
        extensions: &["dart"],
        command: &["dart", "format", "$FILE"],
    },
    Builtin {
        name: "htmlbeautifier",
        extensions: &["erb"],
        command: &["htmlbeautifier", "$FILE"],
    },
    Builtin {
        name: "ocamlformat",
        extensions: &["ml", "mli"],
        command: &[
            "ocamlformat",
            "--enable-outside-detected-project",
            "-i",
            "$FILE",
        ],
    },
    Builtin {
        name: "terraform",
        extensions: &["tf", "tfvars"],
        command: &["terraform", "fmt", "$FILE"],
    },
    Builtin {
        name: "latexindent",
        extensions: &["tex"],
        command: &["latexindent", "-w", "-s", "$FILE"],
    },
    Builtin {
        name: "gleam",
        extensions: &["gleam"],
        command: &["gleam", "format", "$FILE"],
    },
    Builtin {
        name: "nixfmt",
        extensions: &["nix"],
        command: &["nixfmt", "$FILE"],
    },
    Builtin {
        name: "ormolu",
        extensions: &["hs"],
        command: &["ormolu", "-i", "$FILE"],
    },
    Builtin {
        name: "cljfmt",
        extensions: &["clj", "cljs", "cljc", "edn"],
        command: &["cljfmt", "fix", "--quiet", "$FILE"],
    },
    Builtin {
        name: "dfmt",
        extensions: &["d"],
        command: &["dfmt", "-i", "$FILE"],
    },
];

// Require an explicit global [formatter.NAME] selection for executables
// with unrelated namesakes, package managers and Ruby autocorrect rules.
// Never look for project-local vendor scripts or download a formatter.
const EXPLICIT: &[Builtin] = &[
    Builtin {
        name: "air",
        extensions: &["r"],
        command: &["air", "format", "$FILE"],
    },
    Builtin {
        name: "uv",
        extensions: &["py", "pyi"],
        command: &[
            "uv",
            "--offline",
            "--no-config",
            "format",
            "--",
            "--isolated",
            "$FILE",
        ],
    },
    Builtin {
        name: "pint",
        extensions: &["php"],
        command: &["pint", "$FILE"],
    },
    Builtin {
        name: "rubocop",
        extensions: &["rb", "rake", "gemspec", "ru"],
        command: &["rubocop", "--autocorrect", "$FILE"],
    },
    Builtin {
        name: "standardrb",
        extensions: &["rb", "rake", "gemspec", "ru"],
        command: &["standardrb", "--fix", "$FILE"],
    },
];

fn setting(name: &str, raw: Entry, path: &Path) -> Result<FormatterSetting, ConfigError> {
    let invalid = |message: &str| ConfigError::Invalid {
        path: path.to_path_buf(),
        message: format!("[formatter.{name}] {message}"),
    };
    let default = BUILTINS
        .iter()
        .chain(EXPLICIT)
        .find(|item| item.name == name);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn selected(input: &str, project: &str) -> Vec<FormatterSetting> {
        let read = |src: &str| src.parse::<toml::Table>().unwrap().remove("formatter");
        resolve(read(input), read(project), Path::new("config.toml")).unwrap()
    }

    #[test]
    fn standalone_presets_cover_added_languages_without_changing_existing_priority() {
        let enabled = selected("formatter=true", "");
        let names = |ext: &str| {
            enabled
                .iter()
                .filter(|f| f.extensions.iter().any(|x| x == ext))
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(names("ts"), ["prettier", "biome", "oxfmt"]);
        assert_eq!(names("cpp"), ["clang-format"]);
        assert_eq!(names("py"), ["ruff", "black"]);
        for (ext, expected) in [
            ("h++", "clang-format"),
            ("ino", "clang-format"),
            ("exs", "mix"),
            ("kts", "ktlint"),
            ("dart", "dart"),
            ("erb", "htmlbeautifier"),
            ("mli", "ocamlformat"),
            ("tfvars", "terraform"),
            ("tex", "latexindent"),
            ("gleam", "gleam"),
            ("nix", "nixfmt"),
            ("hs", "ormolu"),
            ("edn", "cljfmt"),
            ("d", "dfmt"),
        ] {
            assert_eq!(names(ext), [expected], "{ext}");
        }
        assert_eq!(
            selected("[formatter.terraform]", "")[0].command,
            ["terraform", "fmt", "$FILE"]
        );
        assert_eq!(
            selected("[formatter.ktlint]", "")[0].command,
            ["ktlint", "-F", "$FILE"]
        );
    }

    #[test]
    fn restricted_presets_require_individual_global_selection() {
        let auto = selected("formatter=true", "");
        let mut names = BTreeSet::new();
        for preset in BUILTINS.iter().chain(EXPLICIT) {
            assert!(names.insert(preset.name));
            assert_eq!(preset.command[0], preset.name);
            assert_eq!(preset.command.last(), Some(&"$FILE"));
            let entry = format!("[formatter.{}]", preset.name);
            let enabled = selected(&entry, "");
            assert_eq!(enabled.len(), 1);
            assert_eq!(enabled[0].command, preset.command);
            assert_eq!(enabled[0].extensions, preset.extensions);
            assert!(selected("", &entry).is_empty());
            assert!(selected(&entry, &format!("{entry}\ndisabled=true")).is_empty());
            assert_eq!(
                selected(&entry, &format!("{entry}\ncommand=['project']")),
                enabled
            );
        }
        for preset in EXPLICIT {
            assert!(!auto.iter().any(|f| f.name == preset.name));
        }
        let uv = selected("[formatter.uv]", "");
        assert_eq!(
            uv[0].command,
            [
                "uv",
                "--offline",
                "--no-config",
                "format",
                "--",
                "--isolated",
                "$FILE"
            ]
        );
        let custom = selected(
            "[formatter.air]\nextensions=['.Rmd']\ncommand=['local-r-format']",
            "",
        );
        assert_eq!(custom[0].command, ["local-r-format"]);
        assert_eq!(custom[0].extensions, ["rmd"]);
    }
}
