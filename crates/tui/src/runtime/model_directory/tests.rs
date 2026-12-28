use super::*;
use opencode_integrations::config::load_model_catalog;

fn results(search: Value, models: &[ModelSpec], enabled: bool) -> Value {
    let query = Search::parse(search).unwrap();
    let output = query
        .page(
            models
                .iter()
                .map(|m| (format!("{}/{}", m.provider, m.id), m))
                .collect(),
            enabled,
            &load_model_catalog(None).unwrap(),
            "openai",
        )
        .unwrap();
    assert!(output.content.len() <= MAX_TOOL_OUTPUT_BYTES);
    let page: Value = serde_json::from_str(&output.content).unwrap();
    assert_eq!(output.metadata["next"], page["next"]);
    assert_eq!(output.metadata["total"], page["total"]);
    page
}

#[test]
fn decision_lookup_is_limited_to_the_active_classifier_and_never_projects_chat_prices() {
    let catalog = load_model_catalog(None).unwrap();
    let models: Vec<_> = catalog.selectable_models().cloned().collect();
    let search = json!({"type":"decision","provider":"OpenAI","query":"LuNa gpT"});
    assert_eq!(results(search.clone(), &models, false)["total"], 0);
    let found = results(search, &models, true);
    assert_eq!(found["total"], 1);
    assert_eq!(
        found["providers"][0]["models"][0],
        json!({"id":"openai/gpt-6-luna","name":"gpt-6-luna","variants":[],"cost":null})
    );
    assert!(found["next"].is_null());
    assert_eq!(
        results(
            json!({"type":"decision","provider":"anthropic"}),
            &models,
            true
        )["total"],
        0
    );
}

#[test]
fn known_modalities_and_variants_survive_unknown_pricing() {
    let catalog = load_model_catalog(None).unwrap();
    let mut model = catalog.model("gpt-6-luna").unwrap().clone();
    model.input_cost_per_mtok = 0.;
    model.output_cost_per_mtok = f64::INFINITY;
    let page = results(json!({}), &[model.clone()], false);
    let row = &page["providers"][0]["models"][0];
    assert_eq!(row["cost"], json!({"input":null,"output":null}));
    assert_eq!(
        row["variants"],
        json!(["low", "medium", "high", "xhigh", "max"])
    );
    assert_eq!(row["input_media"], json!(model.input_media));
    assert_eq!(row["context_window"], model.context_window);
    assert_eq!(row["max_output"], model.max_output);
}

#[test]
fn large_model_pages_never_split_json_or_lose_a_continuation() {
    let catalog = load_model_catalog(None).unwrap();
    let models = (0..117)
        .map(|i| {
            let mut model = catalog.model("gpt-6-luna").unwrap().clone();
            model.id = format!("{}-{i}", "x".repeat(210));
            model
        })
        .collect::<Vec<_>>();
    let mut offset = 0;
    loop {
        let result = results(
            json!({"all":true,"offset":offset,"limit":100}),
            &models,
            false,
        );
        assert_eq!(result["total"], 117);
        let rows = result["providers"][0]["models"].as_array().unwrap();
        assert!(!rows.is_empty() && rows.len() < 100);
        for row in rows {
            assert_eq!(row["name"], models[offset].id);
            offset += 1;
        }
        if result["next"].is_null() {
            break;
        }
        assert_eq!(result["next"], offset);
    }
    assert_eq!(offset, models.len());
    let past = results(json!({"offset":usize::MAX}), &models, false);
    assert_eq!(past, json!({"providers":[],"next":null,"total":117}));
}

#[test]
fn invalid_model_queries_never_echo_arbitrary_selectors() {
    for value in [
        json!({"secret":"do-not-reflect"}),
        json!({"provider":"https://do-not-reflect"}),
        json!({"type":"do-not-reflect"}),
        json!({"all":"do-not-reflect"}),
        json!({"query":"do-not-reflect\n"}),
        json!({"query":"x".repeat(257)}),
        json!({"offset":-1}),
        json!({"limit":0}),
        json!({"limit":101}),
    ] {
        let Err(ToolError::InvalidArguments(message)) = Search::parse(value) else {
            panic!("invalid call accepted")
        };
        assert!(!message.contains("do-not-reflect"));
    }
}

