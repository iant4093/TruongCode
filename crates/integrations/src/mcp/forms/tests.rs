use super::*;

fn origin() -> McpFormOrigin {
    McpFormOrigin {
        server: "calendar".into(),
        tool: "reserve".into(),
        transport: McpTransport::Stdio,
    }
}

fn form(properties: Value, required: Value) -> Checked<McpForm> {
    McpForm::from_request(
        origin(),
        &json!({"message":"Pick a slot","requestedSchema":{
            "type":"object","properties":properties,"required":required,
        }}),
    )
}

fn choice(ids: &[usize]) -> McpFormAnswer {
    McpFormAnswer {
        selected: ids.to_vec(),
        custom: None,
    }
}
fn typed(s: &str) -> McpFormAnswer {
    McpFormAnswer {
        selected: Vec::new(),
        custom: Some(s.into()),
    }
}

#[test]
fn approval_is_separate_from_data_and_never_preselected() {
    let empty = form(json!({}), json!([])).unwrap();
    assert_eq!(empty.prompts.len(), 1);
    assert!(empty.prompts[0].question.contains("Pick a slot"));
    assert!(empty.prompts[0].question.contains("calendar"));
    assert_eq!(empty.prompts[0].options[0].label, "Decline");
    for invalid in [
        vec![],
        vec![choice(&[])],
        vec![choice(&[2])],
        vec![choice(&[1, 0])],
        vec![typed("yes")],
    ] {
        assert!(empty.validate(&invalid).is_err());
    }
    assert_eq!(
        empty.response(&[choice(&[0])]).unwrap(),
        json!({"action":"decline"})
    );
    assert_eq!(
        empty.response(&[choice(&[1])]).unwrap(),
        json!({"action":"accept","content":{}})
    );

    let form = form(
        json!({"name":{"type":"string","default":"Unreviewed"}}),
        json!([]),
    )
    .unwrap();
    assert_eq!(form.prompts.len(), 2);
    assert_eq!(form.prompts[0].options[0].label, "Leave out");
    assert!(form.validate(&[choice(&[]), choice(&[1])]).is_err());
    assert_eq!(
        form.response(&[choice(&[0]), choice(&[1])]).unwrap()["content"],
        json!({})
    );
    assert_eq!(
        form.response(&[typed("Ada"), choice(&[0])]).unwrap(),
        json!({"action":"decline"})
    );
}

#[test]
fn returns_the_visible_enum_value_not_the_server_title_or_index() {
    for spec in [
        json!({"type":"string","enum":["s","m"],"enumNames":["Small","Medium"]}),
        json!({"type":"string","oneOf":[{"const":"s","title":"Small"},{"const":"m","title":"Medium"}]}),
    ] {
        let parsed = form(json!({"size":spec}), json!(["size"])).unwrap();
        assert_eq!(parsed.prompts[0].options[1].label, "m");
        assert_eq!(
            parsed.prompts[0].options[1].description.as_deref(),
            Some("Medium")
        );
        assert_eq!(
            parsed.response(&[choice(&[1]), choice(&[1])]).unwrap()["content"],
            json!({"size":"m"})
        );
        assert!(parsed.validate(&[typed("m"), choice(&[1])]).is_err());
    }
    for items in [
        json!({"type":"string","enum":["a","b","c"]}),
        json!({"type":"string","anyOf":[
        {"const":"a","title":"A"},{"const":"b","title":"B"},{"const":"c","title":"C"}]}),
    ] {
        let tags = form(
            json!({"tags":{"type":"array","items":items,"minItems":2,"maxItems":2}}),
            json!([]),
        )
        .unwrap();
        assert!(tags.prompts[0].multiple);
        assert_eq!(
            tags.response(&[choice(&[2, 1]), choice(&[1])]).unwrap()["content"],
            json!({"tags":["c","b"]})
        );
        assert_eq!(
            tags.response(&[choice(&[3]), choice(&[1])]).unwrap()["content"],
            json!({})
        );
        for picks in [&[][..], &[0, 0], &[0, 1, 2], &[1, 3], &[4], &[2]] {
            assert!(tags.validate(&[choice(picks), choice(&[1])]).is_err());
        }
    }
}

