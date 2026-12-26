use super::super::{ProviderError, ResponseState, StreamChunk};
use serde_json::json;

fn chat() -> ResponseState {
    ResponseState::new(Box::pin(futures::stream::empty()), String::new())
}

#[test]
fn parallel_calls_with_late_names_and_ids_never_exchange_fragments() {
    let mut chat = chat();
    chat.handle_json(&json!({"choices":[{"delta":{"tool_calls":[
        {"index":9,"function":{"name":"glob","arguments":"{\"pattern\":"}},
        {"index":1,"id":"read-01","function":{"arguments":"{\"path\":"}}
    ]}}]}));
    assert!(chat.queue.is_empty());
    chat.handle_json(&json!({"choices":[{"delta":{"tool_calls":[
        {"index":1,"function":{"name":"read","arguments":"\"src/lib.rs\"}"}},
        {"index":9,"id":"glob-09","function":{"arguments":"\"*.rs\"}"}}
    ]}}]}));
    // A repeat of a complete identity contributes no extra start.
    chat.handle_json(&json!({"choices":[{"delta":{"tool_calls":[
        {"index":9,"id":"glob-09","function":{"name":"glob"}}
    ]},"finish_reason":"tool_calls"}]}));
    chat.finalize_on_eof();
    for (id, tool, input) in [
        ("read-01", "read", "{\"path\":\"src/lib.rs\"}"),
        ("glob-09", "glob", "{\"pattern\":\"*.rs\"}"),
    ] {
        assert!(
            matches!(chat.queue.pop_front(),Some(Ok(StreamChunk::ToolCallStart{call_id,name}))
             if call_id==id && name==tool)
        );
        let mut wire = String::new();
        while matches!(
            chat.queue.front(),
            Some(Ok(StreamChunk::ToolCallArgsDelta { .. }))
        ) {
            let Some(Ok(StreamChunk::ToolCallArgsDelta { call_id, delta })) =
                chat.queue.pop_front()
            else {
                panic!("missing chunk")
            };
            assert_eq!(call_id, id);
            wire.push_str(&delta);
        }
        assert_eq!(wire, input);
    }
    assert!(
        matches!(chat.queue.pop_front(),Some(Ok(StreamChunk::Done{stop_reason}))
        if stop_reason == "tool_calls")
    );
    assert!(chat.queue.is_empty());
}

#[test]
fn late_id_must_not_move_a_named_call_to_another_wire_slot() {
    for conflict in [
        json!({"index":2,"id":"bound"}),
        json!({"index":7,"id":"replacement"}),
        json!({"index":7,"function":{"name":"write"}}),
    ] {
        let mut chat = chat();
        chat.handle_json(&json!({"choices":[{"delta":{"tool_calls":[
            {"index":7,"function":{"name":"read","arguments":"{}"}},
            {"index":2,"function":{"name":"edit","arguments":"{\"private\":true}"}}
        ]}}]}));
        chat.handle_json(&json!({"choices":[{"delta":{"tool_calls":[
            {"index":7,"id":"bound"}
        ]}}]}));
        chat.handle_json(
            &json!({"choices":[{"delta":{"tool_calls":[conflict]},"finish_reason":"tool_calls"}]}),
        );
        chat.finalize_on_eof();
        assert!(
            matches!(chat.queue.pop_front(),Some(Ok(StreamChunk::ToolCallStart{call_id,name}))
            if call_id=="bound" && name=="read")
        );
        assert!(
            matches!(chat.queue.pop_front(),Some(Ok(StreamChunk::ToolCallArgsDelta{call_id, delta}))
            if call_id=="bound" && delta=="{}")
        );
        assert!(
            matches!(chat.queue.pop_front(),Some(Err(ProviderError::Stream{message}))
            if !message.contains("private"))
        );
        assert!(chat.queue.is_empty());
    }
}
