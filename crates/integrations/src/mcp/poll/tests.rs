use super::*;
use crate::mcp::events::EventCatalog;

fn event() -> EventDescriptor {
    EventCatalog::parse(
        "activity",
        &[json!({
            "name":"finished","delivery":["poll"],"inputSchema":{},
            "payloadSchema":{"required":["job"],"properties":{"job":{"type":"string"}}}
        })],
        Delivery::Poll,
        false,
    )
    .unwrap()
    .events
    .pop()
    .unwrap()
}

fn sample() -> Value {
    json!({"events":[{"name":"finished","eventId":"id-1","timestamp":"2026-07-28T20:30Z","data":{"job":"j1"}}],
        "cursor":"private-checkpoint","hasMore":true,"truncated":false,"nextPollMs":0})
}

fn parse(value: Value) -> Result<ToolOutput, ToolError> {
    let declaration = event();
    let mut validator = schema::Validator::new();
    validator.check(&declaration.data)?;
    page(value, &declaration, &mut validator)
}

#[test]
fn event_timestamp_accepts_iso_precision_zones_and_calendar_dates_only() {
    for good in [
        "2026-07-28T20:30Z",
        "2024-02-29T00:00:59.123456789+14:00",
        "2000-02-29T23:59:59-09:30",
    ] {
        assert!(valid_timestamp(good), "{good}");
    }
    for bad in [
        "2026-07-28T20:30",
        "2026-02-29T20:30Z",
        "1900-02-29T20:30Z",
        "2026-04-31T20:30Z",
        "2026-04-30T24:01Z",
        "2026-07-28T01:60Z",
        "2026-07-28T20:30:60Z",
        "2026-07-28T20:30:12.Z",
        "2026-07-28T20:30:12+15:00",
        "2026-07-28T20:30+00:60",
        "2026-07-28T20:30Z\n",
        "2026-07-28T20:30💥",
    ] {
        assert!(!valid_timestamp(bad), "{bad}");
    }
}

#[test]
fn invalid_page_envelopes_and_oversized_batches_never_return_a_cursor() {
    for (key, bad) in [
        ("events", json!([null])),
        ("events", json!({})),
        (
            "events",
            json!(vec![sample()["events"][0].clone(); MAX_EVENTS + 1]),
        ),
        ("cursor", json!(7)),
        ("cursor", json!("\n")),
        ("cursor", json!("x".repeat(MAX_CURSOR_CHARS + 1))),
        ("hasMore", json!(null)),
        ("truncated", json!(0)),
        ("nextPollMs", json!(-1)),
        ("nextPollMs", json!(0.1)),
        ("nextPollMs", json!(MAX_SAFE_INTEGER + 1)),
        ("annotations", json!({"audience":["user"]})),
    ] {
        let mut result = sample();
        result[key] = bad;
        assert!(
            !parse(result)
                .unwrap_err()
                .to_string()
                .contains("private-checkpoint"),
            "{key}"
        );
    }
    for (key, bad) in [
        ("eventId", json!("")),
        ("eventId", json!(1)),
        ("name", json!(false)),
        ("timestamp", json!("bad")),
        ("data", json!([])),
        ("data", json!({"job":"z".repeat(MAX_PAGE_BYTES)})),
    ] {
        let mut result = sample();
        result["events"][0][key] = bad;
        assert!(
            !parse(result)
                .unwrap_err()
                .to_string()
                .contains("private-checkpoint"),
            "{key}"
        );
    }
}

