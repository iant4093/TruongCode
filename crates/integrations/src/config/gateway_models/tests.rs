use super::*;
use crate::config::{model_pricing_known, resolve_model};

fn paths() -> ConfigPaths {
    ConfigPaths::from_roots("settings", "data", "project")
}

fn remote(id: &str) -> DiscoveredModel {
    DiscoveredModel {
        id: id.into(),
        upstream: None,
        context_window: Some(200_000),
        max_input: Some(171_300),
        max_output: Some(32_768),
        tools: Some(true),
        vision: Some(true),
        pdf: Some(true),
        reasoning: Some(true),
        efforts: Some(vec![ReasoningEffort::High]),
        input_cost_per_mtok: Some(0.15),
        output_cost_per_mtok: Some(0.87),
    }
}

fn listing(models: Vec<DiscoveredModel>) -> Preview {
    Preview {
        source: Source::Models,
        models,
        omitted: 2,
    }
}

fn select(catalog: &ModelCatalog, gateway: Gateway, id: &str) -> Candidate {
    let result = choices(catalog, gateway, listing(vec![remote(id)]));
    assert_eq!(result.omitted, 2);
    assert_eq!(result.models.len(), 1);
    result.models.into_iter().next().unwrap()
}

#[test]
fn anonymous_gateway_uses_only_exact_provider_origin_protocol_and_env() {
    for gateway in [Gateway::OpenRouter, Gateway::Vercel] {
        let (id, base, _) = gateway.binding();
        let mut catalog = catalog_from_source(&paths(), None).unwrap();
        let lookup = |c: &ModelCatalog| Gateway::from_catalog(c, id);
        assert_eq!(lookup(&catalog), Some(gateway));
        let original = catalog.provider(id).unwrap().clone();
        let index = catalog.providers.iter().position(|p| p.id == id).unwrap();
        catalog.providers[index].base_url.push('/');
        assert_eq!(lookup(&catalog), Some(gateway));
        for suffix in ["/chat/completions", "#", "?secret", "//", ".invalid"] {
            catalog.providers[index].base_url = format!("{base}{suffix}");
            assert_eq!(lookup(&catalog), None);
        }
        catalog.providers[index] = original.clone();
        catalog.providers[index].api_key_env.push('_');
        assert_eq!(lookup(&catalog), None);
        catalog.providers[index] = original.clone();
        catalog.providers[index].kind = ProviderKind::Anthropic;
        assert_eq!(lookup(&catalog), None);
        catalog.providers[index] = original.clone();
        catalog.providers.push(original);
        assert_eq!(lookup(&catalog), None);
    }
}

#[test]
fn new_gateway_model_retains_declared_limits_cost_and_media_and_every_existing_row() {
    let paths = paths();
    for previous in [
        None,
        Some("# my note\nkeep = 'something'\n"),
        Some("providers = []\nmodels = [] # empty\n"),
    ] {
        let current = catalog_from_source(&paths, previous).unwrap();
        let pick = select(&current, Gateway::Vercel, "lab/test-2:preview");
        let edited = pick.edited_catalog(&paths, previous, &current).unwrap();
        if let Some(comment) = previous
            .and_then(|s| s.split_once('#'))
            .map(|(_, tail)| tail.lines().next().unwrap())
        {
            assert!(edited.contains(comment));
        }
        let next = catalog_from_source(&paths, Some(&edited)).unwrap();
        let row = resolve_model(&next, pick.local_id()).unwrap().model;
        assert_eq!(row.id, "lab/test-2:preview");
        assert_eq!(row.provider, "vercel");
        assert_eq!(row.input_window(), 171_300);
        assert_eq!(row.max_output, 32_768);
        assert_eq!(row.supports_tools, Some(true));
        assert_eq!(row.reasoning_efforts(), [ReasoningEffort::High]);
        assert_eq!(
            row.input_media.as_ref().unwrap().pdf,
            Some(PdfInput::Gateway)
        );
        assert!(row.input_media.as_ref().unwrap().permits_image("image/png"));
        assert_eq!(
            (row.input_cost_per_mtok, row.output_cost_per_mtok),
            (0.15, 0.87)
        );
        assert!(model_pricing_known(&next, row));
        assert_eq!(next.providers, current.providers);
        assert_eq!(&next.models[..current.models.len()], current.models);
        assert!(
            choices(&next, Gateway::Vercel, listing(vec![remote(&row.id)]))
                .models
                .is_empty()
        );
        assert!(pick.edited_catalog(&paths, Some(&edited), &next).is_err());
        assert!(pick
            .edited_catalog(
                &paths.clone().with_model_catalog("external"),
                previous,
                &current
            )
            .is_err());
    }
}

