use super::*;

fn questions() -> Value {
    let mut data = batch();
    data["questions"][0]["criteria"] = json!({"true":"reproducible","false":"observation only"});
    data["questions"][1]["choices"] =
        json!([{"value":true},{"value":"other","description":"Neither"},{"value":7}]);
    data
}

fn reply() -> Value {
    json!({
        "answers":{
            "other":{"type":"noul","noul":0.002,"confidence":0.998},
            "bug":{"type":"noul","noul":0.7,"echo":RAW},
            "severity":{"type":"score","score":0.8,"confidence":0.7,
               "legend":{"0":RAW},"probabilities":{"1":0.8,"0":0.2}},
            "bucket":{"type":"choice","choice":"true","confidence":0.9,
               "probabilities":{"true":0.9,"other":0.065,"7":0.035}}
        },
        "usage":{"total_input_tokens":234,"total_output_tokens":0,"total_tokens":234,"raw":PRIVATE},
        "notes":RAW
    })
}

fn decode_google(reply: Value) -> Result<ToolOutput, ToolError> {
    let request = google::prepare(questions())?;
    google::read(
        &serde_json::to_vec(&reply).unwrap(),
        &request.questions,
        request.google.unwrap(),
    )
}

#[test]
fn google_has_fixed_credentials_endpoint_schema_and_a_separate_model_list() {
    let tool = ClassifyTool::google(KEY.into());
    assert!(tool.is_read_only());
    assert_eq!(tool.name(), "classify");
    assert_eq!(tool.permission_action(), Some(PermissionAction::Subagent));
    assert_eq!(
        tool.destination(),
        (
            "https://generativelanguage.googleapis.com/v1beta/decisions".into(),
            true,
            TIMEOUT
        )
    );
    assert!(tool.authorization().unwrap().is_sensitive());
    assert_eq!(tool.authorization().unwrap().as_bytes(), KEY.as_bytes());
    for invalid in ["", " ", "PUBLIC", "a b", "a\nb", "x\r\ny"] {
        assert!(ClassifyTool::google(invalid.into())
            .authorization()
            .is_err());
    }
    let schema = google::schema();
    assert_eq!(
        schema["properties"]["model"]["enum"],
        json!(["google/gemini-decision-2", "google/gemini-decision-1"])
    );
    for option in schema["properties"]["questions"]["items"]["anyOf"]
        .as_array()
        .unwrap()
    {
        assert_eq!(
            option["properties"]["name"]["pattern"],
            "^[A-Za-z0-9_-]{1,64}$"
        );
    }
    let description = format!("{tool:?} {:?}", tool.definition());
    assert!(!description.contains(KEY));
    assert!(!description.contains(REFERENCE));
    assert!(description.contains("paid Google"));
}

#[test]
fn google_sends_text_only_and_keeps_named_criteria_and_typed_choices() {
    let mut data = questions();
    let inert = json!({"type":"image","uri":"https://example.invalid/private"});
    data["input"] = json!([{"type":"text","text":PRIVATE},{"type":"json","value":inert}]);
    let request = google::prepare(data.clone()).unwrap();
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(
        body,
        json!({
            "model":"gemini-decision-2","input":format!("{PRIVATE}\n{inert}"),
            "questions":{
                "bug":{"type":"noul","instructions":"Is this reproducible?","criteria":{"true_description":"reproducible","false_description":"observation only"}},
                "bucket":{"type":"choice","instructions":"Which option?","criteria":{"true":"","other":"Neither","7":""}},
                "severity":{"type":"score","instructions":"How severe?","criteria":["minor","major: No workaround"]},
                "other":{"type":"noul","instructions":"Is this reproducible?"}
            }
        })
    );
    data["model"] = json!("google/gemini-decision-1");
    data["input"] = json!({"observations":[1,2]});
    let request = google::prepare(data.clone()).unwrap();
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["model"], "gemini-decision-1");
    assert_eq!(body["input"], r#"{"observations":[1,2]}"#);
    assert_eq!(
        request.google.unwrap().target(),
        "classify:google/gemini-decision-1"
    );
    assert!(input::prepare(data).is_err());
}