#[test]
fn visibility_and_payload_filtering_keep_the_wire_checkpoint() {
    let mut result = sample();
    let row = result["events"][0].clone();
    for extra in [
        json!({"name":"elsewhere"}),
        json!({"data":{"job":7}}),
        json!({"data":{}}),
        json!({"annotations":{"audience":["user"]}}),
        json!({"_meta":{"ui":{"visibility":["app"]}}}),
        json!({"data":{"job":"hidden","annotations":{"audience":["user"]}}}),
    ] {
        let mut bad = row.clone();
        bad["eventId"] = json!("hidden-id");
        bad.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        result["events"].as_array_mut().unwrap().push(bad);
    }
    let output = parse(result).unwrap();
    assert!(!output.content.contains("hidden-id"));
    let parsed: Value = serde_json::from_str(&output.content).unwrap();
    assert_eq!(parsed["events"], json!([row]));
    assert_eq!(parsed["cursor"], "private-checkpoint");
    assert_eq!(parsed["nextPollMs"], 0);
    let mut without_cursor = sample();
    without_cursor.as_object_mut().unwrap().remove("cursor");
    let parsed: Value = serde_json::from_str(&parse(without_cursor).unwrap().content).unwrap();
    assert_eq!(parsed.get("cursor"), Some(&Value::Null));
}

#[test]
fn typed_nested_argument_checks_cover_required_fields_bounds_and_alternatives() {
    let schema = json!({"type":"object","required":["region","limits"],"additionalProperties":false,"properties":{
        "region":{"type":"string","enum":["eu","uk"],"minLength":2,"maxLength":2},
        "limits":{"type":"array","minItems":1,"maxItems":3,"items":{"allOf":[
            {"type":"integer","minimum":0,"exclusiveMaximum":8},{"not":{"const":6}}
        ]}},
        "choice":{"oneOf":[{"type":"number","maximum":4},{"type":"number","exclusiveMinimum":2}]},
        "allow":{"anyOf":[{"const":true},{"type":["string","null"]}]}
    }});
    let mut validator = schema::Validator::new();
    validator.check(&schema).unwrap();
    for good in [
        json!({"region":"eu","limits":[1,4]}),
        json!({"region":"uk","limits":[0],"choice":5,"allow":null}),
    ] {
        assert!(validator.matches(&schema, &good).unwrap());
    }
    for bad in [
        json!({"region":"uk"}),
        json!({"region":"eu","limits":[]}),
        json!({"region":"eu","limits":[6]}),
        json!({"region":"us","limits":[3]}),
        json!({"region":"eu","limits":[8]}),
        json!({"region":"eu","limits":[1.5]}),
        json!({"region":"eu","limits":[1],"x":true}),
        json!({"region":"eu","limits":[1],"choice":3}),
        json!({"region":"eu","limits":[1],"allow":false}),
    ] {
        assert!(!validator.matches(&schema, &bad).unwrap(), "{bad}");
    }
}

#[test]
fn unsupported_or_excessive_schema_checks_fail_closed_even_in_unused_alternatives() {
    for bad in [
        json!({"anyOf":[{},{"$ref":"private-reference"}]}),
        json!({"properties":{"optional":{"pattern":"private-pattern"}}}),
        json!({"minimum":"private-bound"}),
        json!({"type":["string","impossible"]}),
        json!({"allOf":vec![json!({});17]}),
    ] {
        let err = schema::Validator::new().check(&bad).unwrap_err();
        assert!(matches!(err, ToolError::Unsupported(_)));
        assert!(!err.to_string().contains("private"));
    }
    let mut deep = json!({});
    for _ in 0..32 {
        deep = json!({"items":deep});
    }
    assert!(schema::Validator::new().check(&deep).is_err());
    let schema = json!({"items":{"anyOf":vec![json!({"type":"integer"});16]}});
    let mut validator = schema::Validator::new();
    validator.check(&schema).unwrap();
    assert!(validator.matches(&schema, &json!(vec![1; 3000])).is_err());
}

#[test]
fn poll_name_components_cannot_merge_delimiters_or_insert_permission_globs() {
    assert_eq!(component("a:b/*?[]\\."), "a%3Ab%2F%2A%3F%5B%5D%5C.");
    assert_ne!(component(":"), component("%3A"));
    assert_eq!(component("job.finished-1_a"), "job.finished-1_a");
}

#[test]
fn json_limits_count_utf8_and_escape_bytes_before_allocating_a_copy() {
    let text = json!("界\n");
    assert!(fits_json(&text, 7));
    assert!(!fits_json(&text, 6));
    let mut oversized = sample();
    oversized["ignored"] = json!("x".repeat(1024 * 1024));
    assert!(parse(oversized).is_err());
}
