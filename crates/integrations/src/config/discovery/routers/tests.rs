use super::super::{models::Collector, Preview, Source};
use serde_json::{json, Value};

const VERCEL: &str = "https://ai-gateway.vercel.sh/v1";
const OPENROUTER: &str = "https://openrouter.ai/api/v1";

fn preview(base: &str, source: Source, rows: Vec<Value>) -> Preview {
    let mut collector = Collector::for_base(base);
    for row in rows {
        collector.add(row, source, "fake-private-key");
    }
    collector.finish(source).unwrap()
}

fn language() -> Value {
    json!({
        "id":"vendor/model",
        "type":"language",
        "modalities":{"input":["text","pdf","image"],"output":["text"]},
        "context_window":1048576,
        "max_tokens":262144,
        "supported_parameters":["tools","reasoning"],
        "pricing":{"input":"0.00000025","output":"0.000002","varies_by_provider":true},
        "description":"fake-private-key",
        "url":"https://private.invalid/"
    })
}

#[test]
fn vercel_projects_only_public_language_fields_for_direct_lists() {
    for suffix in ["", "/", "/chat/completions/", "/responses"] {
        for source in [Source::Models, Source::Fallback] {
            let mut redacted = language();
            redacted["id"] = json!("vendor/fake-private-key");
            let result = preview(
                &format!("{VERCEL}{suffix}"),
                source,
                vec![language(), redacted],
            );
            assert_eq!((result.models.len(), result.omitted), (1, 1));
            let model = &result.models[0];
            assert_eq!(model.id, "vendor/model");
            assert_eq!(
                (model.context_window, model.max_input, model.max_output),
                (Some(1_048_576), None, Some(262_144))
            );
            assert_eq!(
                (model.input_cost_per_mtok, model.output_cost_per_mtok),
                (Some(0.25), Some(2.0))
            );
            assert_eq!(
                (model.vision, model.pdf, model.tools, model.reasoning),
                (Some(true), Some(true), Some(true), Some(true))
            );
            assert_eq!(model.efforts, None);
            let serialized = serde_json::to_string(&result).unwrap();
            assert!(!serialized.contains("private") && !serialized.contains("://"));
        }
    }
}

#[test]
fn vercel_refuses_non_language_aliases_and_incomplete_modalities() {
    for (key, value) in [
        ("type", json!("realtime")),
        ("type", json!("evaluation")),
        ("type", json!("unknown")),
        ("type", Value::Null),
        ("modalities", json!({"input":["audio"],"output":["text"]})),
        ("modalities", json!({"input":["text"],"output":["video"]})),
        ("modalities", json!({"input":["text"]})),
    ] {
        let mut other = language();
        other[key] = value;
        let result = preview(VERCEL, Source::Models, vec![language(), other, language()]);
        assert!(result.models.is_empty());
        assert_eq!(result.omitted, 3);
    }
}

#[test]
fn vercel_duplicate_routes_keep_only_shared_capabilities_and_unambiguous_prices() {
    let mut alt = language();
    alt["pricing"] = json!({"input":"NaN","output":-1});
    alt["modalities"]["input"] = json!(["text", "image"]);
    alt["supports_vision"] = json!(false);
    alt["context_window"] = json!(8000);
    alt["max_tokens"] = json!(10000);
    let result = preview(VERCEL, Source::Models, vec![alt, language()]);
    assert_eq!(result.models.len(), 1);
    let model = &result.models[0];
    assert_eq!(
        (model.input_cost_per_mtok, model.output_cost_per_mtok),
        (None, None)
    );
    assert_eq!(
        (model.context_window, model.max_output),
        (Some(8000), Some(8000))
    );
    assert_eq!((model.vision, model.pdf), (Some(false), Some(false)));
}

#[test]
fn compatible_endpoint_cannot_claim_another_routers_semantics() {
    for base in [
        "https://other.invalid/v1",
        "https://ai-gateway.vercel.sh/v1//",
        "https://ai-gateway.vercel.sh.invalid/v1",
        "https://ai-gateway.vercel.sh/v1/responses/chat/completions",
    ] {
        let result = preview(base, Source::Models, vec![language()]);
        let model = &result.models[0];
        assert_eq!(
            (
                model.context_window,
                model.max_output,
                model.vision,
                model.pdf
            ),
            (None, None, None, None)
        );
        assert_eq!(
            (model.input_cost_per_mtok, model.output_cost_per_mtok),
            (None, None)
        );
    }
    let result = preview(
        VERCEL,
        Source::ModelInfo,
        vec![json!({"model_name":"alias","model_info":language()})],
    );
    assert_eq!(result.models[0].context_window, None);
}

#[test]
fn openrouter_intersects_model_and_serving_provider_caps_on_the_original_endpoint_only() {
    let row = json!({"id":"vendor/model","context_length":1048576,"max_output_tokens":65536,
        "top_provider":{"context_length":1000000,"max_completion_tokens":32768}});
    for (base, expected) in [
        (OPENROUTER, (Some(1_000_000), Some(32_768))),
        (
            "https://openrouter.ai/api/v1/chat/completions",
            (Some(1_000_000), Some(32_768)),
        ),
        ("https://proxy.invalid/v1", (Some(1_048_576), Some(65_536))),
    ] {
        let result = preview(base, Source::Models, vec![row.clone()]);
        let model = &result.models[0];
        assert_eq!((model.context_window, model.max_output), expected);
    }
}

#[test]
fn public_model_preview_omits_expiring_and_retired_routes_even_with_active_duplicates() {
    for base in [VERCEL, OPENROUTER] {
        for (name, value) in [
            ("expiration_date", json!("2026-01-01")),
            ("status", json!("retired")),
            ("deprecated", json!(true)),
        ] {
            let mut row = language();
            row[name] = value;
            let result = preview(
                base,
                Source::Models,
                vec![language(), row.clone(), language()],
            );
            assert!(result.models.is_empty());
            assert_eq!(result.omitted, 3);
            assert_eq!(
                preview("https://other.invalid/v1", Source::Models, vec![row])
                    .models
                    .len(),
                1
            );
        }
    }
}