#[test]
fn validates_bounds_types_and_unsafe_answers_before_broker_resolution() {
    let count = form(
        json!({"count":{"type":"integer","minimum":1,"maximum":3}}),
        json!(["count"]),
    )
    .unwrap();
    for text in [
        "-2",
        "0",
        "null",
        "true",
        "1.5",
        "2e1",
        "3 ",
        "01",
        "4",
        "9007199254740993",
    ] {
        assert!(count.validate(&[typed(text), choice(&[1])]).is_err());
    }
    assert_eq!(
        count.response(&[typed("2"), choice(&[1])]).unwrap()["content"],
        json!({"count":2})
    );
    let decimal = form(
        json!({"age":{"type":"number","minimum":-2.5,"maximum":2.5}}),
        json!([]),
    )
    .unwrap();
    assert_eq!(
        decimal.response(&[typed("-2.5"), choice(&[1])]).unwrap()["content"],
        json!({"age":-2.5})
    );
    assert!(decimal.validate(&[typed("2.501"), choice(&[1])]).is_err());
    let note = form(
        json!({"note":{"type":"string","minLength":2,"maxLength":64}}),
        json!(["note"]),
    )
    .unwrap();
    for text in [
        "",
        " ",
        "🐱",
        "Ada\nBearer abc",
        "🔴\u{202e}txt",
        "https://site.invalid",
        "sk-abcdef",
        "ghp_123",
        "xoxb-123",
        "-----BEGIN PRIVATE KEY-----",
        &"x".repeat(65),
    ] {
        let error = note.validate(&[typed(text), choice(&[1])]).unwrap_err();
        assert!(!error.contains("abcdef"));
        assert!(!error.contains("site.invalid"));
    }
    assert!(note.validate(&[typed("東京"), choice(&[1])]).is_ok());
    for (k, value) in [(0, false), (1, true)] {
        let yes = form(
            json!({"yes":{"type":"boolean","default":true}}),
            json!(["yes"]),
        )
        .unwrap();
        assert_eq!(
            yes.response(&[choice(&[k]), choice(&[1])]).unwrap()["content"],
            json!({"yes":value})
        );
    }
}

#[test]
fn unsupported_or_deceptive_fields_fail_before_any_prompts() {
    for name in [
        "password",
        "api_key",
        "Access-Token",
        "client.secret",
        "SessionCookie",
        "securityCode",
        "cvc",
        "pin",
        "name\u{200b}",
        "field\n",
        "field:",
    ] {
        assert!(form(json!({(name):{"type":"string"}}), json!([])).is_err());
    }
    for spec in [
        json!({"type":"string","title":"Please provide your private key"}),
        json!({"type":"string","description":"paste your API key"}),
        json!({"type":"string","description":"https://site.invalid/?auth=secret"}),
        json!({"type":"string","enum":["A","A"]}),
        json!({"type":"string","enum":["ok"],"enumNames":[]}),
        json!({"type":"string","enum":["Leave out"]}),
        json!({"type":"string","pattern":"*"}),
        json!({"type":"string","format":"password"}),
        json!({"type":"string","maxLength":0}),
        json!({"type":"string","minLength":501}),
        json!({"type":"integer","minimum":5,"maximum":3}),
        json!({"type":"boolean","const":true}),
        json!({"type":"array","items":{"type":"string"}}),
        json!({"type":"object","properties":{}}),
        json!({"type":"string","enum":["a","b","c","d","e","f","g","h"]}),
    ] {
        assert!(form(json!({"v":spec}), json!([])).is_err(), "{spec}");
    }
    assert!(form(json!({"a":{"type":"string"}}), json!(["b"])).is_err());
    let many: Map<String, Value> = (0..8)
        .map(|i| (format!("v{i}"), json!({"type":"string"})))
        .collect();
    assert!(form(Value::Object(many), json!([])).is_err());
}

#[test]
fn reject_mixed_or_malformed_rounds_as_a_unit() {
    let valid = json!({"method":"elicitation/create","params":{"message":"Continue?",
        "requestedSchema":{"type":"object","properties":{}}}});
    let input = json!({"resultType":"input_required","inputRequests":{"prompt":valid}});
    assert!(Round::parse(&input, origin()).is_ok());
    for extra in [
        json!({"method":"sampling/createMessage"}),
        json!({"method":"roots/list"}),
        json!({"method":"elicitation/create","params":{"mode":"url","url":"https://site.invalid"}}),
        json!({"method":"elicitation/create","params":{"message":"Give your password","requestedSchema":{"type":"object","properties":{}}}}),
        json!({"method":"elicitation/create","id":1,"params":valid["params"]}),
    ] {
        let mut bad = input.clone();
        bad["inputRequests"]["extra"] = extra;
        assert!(Round::parse(&bad, origin()).is_err());
    }
    for invalid in [
        json!(null),
        json!(1),
        json!({"private":true}),
        json!("a".repeat(16385)),
    ] {
        let mut bad = input.clone();
        bad["requestState"] = invalid;
        assert!(Round::parse(&bad, origin()).is_err());
    }
    let mut spoofed = origin();
    spoofed.server = "local\nFake".into();
    assert!(Round::parse(&input, spoofed).is_err());
    let mut mixed = input;
    mixed["content"] = json!([]);
    assert!(Round::parse(&mixed, origin()).is_err());
}