#[test]
fn literal_and_qualified_collisions_preserve_saved_routes_and_existing_alias_comments() {
    let paths = paths();
    let start = r#"# keep provider
[[providers]]
id = 'vercel'
kind = 'openai_compat'
base_url = 'https://ai-gateway.vercel.sh/v1'
api_key_env = 'AI_GATEWAY_API_KEY'
env_only = true
other = 18 # retain
model_aliases = { 'vercel/lab/one' = 'lab/one' }
[[models]]
id = 'vercel/lab/one'
provider = 'vercel'
context_window = 8192
max_output = 4096
[[models]]
id = 'lab/two'
provider = 'openrouter'
context_window = 32768
max_output = 8192
retired_replacement = 'lab/later'
"#;
    let current = catalog_from_source(&paths, Some(start)).unwrap();
    let pick = select(&current, Gateway::Vercel, "lab/two");
    assert_eq!(pick.local_id(), "vercel/lab/two");
    let edited = pick.edited_catalog(&paths, Some(start), &current).unwrap();
    assert!(edited.contains("other = 18 # retain") && edited.contains("# keep provider"));
    let next = catalog_from_source(&paths, Some(&edited)).unwrap();
    let provider = next.provider("vercel").unwrap();
    assert!(provider.env_only);
    assert_eq!(provider.model_aliases["vercel/lab/one"], "lab/one");
    assert_eq!(provider.model_aliases[pick.local_id()], "lab/two");
    assert_eq!(next.model("lab/two"), current.model("lab/two"));
    assert_eq!(next.model(pick.local_id()).unwrap().provider, "vercel");
    for id in ["lab/one", "lab/two"] {
        assert!(choices(&next, Gateway::Vercel, listing(vec![remote(id)]))
            .models
            .is_empty());
    }
    let pick = select(&next, Gateway::Vercel, "openrouter/lab/two");
    assert_eq!(pick.local_id(), "vercel/openrouter/lab/two");
    assert!(pick.edited_catalog(&paths, Some(&edited), &next).is_ok());
}

#[test]
fn collision_across_two_public_gateways_can_be_added_in_either_order() {
    let paths = paths();
    for (a, b) in [
        (Gateway::OpenRouter, Gateway::Vercel),
        (Gateway::Vercel, Gateway::OpenRouter),
    ] {
        for prior in [None, Some("providers = []\nmodels = []\n")] {
            let original = catalog_from_source(&paths, prior).unwrap();
            let id = "lab/model-v1";
            let first = select(&original, a, id)
                .edited_catalog(&paths, prior, &original)
                .unwrap();
            let current = catalog_from_source(&paths, Some(&first)).unwrap();
            let candidate = select(&current, b, id);
            let second = candidate
                .edited_catalog(&paths, Some(&first), &current)
                .unwrap();
            let next = catalog_from_source(&paths, Some(&second)).unwrap();
            assert_eq!(resolve_model(&next, id).unwrap().provider.id, a.provider());
            let alias = resolve_model(&next, candidate.local_id()).unwrap();
            assert_eq!(alias.provider.id, b.provider());
            assert_eq!(alias.provider.model_aliases[candidate.local_id()], id);
            assert_eq!(next.models.len(), original.models.len() + 2);
        }
    }
}

