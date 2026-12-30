//! Program selection is exclusively global. A project may only veto a
//! server. Keep a disabled route reserved so no other program takes over.
//!
//! For example, put the following in the trusted config.toml to enable an
//! already installed server for Go:
//! ```toml
//! [lsp]
//! tool = true # optional, expose navigation as well as diagnostics
//! [lsp.gopls]
//! [lsp.gopls.initialization]
//! staticcheck = true
//! ```
//! Other opt-in tables are `clangd`, `bash`, `yaml-ls`, `lua-ls`, `zls`,
//! `nixd`, `texlab`, `tinymist` and `terraform`. The clangd preset treats
//! ambiguous `.h` files as C and `.hh`, `.hpp` and `.hxx` as C++. To choose
//! different routing, supply both `command` and `extensions`. These custom
//! entries use the table name as their default document language ID.
//!
//! Use bare `lsp = false` to turn off diagnostics or
//! `[lsp.rust]` with `disabled = true` to turn off rust-analyzer alone.

#[cfg(test)]
mod preset_tests;
mod presets;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde::Deserialize;
use toml::Value;

use super::ConfigError;
use crate::lsp::{Language, LspConfig, LspServerConfig};

const MAX_SERVERS: usize = 32;
const MAX_EXTENSIONS: usize = 64;
const MAX_OPTIONS: usize = 64 * 1024;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Entry {
    disabled: bool,
    command: Option<Vec<String>>,
    extensions: Option<Vec<String>>,
    language_id: Option<String>,
    #[serde(alias = "environment")]
    env: BTreeMap<String, String>,
    initialization: Option<toml::Table>,
}

fn builtin(name: &str) -> Option<Language> {
    match name {
        "rust" | "rust-analyzer" => Some(Language::Rust),
        "typescript" | "typescript-language-server" => Some(Language::TypeScript),
        "python" | "pyright" | "pyright-langserver" => Some(Language::Python),
        _ => None,
    }
}

fn token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-_".contains(&b))
}

fn disabled(value: &Value) -> bool {
    value.as_bool() == Some(false) || value.get("disabled").and_then(Value::as_bool) == Some(true)
}

fn install(
    config: &mut LspConfig,
    key: Language,
    name: &str,
    entry: Entry,
    path: &Path,
) -> Result<(), ConfigError> {
    let invalid = |message: &str| ConfigError::Invalid {
        path: path.to_path_buf(),
        message: format!("[lsp.{name}] {message}"),
    };
    // An existing custom entry may happen to share a preset's name. Neither
    // its command nor its document IDs should inherit any preset defaults.
    let preset = match (&entry.command, &entry.extensions, &entry.language_id) {
        (None, None, None) => presets::get(name),
        _ => None,
    };
    let mut server = if let Some(command) = entry.command {
        let Some((program, args)) = command.split_first() else {
            return Err(invalid("provide a server command"));
        };
        if command.len() > 128
            || program.trim().is_empty()
            || program.trim() != program
            || command
                .iter()
                .any(|part| part.len() > 8192 || part.contains(char::is_control))
            || (!Path::new(program).is_absolute()
                && (program.contains(['/', '\\']) || matches!(program.as_str(), "." | "..")))
        {
            return Err(invalid(
                "use a program name on PATH or an absolute path, followed by its arguments",
            ));
        }
        LspServerConfig::new(program).with_args(args)
    } else if let Some(preset) = preset {
        LspServerConfig::new(preset.program).with_args(preset.args.iter().copied())
    } else {
        config
            .servers
            .remove(&key)
            .ok_or_else(|| invalid("a custom language server needs a command array"))?
    };

    if entry.env.len() > 128
        || entry.env.iter().any(|(k, v)| {
            k.is_empty()
                || k.len() > 128
                || !k.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                || k.to_ascii_uppercase().ends_with("_API_KEY")
                || v.contains('\0')
                || v.len() > 8192
        })
    {
        return Err(invalid(
            "check environment names and sizes. Provider keys are not allowed",
        ));
    }
    server.env = entry.env;
    if let Some(table) = entry.initialization {
        let value =
            serde_json::to_value(table).map_err(|_| invalid("invalid initialization options"))?;
        if value.to_string().len() > MAX_OPTIONS {
            return Err(invalid("initialization options exceed 64 KiB"));
        }
        server.initialization = Some(value);
    }

    let mut assign = |ext: String, id: &str| {
        config.restricted.insert(key);
        if config.routes.insert(ext, (key, id.to_owned())).is_some() {
            return Err(invalid(
                "a file extension is already assigned to an explicit route",
            ));
        }
        Ok(())
    };
    if let Some(preset) = preset {
        for &(extension, id) in preset.documents {
            assign(extension.to_owned(), id)?;
        }
    } else if let Some(extensions) = entry.extensions {
        if extensions.is_empty()
            || extensions.len() > MAX_EXTENSIONS
            || entry.language_id.as_deref().is_some_and(|id| !token(id))
        {
            return Err(invalid(
                "provide 1–64 extensions and a simple optional language_id",
            ));
        }
        for extension in extensions {
            let ext = extension
                .strip_prefix('.')
                .unwrap_or(&extension)
                .to_ascii_lowercase();
            if !token(&ext) {
                return Err(invalid("use simple file extensions such as .go or go"));
            }
            let known = Language::for_document(Path::new(&format!("file.{ext}")));
            let fallback = match key {
                Language::Configured(_) => name,
                _ => known
                    .filter(|(family, _)| *family == key)
                    .map_or(key.language_id(), |(_, id)| id),
            };
            assign(ext, entry.language_id.as_deref().unwrap_or(fallback))?;
        }
    } else if matches!(key, Language::Configured(_)) || entry.language_id.is_some() {
        return Err(invalid(
            "provide extensions for a custom server or document language ID",
        ));
    }
    config.servers.insert(key, server);
    Ok(())
}

