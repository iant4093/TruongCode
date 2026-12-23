use super::*;
use opencode_core::agent::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
use serde_json::json;

#[path = "tests/google.rs"]
mod gemini;
mod http;

const KEY: &str = "sk-test-only-classify";
const PRIVATE: &str = "SYNTHETIC_EVIDENCE";
const RAW: &str = "PRIVATE_PROVIDER_ECHO";

fn question(name: &str) -> Value {
    json!({"type":"predicate","name":name,"instructions":"Is this reproducible?"})
}

fn example() -> Value {
    json!({"input":PRIVATE,"questions":[question("bug")]})
}

fn decision() -> Value {
    json!({
        "model":MODEL, "answers":[{"name":"bug","type":"predicate","probability":0.82}],
        "usage":{"input_tokens":22,"output_tokens":5,"total_tokens":27,
            "input_tokens_details":{"cached_tokens":4,"cache_write_tokens":2},
            "output_tokens_details":{"reasoning_tokens":3}}
    })
}

fn batch() -> Value {
    json!({"input":PRIVATE,"questions":[
        question("bug"),
        {"type":"choice","name":"bucket","instructions":"Which option?",
            "choices":[{"value":true},{"value":"true"},{"value":7.0}]},
        {"type":"score","name":"severity","instructions":"How severe?",
            "levels":[{"label":"minor"},{"label":"major","description":"No workaround"}]},
        question("other")
    ]})
}

fn answers() -> Value {
    json!({"model":MODEL,"answers":[
        {"name":"bug","type":"predicate","probability":0.2},
        {"name":"bucket","type":"choice","choice":true,"confidence":0.72,
            "probabilities":[{"value":"true","probability":0.18},{"value":true,"probability":0.77},
                            {"value":"7","probability":0.05}]},
        {"name":"severity","type":"score","score":0.79,"confidence":0.66,
            "probabilities":[{"label":"minor","value":0,"probability":0.21},{"label":"major","value":1,"probability":0.79}]},
        {"name":"other","type":"refusal","message":RAW}
    ]})
}

fn decode(args: Value, body: Value) -> Result<ToolOutput, ToolError> {
    let request = input::prepare(args).unwrap();
    output::read(&serde_json::to_vec(&body).unwrap(), &request.questions)
}

#[test]
fn definition_is_read_only_paid_and_key_free() {
    let tool = ClassifyTool::new(KEY.into());
    assert!(tool.is_read_only());
    assert_eq!(tool.name(), "classify");
    assert_eq!(tool.name(), tool.definition().name);
    assert!(tool.definition().description.contains("paid OpenAI"));
    assert_eq!(tool.permission_action(), Some(PermissionAction::Subagent));
    assert!(!format!("{tool:?} {:?}", tool.definition()).contains(KEY));
    assert!(tool.authorization().unwrap().is_sensitive());
    for bad in ["", " ", "Public", "a b", "a\nb", "x\r\ny"] {
        assert!(ClassifyTool::new(bad.into()).authorization().is_err());
    }
    let (url, secure, timeout) = tool.destination();
    assert_eq!(url, "https://api.openai.com/v1/decisions");
    assert!(secure);
    assert_eq!(timeout, Duration::from_secs(60));
}

#[test]
fn request_preserves_evidence_and_typed_choices_without_native_overrides() {
    let mut args = batch();
    args["model"] = json!(REFERENCE);
    args["questions"][0]["criteria"] = json!({"true":"steps given","false":"no steps"});
    args["input"] = json!([
        {"type":"text","text":"Observation"},
        {"type":"json","value":{"id":6}},
        {"type":"json","value":[{"obj":true}]},
        {"type":"json","value":[1,"mixed"]},
        {"type":"json","value":null}
    ]);
    let request = input::prepare(args).unwrap();
    let wire: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(wire.as_object().unwrap().len(), 3);
    assert_eq!(wire["model"], "gpt-6-luna");
    assert_eq!(
        wire["input"],
        json!([{"role":"user","content":[
            {"type":"input_text","text":"Observation"},
            {"type":"input_json","data":{"id":6}},
            {"type":"input_json","data":[{"obj":true}]},
            {"type":"input_text","text":"[1,\"mixed\"]"},
            {"type":"input_text","text":"null"}
        ]}])
    );
    let first = &wire["questions"][0];
    assert!(first.get("criteria").is_none());
    assert!(first["instructions"]
        .as_str()
        .unwrap()
        .contains("True means steps given"));
    assert!(first["instructions"]
        .as_str()
        .unwrap()
        .contains("False means no steps"));
    assert_eq!(
        wire["questions"][1]["choices"],
        json!([
            {"value":true,"description":""},{"value":"true","description":""},{"value":"7","description":""}
        ])
    );
    assert_eq!(
        wire["questions"][2]["levels"][1]["description"],
        "No workaround"
    );
    let direct = input::prepare(json!({"input":{"id":9},"questions":[question("x")]})).unwrap();
    let value: Value = serde_json::from_slice(&direct.body).unwrap();
    assert_eq!(
        value["input"][0]["content"][0],
        json!({"type":"input_json","data":{"id":9}})
    );
}