fn in_catalog(args: Value, catalog: &ModelCatalog) -> Value {
    let routes = catalog
        .models
        .iter()
        .map(|m| (format!("{}/{}", m.provider, m.id), m))
        .collect();
    let output = Search::parse(args)
        .unwrap()
        .page(routes, false, catalog, "vercel")
        .unwrap();
    serde_json::from_str(&output.content).unwrap()
}

#[test]
fn family_filtering_preserves_siblings_providers_and_unversioned_entries_before_paging() {
    let bundled = load_model_catalog(None).unwrap();
    let template = bundled.model("gpt-6-luna").unwrap();
    let mut catalog = ModelCatalog::default();
    for (provider, id, name, day, family) in [
        ("fireworks", "same", "Other", "2024-01-01", Some("alpha")),
        (
            "vercel",
            "classic",
            "Équipe Cargo",
            "2024-02-29",
            Some("alpha"),
        ),
        ("vercel", "legacy", "", "", None),
        (
            "vercel",
            "free",
            "Équipe Starter",
            "2025-03-01",
            Some("alpha"),
        ),
        ("vercel", "pro", "Équipe Pro", "2025-03-01", Some("alpha")),
        ("vercel", "small", "Tiny", "2024-01-01", None),
        ("anthropic", "alt", "Second", "2024-01-01", None),
    ] {
        let mut model = template.clone();
        model.provider = provider.into();
        model.id = id.into();
        model.release = (!day.is_empty()).then(|| ModelRelease {
            name: name.into(),
            released: day.into(),
            family: family.map(str::to_owned),
        });
        catalog.models.push(model);
    }
    let page = in_catalog(json!({"limit":2,"query":"   "}), &catalog);
    assert_eq!(page["next"], 2);
    assert_eq!(page["total"], 6);
    assert_eq!(page["providers"][0]["name"], "Vercel AI Gateway");
    assert_eq!(page["providers"][0]["models"][0]["id"], "vercel/free");
    assert_eq!(page["providers"][0]["models"][1]["name"], "Équipe Pro");
    assert_eq!(page["providers"][0]["models"][1]["family"], "alpha");
    assert_eq!(page["providers"][0]["models"][1]["released"], "2025-03-01");
    let rest = in_catalog(json!({"offset":2}), &catalog);
    assert_eq!(rest["providers"][0]["models"][0]["name"], "Tiny");
    assert_eq!(rest["providers"][0]["models"][1]["name"], "legacy");
    assert!(rest["providers"][0]["models"][1].get("released").is_none());
    assert_eq!(rest["providers"][1]["id"], "anthropic");
    assert_eq!(rest["providers"][2]["models"][0]["id"], "fireworks/same");
    assert!(rest["next"].is_null());
    let search = in_catalog(
        json!({"provider":"VeRcEL AI gateway","query":"gateway ÉQUIPE cargo"}),
        &catalog,
    );
    assert_eq!(search["total"], 1);
    assert_eq!(search["providers"][0]["models"][0]["id"], "vercel/classic");
    assert_eq!(in_catalog(json!({"query":"alpha"}), &catalog)["total"], 4);
    assert_eq!(in_catalog(json!({"all":true}), &catalog)["total"], 7);
    assert_eq!(
        in_catalog(
            json!({"provider":"Vercel AI Gateway","all":true,"offset":2,"limit":1}),
            &catalog
        )["providers"][0]["models"][0]["id"],
        "vercel/classic"
    );
}

