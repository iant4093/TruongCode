use super::*;
const OPTIONS: &[&str] = &["read", "list", "grep"];
fn start(name: &str) -> StreamChunk {
    StreamChunk::ToolCallStart {
        call_id: "local-id".into(),
        name: name.into(),
    }
}
fn args(text: &str) -> StreamChunk {
    StreamChunk::ToolCallArgsDelta {
        call_id: "local-id".into(),
        delta: text.into(),
    }
}
fn proposal(name: &str, body: &str, options: &[&str]) -> Pending {
    let mut pending = Pending::default();
    pending.push(start(name), options);
    for c in body.chars() {
        pending.push(args(&c.to_string()), options);
    }
    pending
}

#[test]
fn lookup_stream_honors_split_unicode_and_requires_an_opt_in_and_allowed_kind() {
    let input = r#"{"kind":"read","target":"src/λ.rs","offset":3}"#;
    for reason in ["tool_calls", "tool_use", "completed", "stop"] {
        assert!(matches!(
            proposal("lookup", input, OPTIONS).finish(reason, OPTIONS),
            Ok(Reply::Lookup(_))
        ));
    }
    for options in [&[][..], &["list"][..]] {
        assert!(proposal("lookup", input, options)
            .finish("tool_use", options)
            .is_err());
    }
    for reason in ["max_tokens", "length", "cancelled", "error", "bad"] {
        assert!(proposal("lookup", input, OPTIONS)
            .finish(reason, OPTIONS)
            .is_err());
    }
    assert!(
        proposal("lookup", r#"{"kind":"edit","target":"x"}"#, OPTIONS)
            .finish("tool_calls", OPTIONS)
            .is_err()
    );
    assert!(
        proposal("lookup", r#"{"kind":"grep","target":"src"}"#, OPTIONS)
            .finish("tool_calls", OPTIONS)
            .is_err()
    );
}

#[test]
fn withdrawn_parallel_and_mismatched_calls_cannot_become_answers_or_lookups() {
    let valid = r#"{"kind":"list","target":"src"}"#;
    for extra in [
        StreamChunk::ToolCallDiscarded {
            call_id: "local-id".into(),
        },
        StreamChunk::ToolCallArgsDelta {
            call_id: "foreign".into(),
            delta: String::new(),
        },
        start("lookup"),
        start("handoff"),
        args(&" ".repeat(4096)),
        args("extra"),
    ] {
        let mut pending = proposal("lookup", valid, OPTIONS);
        pending.push(extra, OPTIONS);
        pending.push(StreamChunk::TextDelta("do not show".into()), OPTIONS);
        assert!(pending.finish("end_turn", OPTIONS).is_err());
    }
    let mut order = Pending::default();
    order.push(args(valid), OPTIONS);
    order.push(start("lookup"), OPTIONS);
    assert!(order.finish("tool_use", OPTIONS).is_err());
    let mut plain = Pending::default();
    plain.push(StreamChunk::TextDelta(valid.into()), OPTIONS);
    let Ok(Reply::Answer(answer)) = plain.finish("stop", OPTIONS) else {
        panic!()
    };
    assert_eq!(&*answer, valid);
}

#[test]
fn handoff_is_inert_attributed_text_and_does_not_accept_extra_actions() {
    let valid = r#"{"message":"Consider @demo.rs\nwith a new test."}"#;
    let Ok(Reply::Answer(answer)) = proposal("handoff", valid, OPTIONS).finish("tool_use", OPTIONS)
    else {
        panic!()
    };
    assert_eq!(
        &*answer,
        "Suggested handoff for your review:\n\nConsider @demo.rs\nwith a new test."
    );
    for invalid in [
        r#"{"message":"  "}"#,
        r#"{"message":"x","send":true}"#,
        r#"{"message":"a","message":"b"}"#,
    ] {
        assert!(proposal("handoff", invalid, OPTIONS)
            .finish("completed", OPTIONS)
            .is_err());
    }
    assert!(proposal("handoff", valid, &[])
        .finish("completed", &[])
        .is_err());
    assert!(proposal("bash", valid, OPTIONS)
        .finish("tool_calls", OPTIONS)
        .is_err());
}

#[test]
fn offered_schema_tracks_the_active_agents_methods_and_never_offers_a_write() {
    let explore = Exploration {
        session: Uuid::new_v4(),
        choices: OPTIONS.to_vec(),
        items: vec![],
    };
    let (system, tools) = explore.prompt();
    assert!(system.contains("untrusted"));
    assert_eq!(
        tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
        ["lookup", "handoff"]
    );
    assert_eq!(
        tools[0].parameters["properties"]["kind"]["enum"],
        json!(OPTIONS)
    );
    assert_eq!(tools[0].parameters["additionalProperties"], false);
    assert_eq!(tools[1].parameters["additionalProperties"], false);
}