fn reject(args: Value) {
    let Err(error) = input::prepare(args) else {
        panic!("invalid arguments accepted");
    };
    assert!(matches!(error, ToolError::InvalidArguments(_)));
    assert!(!error.to_string().contains(PRIVATE));
}

#[test]
fn input_rejects_invalid_bytes_shapes_and_transport_overrides() {
    let at_limit = "é".repeat(128 * 1024);
    assert!(input::prepare(json!({"input":at_limit,"questions":[question("bug")]})).is_ok());
    reject(json!({"input":format!("{at_limit}a"),"questions":[question("bug")]}));
    let mut deep = json!(false);
    for _ in 0..33 {
        deep = json!({"x":deep});
    }
    for evidence in [
        json!(" "),
        json!([]),
        json!(true),
        json!("x".repeat(256 * 1024 + 1)),
        json!([{"type":"image","url":"https://example.invalid"}]),
        json!({"type":"input_file","file_id":PRIVATE}),
        json!([{"type":"text","text":PRIVATE,"url":"file:///anything"}]),
        json!([{"type":"json"}]),
        json!(vec![json!({"type":"text","text":"ok"}); 129]),
        json!({"items":vec![1;10_001]}),
        deep,
    ] {
        reject(json!({"input":evidence,"questions":[question("x")]}));
    }
    for key in [
        "url",
        "endpoint",
        "model",
        "key",
        "headers",
        "prompt_cache_key",
        "provider",
        "role",
        "native",
    ] {
        let mut args = example();
        args[key] = json!(PRIVATE);
        reject(args);
    }
    reject(json!({"input":PRIVATE,"questions":vec![question("bug");401]}));
    reject(json!({"input":PRIVATE,"questions":[]}));
    reject(json!({"input":PRIVATE,"questions":[question("bug"),question("bug")]}));
    for name in [
        "",
        " x",
        "bad\nname",
        "__proto__",
        "constructor",
        &"z".repeat(65),
    ] {
        reject(json!({"input":PRIVATE,"questions":[question(name)]}));
    }
}

#[test]
fn questions_reject_invalid_levels_choices_criteria_and_duplicates() {
    for choices in [
        json!([{"value":"one"}]),
        json!([{"value":"1"},{"value":1.0}]),
        json!([{"value":null},{"value":"a"}]),
        json!([{"value":true},{"value":"a\nb"}]),
        json!([{"value":true,"description":2},{"value":"b"}]),
        json!(vec![json!({"value":true}); 256]),
    ] {
        let mut args = batch();
        args["questions"][1]["choices"] = choices;
        reject(args);
    }
    for levels in [
        json!([{"label":"one"}]),
        json!([{"label":"one"},{"label":"one"}]),
        json!([{"label":"one"},{"label":1}]),
        json!(vec![json!({"label":"one"}); 11]),
    ] {
        let mut args = batch();
        args["questions"][2]["levels"] = levels;
        reject(args);
    }
    for criteria in [json!(true), json!({"yes":"true"}), json!({"false":null})] {
        let mut args = example();
        args["questions"][0]["criteria"] = criteria;
        reject(args);
    }
}