#[test]
fn anonymous_choices_exclude_ambiguous_and_untrusted_models_and_keep_unknown_rates_unknown() {
    let paths = paths();
    let current = catalog_from_source(&paths, None).unwrap();
    let mut rows = [
        "x/y",
        "x/y",
        "invalid",
        "lab//bad",
        "lab/alias#low",
        "lab/one\n",
        "/two",
        "lab/",
    ]
    .map(remote)
    .to_vec();
    let mut approved = remote("lab/ok");
    approved.vision = None;
    approved.pdf = None;
    approved.efforts = None;
    approved.output_cost_per_mtok = None;
    for i in 0..10 {
        let mut row = remote(&format!("lab/other{i}"));
        match i {
            0 => row.tools = None,
            1 => row.tools = Some(false),
            2 => row.upstream = Some("private".to_owned()),
            3 => row.context_window = None,
            4 => row.max_output = Some(0),
            5 => row.max_input = Some(0),
            6 => row.reasoning = Some(false),
            7 => row.context_window = Some(10_000_001),
            8 => row.max_output = Some(201_000),
            _ => row.efforts = Some(vec![ReasoningEffort::Persistent]),
        }
        rows.push(row);
    }
    let count = rows.len();
    rows.push(approved);
    let result = choices(&current, Gateway::OpenRouter, listing(rows));
    assert_eq!(result.omitted, count + 2);
    assert_eq!(result.models.len(), 1);
    let candidate = &result.models[0];
    let json = serde_json::to_value(candidate).unwrap();
    assert_eq!(json["localId"], "lab/ok");
    assert_eq!(json["maxInput"], 171_300);
    assert!(json["inputCostPerMtok"].is_null() && json["outputCostPerMtok"].is_null());
    assert!(json.get("gateway").is_none());
    let edited = candidate.edited_catalog(&paths, None, &current).unwrap();
    let next = catalog_from_source(&paths, Some(&edited)).unwrap();
    let row = next.model("lab/ok").unwrap();
    assert_eq!(
        row.input_media.as_ref().unwrap().pdf,
        Some(PdfInput::Unsupported)
    );
    assert!(!row.input_media.as_ref().unwrap().permits_image("image/png"));
    assert_eq!(row.reasoning_efforts, Some(vec![]));
    assert!(!model_pricing_known(&next, row));
}

#[test]
fn two_public_wires_cannot_offer_the_same_local_selector() {
    let paths = paths();
    let base = catalog_from_source(&paths, None).unwrap();
    let first = select(&base, Gateway::Vercel, "lab/example")
        .edited_catalog(&paths, None, &base)
        .unwrap();
    let current = catalog_from_source(&paths, Some(&first)).unwrap();
    let result = choices(
        &current,
        Gateway::OpenRouter,
        listing(vec![
            remote("lab/example"),
            remote("openrouter/lab/example"),
            remote("lab/ok"),
        ]),
    );
    assert_eq!(result.omitted, 4);
    assert_eq!(result.models.len(), 1);
    assert_eq!(result.models[0].local_id(), "lab/ok");
}

#[test]
fn rolling_routes_keep_the_wire_tilde_but_never_require_a_tilde_prefixed_local_selector() {
    let paths = paths();
    let catalog = catalog_from_source(&paths, None).unwrap();
    for id in [
        "~studio/chat-latest",
        "~z-lab/reason-latest:tee",
        "~lab/test-latest:free",
    ] {
        let pick = select(&catalog, Gateway::OpenRouter, id);
        let local = format!("openrouter/{id}");
        assert_eq!(pick.local_id(), local);
        let edited = pick.edited_catalog(&paths, None, &catalog).unwrap();
        let reopened = catalog_from_source(&paths, Some(&edited)).unwrap();
        let selected = resolve_model(&reopened, &local).unwrap();
        assert_eq!(selected.provider.model_aliases[&local], id);
        assert!(reopened.model(id).is_none());
        assert!(
            choices(&reopened, Gateway::OpenRouter, listing(vec![remote(id)]))
                .models
                .is_empty()
        );
        assert!(
            choices(&catalog, Gateway::Vercel, listing(vec![remote(id)]))
                .models
                .is_empty()
        );
    }
    for id in [
        "~bob/private",
        "~/test-latest",
        "~~bob/test-latest",
        "~x/a/b-latest",
        "~lab/sk-private-latest",
        "~a/b-latest:foo",
        "~sk-hidden/b-latest",
    ] {
        assert!(
            choices(&catalog, Gateway::OpenRouter, listing(vec![remote(id)]))
                .models
                .is_empty(),
            "{id}"
        );
    }
}

#[test]
fn public_output_metadata_preserves_large_provider_limits_within_the_bounded_context() {
    let paths = paths();
    let catalog = catalog_from_source(&paths, None).unwrap();
    let mut row = remote("studio/long");
    row.context_window = Some(4_194_304);
    row.max_output = row.context_window;
    let items = choices(&catalog, Gateway::Vercel, listing(vec![row.clone()]));
    assert_eq!(items.models.len(), 1);
    let text = items.models[0]
        .edited_catalog(&paths, None, &catalog)
        .unwrap();
    assert_eq!(
        catalog_from_source(&paths, Some(&text))
            .unwrap()
            .model("studio/long")
            .unwrap()
            .max_output,
        4_194_304
    );
    row.max_output = Some(4_194_305);
    assert!(choices(&catalog, Gateway::Vercel, listing(vec![row]))
        .models
        .is_empty());
}
