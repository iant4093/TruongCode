//! Read-only discovery for an explicitly chosen catalog provider. Never
//! accept an alternate endpoint for the configured credential from argv.
use super::{display, print_json_listing, print_listing, CliError, ModelsArgs};
use opencode_core::{ModelCatalog, ProviderKind};
use opencode_integrations::config::{
    discovery::{discover_in_workspace, Format, Source},
    ConfigError, ConfigPaths,
};
use std::io::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum DiscoveryFormat {
    /// An OpenAI-compatible list at the API base URL.
    #[value(name = "openai")]
    OpenAi,
    /// LiteLLM deployment info with plain model-list fallback.
    #[value(name = "litellm")]
    LiteLlm,
    /// LM Studio language models at this loopback provider's /v1 chat base.
    #[value(name = "lmstudio")]
    LmStudio,
    /// Installed Ollama models at the loopback /v1 chat base. Always anonymous.
    Ollama,
}

pub(super) async fn preview(
    paths: &ConfigPaths,
    catalog: &ModelCatalog,
    args: &ModelsArgs,
    format: DiscoveryFormat,
) -> Result<i32, CliError> {
    let id = args
        .provider
        .as_deref()
        .ok_or_else(|| CliError::Message("Choose a provider with --provider.".into()))?;
    let provider = catalog.provider(id).ok_or_else(|| {
        CliError::Message(format!(
            "Unknown catalog provider '{}'.",
            display::label(id)
        ))
    })?;
    if provider.kind != ProviderKind::OpenAiCompat {
        return Err(CliError::Message(
            "Model discovery requires an OpenAI-compatible provider.".into(),
        ));
    }
    let key = if args.anonymous || format == DiscoveryFormat::Ollama {
        None
    } else {
        match paths.auth_store().resolve_api_key(provider) {
            Ok(key) if key == "local-no-key" => None,
            Ok(key) => Some(key),
            Err(ConfigError::MissingApiKey(_)) => {
                return Err(CliError::Message(
                    "No API key is configured. Connect this provider or use --anonymous for a public list.".into()
                ));
            }
            Err(_) => {
                return Err(CliError::Message(
                    "Could not read this provider's credentials.".into(),
                ))
            }
        }
    };
    let format = match format {
        DiscoveryFormat::OpenAi => Format::OpenAi,
        DiscoveryFormat::LiteLlm => Format::LiteLlm,
        DiscoveryFormat::LmStudio => Format::LmStudio,
        DiscoveryFormat::Ollama => Format::Ollama,
    };
    let preview = discover_in_workspace(
        &provider.base_url,
        format,
        key.as_deref(),
        Some(&paths.workspace_root),
    )
    .await
    .map_err(|error| CliError::Message(error.to_string()))?;
    if args.json {
        return print_json_listing(&serde_json::json!({
            "provider":id,"source":preview.source,"models":preview.models,"omitted":preview.omitted
        }));
    }
    let provider = display::label(id);
    print_listing(|out| {
        if args.ids {
            for model in &preview.models {
                writeln!(out, "{provider}/{}", model.id)?;
            }
            return Ok(());
        }
        writeln!(
            out,
            "{provider}  ·  {} model(s)  ·  preview only",
            preview.models.len()
        )?;
        if preview.source == Source::Fallback {
            writeln!(
                out,
                "The gateway provided a plain list. Capabilities may be incomplete."
            )?;
        }
        if preview.source == Source::Ollama {
            writeln!(
                out,
                "Ollama context is estimated. Without an explicit size, estimates use at most 4,096 tokens. Actual allocations may differ."
            )?;
        }
        for model in &preview.models {
            write!(out, "  {provider}/{}", model.id)?;
            if let Some(name) = &model.upstream {
                write!(out, "  ({name})")?;
            }
            if let Some(limit) = model.context_window {
                write!(out, "  context {limit}")?;
            }
            if let Some(limit) = model.max_output {
                write!(out, "  output {limit}")?;
            }
            for (label, value) in [
                ("tools", model.tools),
                ("images", model.vision),
                ("PDF", model.pdf),
                ("reasoning", model.reasoning),
            ] {
                if value == Some(true) {
                    write!(out, "  {label}")?;
                }
            }
            if model.tools == Some(false) {
                write!(out, "  no tools")?;
            }
            writeln!(out)?;
        }
        if preview.omitted > 0 && preview.source == Source::Ollama {
            writeln!(out, "Omitted {}. Discovery skips duplicate or unsupported tags and checks up to 32 distinct local models.", preview.omitted)?;
        } else if preview.omitted > 0 {
            writeln!(
                out,
                "{} duplicate or unsupported entries omitted.",
                preview.omitted
            )?;
        }
        Ok(())
    })
}