pub(super) fn resolve(
    global: Option<Value>,
    project: Option<Value>,
    path: &Path,
) -> Result<LspConfig, ConfigError> {
    // Only the real process environment counts, never a workspace env file.
    let preference = std::env::var("OPENCODE_EXPERIMENTAL_LSP_TOOL").ok();
    resolve_with_tool(global, project, path, preference.as_deref())
}

fn resolve_with_tool(
    global: Option<Value>,
    project: Option<Value>,
    path: &Path,
    process_preference: Option<&str>,
) -> Result<LspConfig, ConfigError> {
    let mut config = LspConfig::default().without_root();
    config.navigation_enabled =
        process_preference.is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let invalid = |message: &str| ConfigError::Invalid {
        path: path.to_owned(),
        message: message.to_owned(),
    };
    let mut names = BTreeMap::new();
    match global {
        Some(Value::Boolean(false)) => config.servers.clear(),
        Some(Value::Boolean(true)) | None => (),
        Some(Value::Table(mut entries)) => {
            // A table named `tool` remains a normal custom server.
            if let Some(flag) = entries.get("tool").and_then(Value::as_bool) {
                config.navigation_enabled = flag;
                entries.remove("tool");
            }
            if entries.len() > MAX_SERVERS {
                return Err(invalid("Too many LSP server definitions (limit 32)."));
            }
            let mut assigned = BTreeSet::new();
            for (index, (name, value)) in entries.into_iter().enumerate() {
                if !token(&name) {
                    return Err(invalid("Use a short LSP server identifier."));
                }
                let key = builtin(&name).unwrap_or(Language::Configured(index as u16));
                if !assigned.insert(key) {
                    return Err(invalid("Duplicate built-in LSP server definition."));
                }
                config.server_names.insert(key, name.clone());
                if disabled(&value) {
                    config.servers.remove(&key);
                    continue;
                }
                let entry = value.try_into::<Entry>().map_err(|_| {
                    invalid("Invalid LSP entry. Check command, extensions, language_id, disabled, env and initialization.")
                })?;
                if !entry.disabled {
                    install(&mut config, key, &name, entry, path)?;
                    names.insert(name, key);
                }
            }
        }
        _ => {
            return Err(invalid(
                "lsp must be a boolean or a table of language servers.",
            ))
        }
    }
    config.navigation_requested = config.navigation_enabled;
    match project {
        Some(Value::Boolean(false)) => {
            config.servers.clear();
            config.navigation_veto = true;
        }
        Some(Value::Table(entries)) => {
            // Never deserialize any project command, arguments or environment.
            if entries.get("tool").and_then(Value::as_bool) == Some(false) {
                config.navigation_enabled = false;
                config.navigation_veto = true;
            }
            for (name, value) in entries {
                if let Some(key) = builtin(&name)
                    .or_else(|| names.get(&name).copied())
                    .filter(|_| disabled(&value))
                {
                    config.servers.remove(&key);
                }
            }
        }
        _ => {}
    }
    config.navigation_enabled &= !config.servers.is_empty();
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn settings(source: &str) -> Option<Value> {
        source.parse::<toml::Table>().unwrap().remove("lsp")
    }
    fn load(global: &str, project: &str) -> Result<LspConfig, ConfigError> {
        resolve(
            settings(global),
            settings(project),
            Path::new("config.toml"),
        )
    }

    #[test]
    fn language_server_settings_preserve_explicit_ownership_without_exposing_commands() {
        let global = r#"
            [lsp]
            tool = true
            pyright = false
            unused = false
            [lsp.rust-analyzer]
            extensions = ["RS", ".metal"]
            [lsp.deno]
            command = ["private-program", "private-argument"]
            extensions = [".ts", "jsx"]
            env = { PRIVATE = "private-value" }
            initialization = { token = "private-token" }
        "#;
        let project = r#"
            [lsp]
            tool = false
            deno = false
            [lsp.private-rogue]
            command = ["private-program"]
            extensions = ["go"]
        "#;
        let config = load(global, project).unwrap();
        assert!(config.navigation_requested() && config.navigation_vetoed());
        assert!(!config.navigation_enabled);
        let rows = config.server_routes();
        assert_eq!(rows.len(), 5);
        assert!(!serde_json::to_string(&rows).unwrap().contains("private"));
        let row = |name: &str| rows.iter().find(|r| r.id == name).unwrap();
        assert!(row("deno").disabled && row("pyright").disabled && row("unused").disabled);
        assert_eq!(row("deno").extensions, ["jsx", "ts"]);
        assert_eq!(row("rust-analyzer").extensions, ["metal", "rs"]);
        assert_eq!(
            row("typescript").extensions,
            ["cjs", "cts", "js", "mjs", "mts", "tsx"]
        );
        assert_eq!(row("pyright").extensions, ["py", "pyi", "pyw"]);
        assert!(row("unused").extensions.is_empty());
        for r in &rows {
            for suffix in &r.extensions {
                let file = format!("x.{}", suffix.to_ascii_uppercase());
                assert_eq!(config.route(Path::new(&file)).is_none(), r.disabled);
            }
        }
    }

    #[test]
    fn language_server_settings_keep_veto_independent_of_opt_in() {
        for (pref, project, requested, vetoed) in [
            (Some("1"), "[lsp]\ntool=false", true, true),
            (None, "lsp=false", false, true),
            (None, "[lsp]\ntool=true", false, false),
        ] {
            let config =
                resolve_with_tool(None, settings(project), Path::new("config.toml"), pref).unwrap();
            assert_eq!(config.navigation_requested(), requested);
            assert_eq!(config.navigation_vetoed(), vetoed);
            assert_eq!(config.navigation_enabled, requested && !vetoed);
            assert_eq!(config.server_routes().len(), 3);
        }
    }

    #[test]
    fn navigation_is_trusted_opt_in_and_projects_can_only_veto() {
        let yes = "[lsp]\ntool=true";
        let no = "[lsp]\ntool=false";
        for (global, project, env, enabled) in [
            ("", "", None, false),
            ("", yes, None, false),
            ("", "", Some("TrUe"), true),
            ("", "", Some("not-true"), false),
            (no, yes, Some("1"), false),
            (yes, "", None, true),
            (yes, no, Some("1"), false),
            (yes, "lsp=false", None, false),
            ("lsp=false", yes, Some("true"), false),
            (
                "[lsp]\nrust=false\npython=false\ntypescript=false\ntool=true",
                yes,
                None,
                false,
            ),
        ] {
            let config = resolve_with_tool(
                settings(global),
                settings(project),
                Path::new("config.toml"),
                env,
            )
            .unwrap();
            assert_eq!(
                config.navigation_enabled, enabled,
                "{global} / {project} / {env:?}"
            );
        }
        let global = "[lsp.tool]\ncommand=['test-server']\nextensions=['tool']";
        assert!(load(global, "")
            .unwrap()
            .route(Path::new("file.tool"))
            .is_some());
        assert!(load(global, no)
            .unwrap()
            .route(Path::new("file.tool"))
            .is_none());
    }

    #[test]
    fn language_server_veto_never_activates_a_default_fallback_or_a_project_program() {
        let global = r#"
            [lsp.deno]
            command=["deno", "lsp"]
            extensions=[".ts",".mts"]
            language_id="typescript"
            env={SERVER_ENV="global"}
            [lsp.python]
            disabled=true
        "#;
        let project = r#"
            [lsp.deno]
            command=["untrusted"]
            extensions=[".rs"]
            language_id="wrong"
            env={SERVER_ENV="untrusted"}
            initialization={program="untrusted"}
            [lsp.python]
            disabled=false
            [lsp.untrusted]
            command="invalid"
            extensions=[".local"]
        "#;
        let config = load(global, project).unwrap();
        let (slot, id) = config.route(Path::new("script.TS")).unwrap();
        assert_eq!(id, "typescript");
        let server = config.server(slot).unwrap();
        assert_eq!(server.command, "deno");
        assert_eq!(server.env["SERVER_ENV"], "global");
        assert!(server.initialization.is_none());
        assert!(config.route(Path::new("script.local")).is_none());
        assert!(config.route(Path::new("app.pyi")).is_none());
        assert_eq!(
            config.route(Path::new("src/app.tsx")),
            Some((Language::TypeScript, "typescriptreact"))
        );
        assert_eq!(
            config.route(Path::new("lib.rs")),
            Some((Language::Rust, "rust"))
        );
        let off = load(
            global,
            "[lsp.deno]\ndisabled=true\n[lsp.rust-analyzer]\ndisabled=true",
        )
        .unwrap();
        assert!(off.route(Path::new("app.ts")).is_none());
        assert!(off.route(Path::new("app.rs")).is_none());
        assert!(off.route(Path::new("app.jsx")).is_some());
        for (a, b) in [
            ("lsp=false", project),
            (global, "lsp=false"),
            ("lsp=false", "lsp=true"),
        ] {
            assert!(load(a, b).unwrap().servers.is_empty());
        }
    }

    #[test]
    fn language_server_extension_replacement_preserves_document_types_and_redacts_errors() {
        let config = load("[lsp.typescript]\nextensions=['tsx','jsx']", "").unwrap();
        assert_eq!(
            config.route(Path::new("f.JSX")),
            Some((Language::TypeScript, "javascriptreact"))
        );
        assert!(config.route(Path::new("f.ts")).is_none());
        for invalid in [
            "[lsp.go]\ncommand=['private-arg']",
            "[lsp.go]\ncommand=['./private-arg']\nextensions=['go']",
            "[lsp.go]\ncommand=['private-arg']\nextensions=['*.go']",
            "[lsp.go]\ncommand=['private-arg']\nextensions=['.go','GO']",
            "[lsp.rust]\ncommand=['private-arg']\nenv={test_Api_key='private-value'}",
            "[lsp.rust]\ncommand=['private-arg']\nunknown='private-value'",
            "[lsp.rust]\ncommand=['private-arg']\n[lsp.rust-analyzer]\ndisabled=true",
            "[lsp.rust]\ncommand=['private-arg']\nextensions=['x']\n[lsp.python]\nextensions=['X']",
        ] {
            let error = load(invalid, "").unwrap_err();
            assert!(!format!("{error:?}").contains("private-"));
        }
    }
}