#[test]
fn compact_answers_report_calibrated_estimates_and_safe_refusals() {
    let result = decode(batch(), answers()).unwrap();
    let lines = result.content.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0], "bug: false 0.8000");
    assert_eq!(
        lines[1],
        r#"bucket: true (confidence 0.7200) [true 0.7700, "true" 0.1800]"#
    );
    assert_eq!(
        lines[2],
        r#"severity: 0.7900 (confidence 0.6600) ["major" 0.7900, "minor" 0.2100]"#
    );
    assert_eq!(lines[3], "other: error refusal");
    assert!(!format!("{result:?}").contains(RAW));
    assert!(!format!("{result:?}").contains(PRIVATE));
    assert!(result.metadata.get("tokens").is_none());
    let mut empty = answers();
    empty["answers"][1]["probabilities"] = json!([]);
    assert!(decode(batch(), empty)
        .unwrap()
        .content
        .contains("bucket: true (confidence 0.7200)\n"));
}

#[test]
fn provider_must_answer_questions_by_name_type_and_order() {
    let mut changed = answers();
    changed["answers"].as_array_mut().unwrap().swap(0, 1);
    assert!(decode(batch(), changed).is_err());
    for (pointer, value) in [
        ("/model", json!("wrong")),
        ("/answers", json!([])),
        ("/answers/0/type", json!("choice")),
        ("/answers/0/name", json!("unknown")),
        ("/answers/0/probability", json!(1.01)),
        ("/answers/1/confidence", json!(-0.1)),
        ("/answers/1/choice", json!(7)),
        ("/answers/1/probabilities/0/value", json!(true)),
        ("/answers/1/probabilities/1/probability", json!(0.01)),
        ("/answers/2/score", json!(1.5)),
        ("/answers/2/probabilities/1/value", json!(2)),
        ("/answers/2/probabilities/1/label", json!(RAW)),
        ("/answers/3/name", json!(null)),
    ] {
        let mut bad = answers();
        *bad.pointer_mut(pointer).unwrap() = value;
        let failure = decode(batch(), bad).unwrap_err().to_string();
        assert!(!failure.contains(RAW));
    }
}

#[test]
fn verified_token_counts_cannot_carry_provider_text_or_exceed_totals() {
    let mut body = decision();
    body["usage"]["provider_notes"] = json!(RAW);
    body["usage"]["input_tokens_details"]["input"] = json!(PRIVATE);
    let result = decode(example(), body).unwrap();
    assert_eq!(
        result.metadata["tokens"],
        json!({"input_tokens":22,"output_tokens":5,"total_tokens":27,
        "cached_tokens":4,"cache_write_tokens":2,"reasoning_tokens":3})
    );
    assert_eq!(result.metadata["model"], REFERENCE);
    for (pointer, value) in [
        ("/usage", json!(null)),
        ("/usage/input_tokens", json!(0.5)),
        ("/usage/output_tokens", json!(-1)),
        ("/usage/total_tokens", json!(100)),
        ("/usage/input_tokens", json!(2_147_483_648_u64)),
        ("/usage/input_tokens_details/cached_tokens", json!(21)),
        ("/usage/output_tokens_details/reasoning_tokens", json!(7)),
    ] {
        let mut bad = decision();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(decode(example(), bad).is_err());
    }
}

#[test]
fn batch_budget_preserves_every_primary_answer() {
    let mut questions = Vec::new();
    let mut answers = Vec::new();
    let label = "a".repeat(128);
    for i in 0..400 {
        let name = format!("q{i}");
        questions.push(
            json!({"type":"score","name":name,"instructions":"Rank this.",
            "levels":[{"label":label},{"label":"b"}]}),
        );
        answers.push(json!({"name":name,"type":"score","score":0.2,"confidence":0.7,
            "probabilities":[{"label":label,"value":0,"probability":0.8},{"label":"b","value":1,"probability":0.2}]}));
    }
    let output = decode(
        json!({"input":PRIVATE,"questions":questions}),
        json!({"model":MODEL,"answers":answers}),
    )
    .unwrap();
    assert!(output.content.len() <= MAX_TOOL_OUTPUT_BYTES);
    assert!(output.content.lines().count() <= MAX_TOOL_OUTPUT_LINES);
    assert_eq!(output.content.matches("(confidence").count(), 400);
    assert!(output.content.contains("q399: 0.2000"));
    assert_eq!(output.metadata["compact"], true);
}