#[test]
fn google_rejects_ambiguous_keys_unknown_models_and_native_overrides() {
    let bad = |data: Value| {
        let Err(err) = google::prepare(data) else {
            panic!("unexpected request")
        };
        assert!(matches!(err, ToolError::InvalidArguments(_)));
        assert!(!err.to_string().contains(PRIVATE));
    };
    bad(batch());
    for invalid in [
        json!(REFERENCE),
        json!("gemini-decision-1"),
        json!("google/gemini-decision-3"),
        Value::Null,
    ] {
        let mut data = example();
        data["model"] = invalid;
        bad(data);
    }
    for key in ["url", "base_url", "key", "headers", "native", "timeout"] {
        let mut data = example();
        data[key] = json!(PRIVATE);
        bad(data);
    }
    for key in ["dot.name", "constructor", "#", ""] {
        let mut data = example();
        data["questions"][0]["name"] = json!(key);
        bad(data);
    }
    for key in [
        " long",
        "long ",
        "key\u{a0}word",
        "true",
        "7",
        "__proto__",
        &"x".repeat(129),
    ] {
        let mut data = questions();
        data["questions"][1]["choices"][1]["value"] = json!(key);
        bad(data);
    }
    let mut data = questions();
    data["questions"][1]["choices"][1]["value"] = json!("x".repeat(128));
    assert!(google::prepare(data).is_ok());
    bad(json!({"input":[{"type":"image","uri":PRIVATE}],"questions":[question("safe")]}));
    bad(json!({"input":"X".repeat(256*1024+1),"questions":[question("safe")]}));
}

#[test]
fn google_result_follows_question_order_and_never_copies_external_text() {
    let out = decode_google(reply()).unwrap();
    let lines = out.content.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0], "bug: true 0.7000");
    assert_eq!(lines[1], "bucket: true (confidence 0.9000) [true 0.9000]");
    assert_eq!(
        lines[2],
        "severity: 0.8000 (confidence 0.7000) [\"major\" 0.8000, \"minor\" 0.2000]"
    );
    assert_eq!(lines[3], "other: false 0.9980");
    assert_eq!(
        out.metadata,
        json!({"model":"google/gemini-decision-2","questions":4,"compact":false,
        "tokens":{"input_tokens":234,"output_tokens":0,"total_tokens":234}})
    );
    for secret in [PRIVATE, RAW, KEY] {
        assert!(!format!("{out:?}").contains(secret));
    }
}

#[test]
fn google_refuses_unmatched_names_invalid_confidence_and_provider_failures() {
    for (path, value) in [
        ("/answers/bug/type", json!("predicate")),
        ("/answers/bug/noul", json!(-0.01)),
        ("/answers/severity/score", json!(2)),
        ("/answers/severity/confidence", json!(1.001)),
        ("/answers/severity/probabilities", json!({"1":0.8,"2":0.2})),
        ("/answers/bucket/choice", json!(RAW)),
        ("/answers/bucket/probabilities/7", json!(0.9)),
        ("/usage/total_tokens", json!(1000)),
        ("/usage/total_input_tokens", json!(RAW)),
    ] {
        let mut data = reply();
        *data.pointer_mut(path).unwrap() = value;
        let err = decode_google(data).unwrap_err();
        assert!(err.to_string().contains("Google Decisions"));
        assert!(!err.to_string().contains(RAW));
    }
    let mut data = reply();
    data["answers"].as_object_mut().unwrap().remove("bug");
    assert!(decode_google(data.clone()).is_err());
    data["answers"]["extra"] = json!({"type":"noul","noul":0.4});
    assert!(decode_google(data).is_err());
    for key in ["model", "error"] {
        let mut data = reply();
        data[key] = json!(RAW);
        assert!(decode_google(data).is_err());
    }
}
