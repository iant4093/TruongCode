use super::*;
use serde_json::json;

fn worker() -> ToolDefinition {
    ToolDefinition::new(
        "subagent",
        "Delegate a focused task. Pass agent, description and prompt for read-only research. Use general to hand off implementation work. Custom subagents: checker — user guidance.",
        json!({
            "type":"object",
            "properties":{
                "agent":{"type":"string","enum":["explore","general","checker"],"description":"Agent policy"},
                "description":{"type":"string","description":"A task title","maxLength":120},
                "allow_writes":{"type":"boolean","description":"Explicit write approval"},
                "model":{"type":"string","description":"Only by explicit request"},
                "ids":{"type":"array","description":"ID list","minItems":1,"maxItems":16,
                    "items":{"type":"string","description":"Do not change nested descriptions"}}
            },
            "required":["description"],"additionalProperties":false
        }),
    )
}

#[test]
fn limited_windows_change_only_documentation_in_the_request_copy() {
    let original = vec![worker()];
    let mut expected = worker();
    for field in ["description", "ids"] {
        expected.parameters["properties"][field]
            .as_object_mut()
            .unwrap()
            .remove("description");
    }
    for window in [0, 1, 2048, 4096, 8192, 12288, 12289, 32768] {
        let projected = definitions(&original, window);
        assert_eq!(original, [worker()]);
        if !matches!(window, 1..=12288) {
            assert_eq!(projected, original);
            continue;
        }
        assert_eq!(projected[0].name, expected.name);
        assert_eq!(projected[0].parameters, expected.parameters);
        assert_ne!(projected[0].description, worker().description);
        assert!(projected[0]
            .description
            .ends_with(" Custom subagents: checker — user guidance."));
        assert_eq!(definitions(&projected, window), projected);
    }
}

#[test]
fn unrelated_dynamic_and_user_tools_keep_help_and_order_even_on_name_collisions() {
    let mut changed = worker();
    changed.description = "User-selected worker instructions".into();
    let mut tools = vec![changed];
    for name in [
        "skill",
        "mcp_custom",
        "classify",
        "agent",
        "websearch",
        "question",
    ] {
        let mut custom = worker();
        custom.name = name.into();
        tools.push(custom);
    }
    let mut partial = worker();
    partial.description.truncate(65);
    tools.push(partial);
    assert_eq!(definitions(&tools, 4096), tools);
}

#[test]
fn local_read_preserves_native_media_and_history_consent() {
    let original=ToolDefinition::new("read",
        "Read a file: text, images and PDFs. Other binary files, unsupported image formats and non-UTF-8 files are rejected. Consent notice. Native media guidance.",
        json!({"type":"object","properties":{
            "path":{"type":"string","description":"Path"},
            "native_pdf":{"type":"boolean","description":"Entire PDF and metadata"},
            "calls":{"type":"boolean","description":"Separate consent"},
            "extra":{"type":"string","description":"Current runtime instruction"},
            "subagents":{"type":"boolean","description":"Worker history policy"}
        },"required":["path"]}));
    let mut expected = original.parameters.clone();
    expected["properties"]["path"]
        .as_object_mut()
        .unwrap()
        .remove("description");
    let projected = definitions(&[original], 4096);
    assert!(projected[0]
        .description
        .ends_with(" Consent notice. Native media guidance."));
    assert_eq!(projected[0].parameters, expected);
}
