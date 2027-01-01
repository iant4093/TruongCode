//! Read-only discovery for an explicitly chosen catalog provider. Never
//! accept an alternate endpoint for the configured credential from argv.
use super::{display, model, print_json_listing, print_listing, CliError, ModelsArgs};
use opencode_core::{ModelCatalog, ProviderKind, ProviderSpec};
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

// A preview may contain models that have not been added locally yet.
// For a known selector, compare the actual provider and wire ID, since
// an exact catalog literal takes precedence over a qualified model.
fn preview_id(catalog: &ModelCatalog, provider: &ProviderSpec, remote: &str) -> Option<String> {
    let choice = format!("{}/{remote}", provider.id);
    if choice.starts_with('-')
        || choice.trim() != choice
        || display::label(&choice) != choice.as_str()
    {
        return None;
    }
    match model::resolve(catalog, &choice) {
        Err(CliError::Config(ConfigError::UnknownModel { .. })) => Some(choice),
        Ok((stored, None)) => {
            let selected = catalog.model(&stored)?;
            let wire = provider.model_aliases.get(&stored).unwrap_or(&stored);
            (selected.provider == provider.id && wire == remote).then_some(choice)
        }
        _ => None,
    }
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
            Err(ConfigError::MissingApiKey(missing)) if missing.env_only => {
                return Err(CliError::Message(
                    "This provider requires an environment key. Set it before discovery or use --anonymous for a public list.".into()
                ));
            }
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
    if args.ids {
        let unique = (!id.trim().is_empty()
            && catalog.providers.iter().filter(|p| p.id == id).count() == 1)
            .then_some(provider);
        return print_listing(|out| {
            let mut choices: Vec<_> = preview
                .models
                .iter()
                .filter_map(|model| unique.and_then(|p| preview_id(catalog, p, &model.id)))
                .collect();
            let skipped = preview.models.len() - choices.len();
            crate::runtime::model_choice::sort_selectors(&mut choices);
            for choice in choices {
                writeln!(out, "{choice}")?;
            }
            if skipped > 0 {
                let noun = if skipped == 1 { "ID" } else { "IDs" };
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "Skipped {skipped} preview {noun} without a unique, printable route to this provider and model."
                );
            }
            Ok(())
        });
    }
    let provider = display::label(id);
    print_listing(|out| {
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
            if let Some(limit) = model.max_input {
                write!(out, "  input {limit}")?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prospective_choices_never_normalize_a_provider_into_a_different_name() {
        for name in [" leading", "-flag", "a\tb", "a\u{202e}b", "a\nb"] {
            let provider = ProviderSpec {
                id: name.to_owned(),
                kind: ProviderKind::OpenAiCompat,
                base_url: "http://127.0.0.1:1".into(),
                api_key_env: "UNUSED_API_KEY".into(),
                env_only: false,
                api: None,
                model_aliases: Default::default(),
            };
            assert!(preview_id(&ModelCatalog::default(), &provider, "model").is_none());
        }
    }
}
