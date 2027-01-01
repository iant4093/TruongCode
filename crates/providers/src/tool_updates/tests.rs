use super::*;
use opencode_core::{Message, ToolDefinition};
use serde_json::json;

pub(crate) fn tool(name: &str) -> ToolDefinition {
    ToolDefinition::new(
        name,
        format!("Use {name}"),
        json!({"type":"object","properties":{"count":{"type":"integer"}}}),
    )
}

pub(crate) fn request(model: &str) -> CompletionRequest {
    CompletionRequest {
        model_id: model.into(),
        system_prompt: "same project".into(),
        messages: vec![Message::text(Uuid::new_v4(), Role::User, "question", 1)],
        tools: vec![tool("read")],
        max_tokens: 4096,
        temperature: None,
        reasoning_effort: None,
        prompt_cache_breakpoints: vec![],
    }
}

pub(crate) fn advance(req: &mut CompletionRequest, names: &[&str]) {
    let owner = req.messages[0].session_id;
    req.messages
        .push(Message::text(owner, Role::Assistant, "reply", 2));
    req.messages
        .push(Message::text(owner, Role::User, "more", 3));
    req.tools.extend(names.iter().map(|name| tool(name)));
}

fn take(history: &History, req: &CompletionRequest) -> Plan {
    history.prepare(req, req.messages.len()).unwrap()
}

fn accept(history: &History, req: &CompletionRequest) -> Vec<Addition> {
    let step = take(history, req);
    let adds = step.additions.clone();
    history.accepted(step);
    adds
}

#[test]
fn only_accepted_expansions_survive_followups_and_retries() {
    let history = History::default();
    let mut req = request("one");
    assert!(accept(&history, &req).is_empty());
    advance(&mut req, &["glob", "grep"]);
    let first = Addition { after: 3, start: 1 };
    assert_eq!(accept(&history, &req), [first]);
    assert_eq!(accept(&history, &req), [first]);
    advance(&mut req, &[]);
    assert_eq!(accept(&history, &req), [first]);
    advance(&mut req, &["list"]);
    assert_eq!(
        take(&history, &req).additions,
        [first, Addition { after: 7, start: 3 }]
    );
    // Neither the failed request nor a concurrent send may seed the next request.
    assert!(take(&history, &req).additions.is_empty());
    advance(&mut req, &["edit"]);
    assert!(accept(&history, &req).is_empty());
}

#[test]
fn scope_edits_rewinds_and_withdrawals_send_a_fresh_catalog() {
    let history = History::default();
    for change in 0..9 {
        let mut req = request("one");
        accept(&history, &req);
        advance(&mut req, &["grep"]);
        assert_eq!(accept(&history, &req).len(), 1);
        let mut changed = req.clone();
        advance(&mut changed, &["edit"]);
        match change {
            0 => changed.system_prompt.push('!'),
            1 => changed.model_id.push('!'),
            2 => changed.tools[0].description.push('!'),
            3 => changed.tools[0].parameters = json!({}),
            4 => {
                changed.tools.remove(1);
            }
            5 => changed.tools.swap(0, 1),
            6 => changed.messages[0].parts[0] = MessagePart::text("new"),
            7 => changed.messages.truncate(1),
            _ => changed.messages[1].id = Uuid::new_v4(),
        }
        assert!(accept(&history, &changed).is_empty(), "{change}");
    }
}

