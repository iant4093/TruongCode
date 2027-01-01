use super::*;

#[tokio::test]
async fn paired_state_and_prompt_receipts_hide_only_raw_question_outputs() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let rows = json!([
        {"role":"tool", "parts":[
            {"type":"tool_result","call_id":"shared","name":"question","output":"raw answer 1","is_error":false},
            {"type":"tool_result","call_id":"shared","name":"bash","output":"shell result"}
        ]},
        {"role":"user", "parts":[
            {"type":"tool_result","call_id":"shared","name":" AskUserQuestion ","output":"raw answer 2","is_error":true,"cancelled":true}
        ]},
        {"role":"assistant", "parts":[
            {"type":"tool_result","call_id":"shared","name":"ASK_USER_QUESTION","output":"raw answer 3"},
            {"type":"text","text":"ordinary chat"}
        ]}
    ]);
    app.backend.state.lock().unwrap().snapshot["messages"] = rows.clone();
    for (status, body) in [
        get(&app.router, "/api/state", &token).await,
        post(&app.router, "/api/prompt", &token, json!({"prompt":"test"})).await,
    ] {
        assert_eq!(status, StatusCode::OK);
        assert!(!body.to_string().contains("raw answer"));
        let mut expected = rows.clone();
        for row in expected.as_array_mut().unwrap() {
            row["parts"][0]["output"] = json!("[Question response hidden on paired devices]");
        }
        assert_eq!(body["snapshot"]["messages"], expected);
        assert_eq!(app.backend.state.lock().unwrap().snapshot["messages"], rows);
    }
}

#[test]
fn projection_does_not_manufacture_parts_or_guess_ownership() {
    let mut snapshot = json!({"messages":[null, {}, {"parts":[
        {"type":"tool_call","name":"question","arguments":{"question":"Continue?"}},
        {"type":"tool_result","name":"question"},
        {"type":"tool_result","name":"questionnaire","output":"visible"}
    ]}]});
    let original = snapshot.clone();
    hide_question_replies(&mut snapshot);
    assert_eq!(snapshot, original);
}
