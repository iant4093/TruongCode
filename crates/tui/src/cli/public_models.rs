//! Opt-in, anonymous listing and one exact model-catalog append. Keep
//! the general gateway discovery command read-only and independent.
use super::{
    auth, confirm, print_json_listing, print_listing, write_mutation_receipt, CliError, ModelsArgs,
};
use crate::gateway_models::{Request, Review};
use opencode_core::{ModelCatalog, ProviderSpec};
use opencode_integrations::config::{gateway_models::Candidate, AuthRevision, ConfigPaths};
use std::io::{self, Write};

#[cfg(test)]
mod tests;

const CHANGED: &str = "The account, workspace or model list changed. Run models --available again.";
const UNKNOWN: &str = "No such available model. Use an exact remote ID from models --available --ids with the same provider.";
const APPLIED: &str = "The model was added but printing failed. Check models before retrying.";

fn message(text: &str) -> CliError {
    CliError::Message(text.to_owned())
}

fn account(paths: &ConfigPaths, provider: &ProviderSpec) -> Result<Option<AuthRevision>, CliError> {
    let store = paths.auth_store();
    if !store.has_api_key(provider).map_err(|_| message(CHANGED))? {
        return Err(message(
            "Connect the provider with auth login before adding a model.",
        ));
    }
    if provider.env_only {
        return Ok(None);
    }
    let saved = store.load().map_err(|_| message(CHANGED))?;
    Ok(saved
        .providers
        .get(&provider.id)
        .map(|profile| profile.revision()))
}

fn safe(paths: &ConfigPaths, review: &Review) -> bool {
    let ids: Vec<_> = review
        .models()
        .iter()
        .flat_map(|model| [model.model().id.as_str(), model.local_id()])
        .collect();
    crate::runtime::agent_labels_safe(paths, &ids, false)
}

fn describe(row: &Candidate) -> String {
    let model = row.model();
    let limit = |value: Option<u32>| value.map_or_else(|| "unknown".to_owned(), |v| v.to_string());
    let mut details = vec![format!("{} context", limit(model.context_window))];
    if let Some(input) = model.max_input {
        details.push(format!(
            "{} input",
            input.min(model.context_window.unwrap_or(input))
        ));
    }
    details.push(format!("{} output", limit(model.max_output)));
    if model.max_output.is_some_and(|max| max > 256_000) {
        details.push("TruongCode caps replies at 256,000 tokens".to_owned());
    }
    if model.id.starts_with('~') {
        details.push("rolling alias, model and rates can change".to_owned());
    }
    details.push("tools".to_owned());
    if model.vision == Some(true) {
        details.push("images".to_owned());
    }
    if model.pdf == Some(true) {
        details.push("PDF (possible extra fees)".to_owned());
    }
    if model.reasoning == Some(true) || model.efforts.as_ref().is_some_and(|e| !e.is_empty()) {
        details.push("reasoning".to_owned());
    }
    details.push(
        match (model.input_cost_per_mtok, model.output_cost_per_mtok) {
            (Some(input), Some(output)) => {
                format!("estimated USD per million tokens {input} in, {output} out")
            }
            _ => "base rates unknown".to_owned(),
        },
    );
    let local = if model.id == row.local_id() {
        String::new()
    } else {
        format!(" (local {})", row.local_id())
    };
    format!("{}{local}  {}", model.id, details.join(" · "))
}

fn listing(review: &Review, args: &ModelsArgs) -> Result<i32, CliError> {
    let provider = review.provider();
    if args.json {
        return print_json_listing(&serde_json::json!({
            "provider":provider,"models":review.models(),"omitted":review.omitted()
        }));
    }
    print_listing(|out| {
        if args.ids {
            for row in review.models() {
                writeln!(out, "{}", row.model().id)?;
            }
        } else {
            writeln!(
                out,
                "{provider}  ·  {} available to add  ·  {} omitted",
                review.models().len(),
                review.omitted()
            )?;
            writeln!(
                out,
                "Public catalog. Your account's access and final charges may differ."
            )?;
            for row in review.models() {
                writeln!(out, "  {}", describe(row))?;
            }
            if !review.models().is_empty() {
                writeln!(
                    out,
                    "Add one with models --provider {provider} --add <REMOTE_ID>"
                )?;
            }
        }
        Ok(())
    })
}

fn approve(row: &Candidate) -> Result<bool, CliError> {
    writeln!(io::stderr().lock(),
        "{}  ·  {}\nAccess and charges may differ. Your active model and defaults will stay the same.",
        row.provider(),describe(row))?;
    Ok(confirm::ask("Add this model to the user catalog?")?)
}

fn install(
    paths: &ConfigPaths,
    catalog: &ModelCatalog,
    review: Review,
    remote: &str,
    before: Option<AuthRevision>,
    ask: impl FnOnce(&Candidate) -> Result<bool, CliError>,
) -> Result<String, CliError> {
    let provider = catalog
        .provider(review.provider())
        .ok_or_else(|| message(CHANGED))?;
    let row = review
        .models()
        .iter()
        .find(|m| m.model().id == remote)
        .ok_or_else(|| message(UNKNOWN))?;
    if !review.current(paths, catalog)
        || !safe(paths, &review)
        || account(paths, provider)? != before
    {
        return Err(message(CHANGED));
    }
    if !ask(row)? {
        return Err(message("Cancelled. No model was added."));
    }
    if account(paths, provider)? != before || !safe(paths, &review) {
        return Err(message(CHANGED));
    }
    let change = review.install(remote).map_err(message)?;
    if !change.current() || !account(paths, provider).is_ok_and(|now| now == before) {
        change.rollback().map_err(message)?;
        return Err(message(CHANGED));
    }
    Ok(change.id().to_owned())
}

pub(super) async fn run(
    paths: &ConfigPaths,
    catalog: &ModelCatalog,
    args: &ModelsArgs,
) -> Result<i32, CliError> {
    let provider = args
        .provider
        .as_deref()
        .ok_or_else(|| message("Choose a provider with --provider."))?;
    if args.add.is_some() && !args.yes && (args.json || !auth::interactive()) {
        return Err(message(
            "Review models --available first. Use --yes to add an exact ID without a prompt.",
        ));
    }
    let request = Request::capture(paths, catalog, provider).map_err(message)?;
    if let Some(remote) = args.add.as_deref() {
        let spec = catalog.provider(provider).ok_or_else(|| message(CHANGED))?;
        let before = account(paths, spec)?;
        if remote.is_empty()
            || remote.len() > 200
            || !remote.contains('/')
            || !crate::runtime::agent_labels_safe(paths, &[remote], false)
        {
            return Err(message(UNKNOWN));
        }
        let review = request.fetch().await.map_err(message)?;
        let local = install(paths, catalog, review, remote, before, |row| {
            if args.yes {
                Ok(true)
            } else {
                approve(row)
            }
        })?;
        let receipt = if args.json {
            serde_json::json!({"provider":provider,"id":remote,"added_model_id":local}).to_string()
        } else {
            format!("Added {local} on {provider}. Use --model {local} to select it.")
        };
        return write_mutation_receipt(io::stdout().lock(), receipt, APPLIED);
    }
    let review = request.fetch().await.map_err(message)?;
    if !review.current(paths, catalog) || !safe(paths, &review) {
        return Err(message(CHANGED));
    }
    listing(&review, args)
}
