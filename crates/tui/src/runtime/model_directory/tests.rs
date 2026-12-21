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