#[test]
fn gpt_54_mini_is_a_distinct_openai_chat_choice_with_only_supported_variants() {
    use crate::runtime::model_choice::{resolve, Variant};

    let catalog = load_model_catalog(None).unwrap();
    let page = in_catalog(json!({"provider":"OpenAI", "query":"5.4 mini"}), &catalog);
    assert_eq!(page["total"], 1);
    let row = &page["providers"][0]["models"][0];
    assert_eq!(row["id"], "openai/gpt-5.4-mini");
    assert_eq!(row["name"], "GPT-5.4 mini");
    assert_eq!(row["max_output"], 128_000);
    assert_eq!(row["context_window"], 400_000);
    assert_eq!(row["max_input"], 272_000);
    assert_eq!(row["cost"], json!({"input":0.75,"output":4.5}));
    assert_eq!(row["variants"], json!(["low", "medium", "high", "xhigh"]));
    assert!(matches!(resolve(&catalog, "openai/gpt-5.4-mini#default"),
        Ok((id, Some(Variant(None)))) if id == "gpt-5.4-mini"));
    for suffix in ["low", "medium", "high", "xhigh"] {
        assert!(
            matches!(resolve(&catalog, &format!("openai/gpt-5.4-mini#{suffix}")),
            Ok((id, Some(Variant(Some(level))))) if id == "gpt-5.4-mini" && level.as_str() == suffix)
        );
    }
    for suffix in ["minimal", "max", "persistent"] {
        assert!(resolve(&catalog, &format!("gpt-5.4-mini#{suffix}")).is_err());
    }
    assert!(resolve(&catalog, "openrouter/gpt-5.4-mini").is_err());
}

#[test]
fn ministral_is_pinned_and_has_no_inherited_mistral_efforts() {
    use crate::runtime::model_choice::{resolve, Variant};
    let catalog = load_model_catalog(None).unwrap();
    let page = in_catalog(
        json!({"provider":"mistral","query":"ministral 8B"}),
        &catalog,
    );
    assert_eq!(page["total"], 1);
    let row = &page["providers"][0]["models"][0];
    assert_eq!(row["id"], "mistral/ministral-8b-2512");
    assert_eq!(row["name"], "Ministral 3 8B");
    assert_eq!(row["cost"], json!({"input":0.15,"output":0.15}));
    assert_eq!(row["variants"], json!([]));
    assert_eq!(row["input_media"]["pdf"], "parsed");
    assert_eq!(row["context_window"], 262_144);
    assert_eq!(row["max_output"], 262_144);
    assert!(
        matches!(resolve(&catalog, "mistral/ministral-8b-2512#default"),
        Ok((id,Some(Variant(None)))) if id == "ministral-8b-2512")
    );
    assert!(resolve(&catalog, "ministral-8b-2512#high").is_err());
    assert!(resolve(&catalog, "mistral/ministral-8b-latest").is_err());
    assert!(resolve(&catalog, "openai/ministral-8b-2512").is_err());
}

#[test]
fn gateway_variants_match_explicit_chat_selection_and_keep_default_separate() {
    use crate::runtime::model_choice::{resolve, Variant};

    let catalog = load_model_catalog(None).unwrap();
    let sparse = &["low", "high", "max"][..];
    let full = &["minimal", "low", "medium", "high", "xhigh", "max"][..];
    for (provider, id, cap, levels) in [
        ("openrouter", "openrouter/free", 8_000, &[][..]),
        ("openrouter", "z-ai/glm-5.3:free", 131_072, sparse),
        (
            "openrouter",
            "deepseek/deepseek-v4.1-flash-1214",
            393_216,
            sparse,
        ),
        (
            "fireworks",
            "accounts/fireworks/models/inkling-2-small",
            262_144,
            full,
        ),
    ] {
        let reference = format!("{provider}/{id}");
        let page = in_catalog(json!({"provider":provider, "query":id}), &catalog);
        assert_eq!(page["total"], 1, "{reference}");
        let row = &page["providers"][0]["models"][0];
        assert_eq!(row["id"], reference);
        assert_eq!(row["max_output"], cap);
        assert_eq!(row["variants"], json!(levels));
        assert!(matches!(resolve(&catalog, id), Ok((name, None)) if name == id));
        assert!(matches!(resolve(&catalog, &format!("{reference}#default")),
            Ok((name, Some(Variant(None)))) if name == id));
        for level in full.iter().copied().chain(["persistent"]) {
            let choice = format!("{reference}#{level}");
            let selected = resolve(&catalog, &choice);
            if levels.contains(&level) {
                assert!(
                    matches!(selected,
                        Ok((name, Some(Variant(Some(value))))) if name == id && value.as_str() == level
                    ),
                    "{choice}"
                );
            } else {
                assert!(selected.is_err(), "{choice}");
            }
        }
    }
}