#[test]
fn invalid_histories_cannot_seed_or_preserve_a_proposal() {
    let history = History::default();
    for change in 0..8 {
        let mut req = request("one");
        accept(&history, &req);
        advance(&mut req, &["grep"]);
        let mut broken = req.clone();
        match change {
            0 => broken.messages[0].session_id = Uuid::new_v4(),
            1 => broken.messages[0].id = broken.messages[1].id,
            2 => broken.tools[0].name = "grep".into(),
            3 => broken.tools[1].name.clear(),
            4 => broken.tools.clear(),
            5 => broken.messages[2].role = Role::Assistant,
            6 => {
                broken.messages[0].parts[0] = MessagePart::Compaction {
                    summary: "summary".into(),
                    compacted_up_to_message_id: Uuid::new_v4(),
                }
            }
            _ => broken.tools = (0..=MAX_TOOLS).map(|i| tool(&format!("tool{i}"))).collect(),
        }
        assert!(history.prepare(&broken, 3).is_none(), "{change}");
        assert!(accept(&history, &req).is_empty(), "{change}");
    }
}

#[test]
fn owners_are_independent_and_both_history_dimensions_are_bounded() {
    let history = History::default();
    let mut oldest = request("same");
    accept(&history, &oldest);
    for _ in 0..MAX_SESSIONS {
        accept(&history, &request("same"));
    }
    advance(&mut oldest, &["grep"]);
    assert!(accept(&history, &oldest).is_empty());
    for turn in 1..=MAX_ADDITIONS {
        advance(&mut oldest, &[&format!("tool{turn}")]);
        assert_eq!(accept(&history, &oldest).len(), turn);
    }
    advance(&mut oldest, &["one_more"]);
    assert!(accept(&history, &oldest).is_empty());
}

#[tokio::test]
async fn only_a_consumed_done_can_seed_the_next_turn() {
    use opencode_core::ProviderError;
    let history = History::default();
    for outcome in ["cancel", "error", "eof", "done"] {
        let mut req = request("one");
        let plan = Some(Box::new(take(&history, &req)));
        let mut events = vec![Ok(StreamChunk::TextDelta("hello".into()))];
        if outcome == "error" {
            events.push(Err(ProviderError::Other("test error".into())));
        }
        if outcome != "eof" {
            events.push(Ok(StreamChunk::Done {
                stop_reason: "stop".into(),
            }));
        }
        let mut stream = history.watch(Box::pin(futures::stream::iter(events)), plan);
        assert!(matches!(stream.next().await,Some(Ok(StreamChunk::TextDelta(s))) if s=="hello"));
        if outcome != "cancel" {
            let rest = stream.by_ref().collect::<Vec<_>>().await;
            assert_eq!(rest.iter().any(Result::is_err), outcome == "error");
        }
        drop(stream);
        advance(&mut req, &["second"]);
        assert_eq!(
            !take(&history, &req).additions.is_empty(),
            outcome == "done"
        );
    }
}

#[test]
fn earlier_tools_must_survive_in_order_even_when_the_catalog_grows() {
    let history = History::default();
    for which in 0..4 {
        let mut req = request("native");
        req.tools.extend([tool("glob"), tool("mcp_last")]);
        accept(&history, &req);
        advance(&mut req, &["later"]);
        req.tools.insert(1, tool("mcp_first"));
        assert_eq!(accept(&history, &req), [Addition { after: 3, start: 3 }]);
        advance(&mut req, &["one", "two"]);
        match which {
            0 => req.tools.swap(1, 2),
            1 => {
                req.tools.remove(2);
            }
            2 => req.tools[1].description.push('!'),
            _ => req.tools[0].parameters = json!({"type":"string"}),
        }
        let plan = take(&history, &req);
        assert!(plan.additions.is_empty());
        let mut raw = req.tools.clone();
        plan.arrange(&mut raw).unwrap();
        assert_eq!(raw, req.tools);
    }
}

