//! Exercise the policy through real adapters without sending a request.
use opencode_core::agent::{AutoCompaction, CompactionBudget, CompactionBuffer};
use opencode_core::{ModelSpec, Provider};
use opencode_providers::{
    anthropic::{AnthropicConfig, AnthropicProvider},
    openai_compat::{OpenAiCompatConfig, OpenAiCompatProvider},
};
use serde_json::json;

fn provider(id: &str, base_url: &str) -> OpenAiCompatProvider {
    OpenAiCompatProvider::new(OpenAiCompatConfig {
        api_key: "unused".into(),
        base_url: base_url.into(),
    })
    .with_provider_id(id)
}

fn model(provider: &str, id: &str) -> ModelSpec {
    serde_json::from_value(json!({
        "provider":provider,"id":id,"context_window":1_050_000,
        "max_input":922_000,"max_output":128_000,
        "input_cost_per_mtok":1.0,"output_cost_per_mtok":5.0
    }))
    .unwrap()
}

fn automatic(provider: &dyn Provider, model: &ModelSpec) -> (u32, u32) {
    let limit =
        CompactionBudget::for_model(model, provider, AutoCompaction::Metered, 0.8, None).unwrap();
    (limit.window, limit.trigger_tokens)
}

#[test]
fn working_window_follows_sol_and_terra_models_through_routers_and_deployments() {
    let proxy = provider("router", "http://127.0.0.1:9").with_model_aliases(
        &[
            ("deployment".into(), "openai.gpt-6.1-terra".into()),
            ("old".into(), "gateway/gpt-6-sol".into()),
        ]
        .into(),
    );
    let other = AnthropicProvider::new(AnthropicConfig::new("http://127.0.0.1:9", "unused"));
    assert!(!proxy.uses_direct_pricing("openai"));
    for id in [
        "gpt-6.1-terra",
        "openai/gpt-6.2-sol",
        "gpt-6.1-sol-fast",
        "openai.gpt-6.1-terra",
        "gpt-6.10-sol",
        "gpt-7-terra",
        "a/b/gpt-10.2-sol:low-cost",
    ] {
        let entry = model("router", id);
        assert_eq!(automatic(&proxy, &entry), (500_000, 400_000), "{id}");
        assert_eq!(automatic(&other, &entry), (500_000, 400_000), "{id}");
    }
    let mut alias = model("router", "deployment");
    alias.input_cost_per_mtok = 0.0;
    alias.output_cost_per_mtok = 0.0;
    assert_eq!(automatic(&proxy, &alias), (500_000, 400_000));
    assert_eq!(alias.max_output, 128_000);
    assert_eq!(alias.input_window(), 922_000);
    for id in [
        "old",
        "gpt-6-sol",
        "gpt-6.0-terra",
        "gpt-5.6-sol",
        "gpt-6.3-astra",
        "gpt-7",
        "my-gpt-6.1-terra",
        "router/gpt-6.1-solar",
        "gpt-6.1-terraform",
        "gpt-7-sol_v2",
        "gpt-6.1.1-sol",
        "gpt-+7-sol",
        "gpt-7.-sol",
        "gpt-7.1-terracotta",
    ] {
        assert_eq!(proxy.preferred_compaction_window(id), None, "{id}");
        assert_eq!(
            automatic(&proxy, &model("router", id)),
            (922_000, 737_600),
            "{id}"
        );
    }
}

#[test]
fn preferred_working_window_respects_explicit_configuration_and_smaller_inputs() {
    let direct = provider("openai", "https://api.openai.com/v1");
    assert!(direct.uses_direct_pricing("openai"));
    for id in ["gpt-6.1-terra", "gpt-6.2-sol"] {
        let mut model = model("openai", id);
        assert_eq!(automatic(&direct, &model), (500_000, 400_000));
        let budget = |mode, threshold, buffer| {
            CompactionBudget::for_model(&model, &direct, mode, threshold, buffer)
                .map(|budget| (budget.window, budget.trigger_tokens))
        };
        assert_eq!(budget(AutoCompaction::Manual, 0.8, None), None);
        assert_eq!(
            budget(AutoCompaction::FullContext, 0.8, None),
            Some((922_000, 737_600))
        );
        assert_eq!(
            budget(AutoCompaction::Metered, 0.5, None),
            Some((922_000, 461_000))
        );
        assert_eq!(
            budget(
                AutoCompaction::Metered,
                0.8,
                Some(CompactionBuffer::Tokens(10_000))
            ),
            Some((922_000, 912_000))
        );
        model.max_input = std::num::NonZeroU32::new(300_000);
        assert_eq!(automatic(&direct, &model), (300_000, 240_000));
        model.context_window = 125_000;
        assert_eq!(automatic(&direct, &model), (125_000, 100_000));
    }
    for id in ["gpt-6.3-astra", "gpt-6-sol", "gpt-6-luna"] {
        assert_eq!(automatic(&direct, &model("openai", id)), (272_000, 217_600));
    }
}