#[test]
fn known_free_pricing_and_tool_support_are_not_inferred_for_an_alias() {
    let mut catalog = load_model_catalog(None).unwrap();
    let index = catalog
        .models
        .iter()
        .position(|m| m.id == "openrouter/free")
        .unwrap();
    catalog.models[index].supports_tools = Some(false);
    let args = json!({"provider":"openrouter","query":"openrouter/free"});
    let direct = in_catalog(args.clone(), &catalog);
    let model = &direct["providers"][0]["models"][0];
    assert_eq!(model["cost"], json!({"input":0.0,"output":0.0}));
    assert_eq!(model["supports_tools"], false);
    assert_eq!(model["name"], "Free Models Router");
    let provider = catalog
        .providers
        .iter_mut()
        .find(|p| p.id == "openrouter")
        .unwrap();
    provider
        .model_aliases
        .insert("openrouter/free".into(), "private/id".into());
    let alias = in_catalog(args, &catalog);
    assert_eq!(
        alias["providers"][0]["models"][0]["cost"],
        json!({"input":null,"output":null})
    );
    assert!(!alias.to_string().contains("private/id"));
}

#[test]
fn google_decisions_list_only_the_current_family_and_search_prior_versions() {
    let catalog = load_model_catalog(None).unwrap();
    let model = catalog.model("gemini-4-neon").unwrap();
    let routes = vec![(format!("google/{}", model.id), model)];
    let results = |search: Value, enabled: bool, connected: bool| {
        let input = Search::parse(search).unwrap();
        let output = input
            .page(
                if connected { routes.clone() } else { vec![] },
                enabled,
                &catalog,
                "google",
            )
            .unwrap();
        let page: Value = serde_json::from_str(&output.content).unwrap();
        assert_eq!(output.metadata["total"], page["total"]);
        assert_eq!(output.metadata["next"], page["next"]);
        page
    };
    let search = json!({"type":"decision"});
    assert_eq!(results(search.clone(), false, true)["total"], 0);
    assert_eq!(results(search.clone(), true, false)["total"], 0);
    let current = results(search, true, true);
    assert_eq!(current["total"], 1);
    assert_eq!(current["providers"][0]["id"], "google");
    let row = &current["providers"][0]["models"][0];
    assert_eq!(row["id"], "google/gemini-decision-2");
    assert_eq!(row["family"], "gemini-decision");
    assert_eq!(row["released"], "2026-12-15");
    assert_eq!(row["cost"], json!({"input":0.1,"output":0.0}));
    assert_eq!(row["variants"], json!([]));
    let page = results(json!({"type":"decision","all":true,"limit":1}), true, true);
    assert_eq!(page["total"], 2);
    assert_eq!(page["next"], 1);
    for query in [
        json!({"type":"decision","offset":1,"all":true,"limit":1}),
        json!({"type":"decision","query":"decision-1","provider":"GooGle"}),
        json!({"type":"decision","query":"GEMINI 1"}),
    ] {
        let page = results(query, true, true);
        assert_eq!(
            page["providers"][0]["models"][0]["id"],
            "google/gemini-decision-1"
        );
        assert!(page["next"].is_null());
    }
    assert_eq!(
        results(json!({"type":"decision","provider":"openai"}), true, true)["total"],
        0
    );
    assert_eq!(
        results(json!({"type":"chat","query":"gemini-decision"}), true, true)["total"],
        0
    );
    assert_eq!(results(json!({"all":true}), true, true)["total"], 1);
}
