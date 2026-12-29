//! Typed errors for the config, auth and instructions loaders.

use std::path::PathBuf;

use opencode_core::AgentMode;
use thiserror::Error;

mod field;

pub(super) enum Schema {
    Settings,
    Catalog,
}

/// Error returned by the config, auth and instructions loaders.
///
/// Every I/O, parse and validation error embeds the offending path so CLI/TUI
/// surfaces can show an actionable message (for example
/// `failed to parse \`/home/me/.config/opencode-rs/config.toml\`: ...`).
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Reading a config, auth, prompt or `.opencode/` file failed.
    #[error("failed to read `{}`: {source}", path.display())]
    Read {
        /// File or directory that could not be read.
        path: PathBuf,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// Writing a config or auth file failed.
    #[error("failed to write `{}`: {source}", path.display())]
    Write {
        /// File or directory that could not be written.
        path: PathBuf,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },
    /// A TOML config/auth file or a Markdown frontmatter block is malformed.
    #[error("failed to parse `{}`: {message}", path.display())]
    Parse {
        /// Offending file (or a descriptive placeholder for non-file sources).
        path: PathBuf,
        /// Parser diagnostic, including line/column information when available.
        message: String,
    },
    /// A parsed config value is invalid (unknown permission action, effect or
    /// threshold out of range, missing transport, ...).
    #[error("invalid value in `{}`: {message}", path.display())]
    Invalid {
        /// Offending file.
        path: PathBuf,
        /// What is wrong and how to fix it.
        message: String,
    },
    /// Serializing a config/auth document failed.
    #[error("failed to serialize `{}`: {message}", path.display())]
    Serialize {
        /// Destination file.
        path: PathBuf,
        /// Serializer diagnostic.
        message: String,
    },
    /// The process environment does not define a config/data/home directory.
    #[error("could not resolve default config paths: {0}")]
    Environment(String),
    /// No API key is available for a provider.
    #[error(transparent)]
    MissingApiKey(#[from] MissingApiKey),
    /// No model is configured for the requested mode.
    #[error(
        "no model configured for `{mode}` mode: set `default_model` or `[agents.{mode}] model` in `config.toml`/`opencode.toml`"
    )]
    NoModelConfigured {
        /// Mode whose model was requested.
        mode: AgentMode,
    },
    /// A configured model id is not present in the model catalog.
    #[error("unknown model `{model}`: not present in the model catalog")]
    UnknownModel {
        /// Requested model id.
        model: String,
    },
    /// A model refers to a provider that is not present in the model catalog.
    #[error("unknown provider `{provider}`: not present in the model catalog")]
    UnknownProvider {
        /// Provider id.
        provider: String,
    },
    /// Session history identifies a model by its literal ID alone.
    #[error("Ambiguous model ID in the catalog. Choose a unique model or correct the catalog.")]
    AmbiguousModel,
    /// A provider ID must identify a single route before consulting credentials.
    #[error(
        "Ambiguous provider ID in the catalog. Choose a unique provider or correct the catalog."
    )]
    AmbiguousProvider,
}

impl ConfigError {
    /// TOML diagnostics can quote the whole source line (including unrelated
    /// keys), rejected string values and even credentials used as map keys.
    /// Keep the parser's position, never its source, message or key path.
    pub(super) fn malformed_toml(
        path: impl Into<PathBuf>,
        source: &str,
        error: &toml::de::Error,
        schema: Schema,
    ) -> Self {
        let location = error
            .span()
            .and_then(|span| source.get(..span.start))
            .map(|prefix| {
                let line = 1 + prefix.bytes().filter(|&byte| byte == b'\n').count();
                let column = 1 + prefix
                    .rsplit('\n')
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .count();
                format!(" at line {line}, column {column}")
            })
            .unwrap_or_default();
        let field = error
            .span()
            .and_then(|span| field::name(source, span.start, schema))
            .map(|field| format!(" for `{field}`"))
            .unwrap_or_default();
        Self::Parse {
            path: path.into(),
            message: format!(
                "Invalid TOML or unexpected value type{field}{location}. Check the syntax and field types"
            ),
        }
    }
}

/// Typed "no API key available" error.
///
/// Returned as [`ConfigError::MissingApiKey`] when all permitted sources miss.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("no API key found for provider `{provider_id}`: set the `{env_var}` environment variable{}", self.fallback())]
pub struct MissingApiKey {
    /// Provider id whose key is missing (for example `anthropic`).
    pub provider_id: String,
    /// Environment variable named by the provider's `api_key_env` catalog field.
    pub env_var: String,
    /// Whether the provider explicitly disables saved credentials.
    pub env_only: bool,
    /// Local auth file path. Unused when `env_only` is true.
    pub auth_path: PathBuf,
}

impl MissingApiKey {
    fn fallback(&self) -> String {
        if self.env_only {
            return " (environment only)".to_owned();
        }
        format!(
            " or run `opencode-rs auth set {}` (credentials file: {})",
            self.provider_id,
            self.auth_path.display()
        )
    }
}