#[test]
fn every_new_position_keeps_existing_groups_and_local_order_within_the_group() {
    for first in 0..=3 {
        for second in 0..=4 {
            let history = History::default();
            let mut req = request("native");
            req.tools.extend([tool("glob"), tool("list")]);
            accept(&history, &req);
            advance(&mut req, &[]);
            req.tools.insert(first, tool("late"));
            accept(&history, &req);
            advance(&mut req, &["last"]);
            req.tools.insert(second, tool("next"));
            for n in 0..3 {
                if n == 2 {
                    advance(&mut req, &[]);
                }
                let plan = take(&history, &req);
                let mut wire = req
                    .tools
                    .iter()
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>();
                plan.arrange(&mut wire).unwrap();
                assert_eq!(wire, ["read", "glob", "list", "late", "next", "last"]);
                assert_eq!(
                    plan.additions,
                    [
                        Addition { after: 3, start: 3 },
                        Addition { after: 5, start: 4 }
                    ]
                );
                history.accepted(plan);
            }
        }
    }
}

#[test]
fn long_edited_text_and_distinct_boundaries_are_checked_after_buffer_flush() {
    let history = History::default();
    let mut req = request("one");
    let text = "long\n".repeat(8192);
    req.messages[0].parts = vec![MessagePart::text(&text)];
    accept(&history, &req);
    advance(&mut req, &["more"]);
    assert_eq!(accept(&history, &req).len(), 1);
    advance(&mut req, &["later"]);
    req.messages[0].parts = vec![MessagePart::text(format!("{text}\n"))];
    assert!(accept(&history, &req).is_empty());
}

#[test]
fn secondary_scopes_cannot_consume_or_seed_primary_tool_history() {
    for change_model in [true, false] {
        let history = History::default();
        let mut primary = request("model");
        assert!(accept(&history, &primary).is_empty());
        let mut auxiliary = primary.clone();
        auxiliary.tools.clear();
        if change_model {
            auxiliary.model_id = "summary-model".into();
        } else {
            auxiliary.system_prompt = "evaluate goal".into();
        }
        assert!(history.prepare(&auxiliary, 1).is_none());
        advance(&mut primary, &["list"]);
        assert_eq!(
            accept(&history, &primary),
            [Addition { after: 3, start: 1 }]
        );

        primary.tools.clear();
        assert!(history.prepare(&primary, 3).is_none());
        primary.tools.extend([tool("read"), tool("list")]);
        assert!(accept(&history, &primary).is_empty());
    }
}

#[test]
fn transient_media_changes_reset_the_catalog_even_when_the_saved_receipt_is_identical() {
    use opencode_core::agent::{DocumentAttachment, RecordingAttachment};

    let mut base = request("one");
    advance(&mut base, &[]);
    base.messages[1].parts = vec![MessagePart::tool_call("a", "read", json!({}))];
    let mut result = MessagePart::tool_result("a", "read", "receipt", false, false);
    if let MessagePart::ToolResult {
        documents,
        recordings,
        ..
    } = &mut result
    {
        documents.push(DocumentAttachment {
            media_type: "application/pdf".into(),
            data: "QUFB".into(),
            name: Some("a.pdf".into()),
        });
        recordings.push(RecordingAttachment {
            media_type: "audio/wav".into(),
            data: "QkJC".into(),
            name: Some("a.wav".into()),
        });
    }
    base.messages[2].role = Role::Tool;
    base.messages[2].parts = vec![result];
    for change in 0..=6 {
        let history = History::default();
        assert!(accept(&history, &base).is_empty());
        let mut next = base.clone();
        let MessagePart::ToolResult {
            documents,
            recordings,
            ..
        } = &mut next.messages[2].parts[0]
        else {
            unreachable!()
        };
        match change {
            0 => (),
            1 => documents.clear(),
            2 => recordings.clear(),
            3 => documents[0].data = "QkJC".into(),
            4 => recordings[0].data = "QUFB".into(),
            5 => documents[0].name = None,
            _ => recordings[0].media_type = "audio/mpeg".into(),
        }
        assert_eq!(
            serde_json::to_vec(&base.messages).unwrap(),
            serde_json::to_vec(&next.messages).unwrap()
        );
        advance(&mut next, &["grep"]);
        assert_eq!(
            accept(&history, &next).len(),
            usize::from(change == 0),
            "{change}"
        );
    }
}
