use super::*;
use serde_json::json;

fn span(start: u32, end: u32, character: u32) -> Value {
    json!({"text":"sensitive buffer","selection":{"start":{"line":start,"character":0},"end":{"line":end,"character":character}}})
}

#[test]
fn editor_selection_is_zero_based_end_exclusive_and_never_copies_buffer_text() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::runtime::canonicalize_workspace(tmp.path()).unwrap();
    let file = root.join("src").join("main.rs");
    let params =
        json!({"filePath":file,"ranges":[span(0,1,0),span(0,1,2),span(4,4,0),span(4,4,0)]});
    let ctx = parse_selection(params).unwrap().resolve(&root).unwrap();
    assert_eq!(ctx.path, "src/main.rs");
    assert_eq!(
        ctx.ranges.iter().map(Lines::label).collect::<Vec<_>>(),
        ["#1", "#1-2", "#5"]
    );
    assert!(!format!("{ctx:?}").contains("main.rs"));
    let state = AppState::new(&root);
    assert!(!ctx.hint(&state).contains("sensitive buffer"));
    assert!(ctx.hint(&state).contains("1/3"));
    let legacy =
        json!({"filePath":file,"text":"sensitive buffer","selection":span(3,4,1)["selection"]});
    let decoded = parse_selection(legacy).unwrap();
    assert_eq!(decoded.ranges[0].label(), "#4-5");
}

#[test]
fn invalid_or_unscoped_editor_updates_never_become_context() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::runtime::canonicalize_workspace(tmp.path()).unwrap();
    for path in [
        "../escape",
        "sub/../../escape",
        ".env",
        "a/.git/config",
        "a/\u{202e}rst",
        "a\nb",
    ] {
        let params = json!({"filePath":root.join(path),"ranges":[span(0,0,2)]});
        assert!(
            parse_selection(params).unwrap().resolve(&root).is_none(),
            "{path}"
        );
    }
    for ranges in [
        vec![],
        vec![span(4, 3, 0)],
        vec![span(0, 200, 1)],
        vec![span(u32::MAX, u32::MAX, 1)],
        vec![span(0, 1, 0); 17],
    ] {
        let params = json!({"filePath":root.join("ok"),"ranges":ranges});
        assert!(parse_selection(params).is_none());
    }
    assert!(matches!(
        decode(r#"{"method":"selection_changed","params":null}"#),
        Protocol::Context(None)
    ));
    assert!(matches!(
        decode(r#"{"id":1,"result":{},"error":{}}"#),
        Protocol::Other
    ));
    assert!(matches!(
        decode(r#"{"method":"tools/call","params":{"text":"ignored"}}"#),
        Protocol::Other
    ));
    assert!(matches!(
        decode(r#"{"method":"at_mentioned","params":{"filePath":"p","lineStart":0,"lineEnd":1}}"#),
        Protocol::Context(None)
    ));
}
