use super::*;

fn selection() -> Value {
    json!({"target":{"chat":{"workspace":"/work/current","model":"m1","agent":"build","session_id":Uuid::new_v4()},
        "turn":Uuid::new_v4(),"mode":"build"},
        "questionId":Uuid::new_v4(),"createdAt":1,"action":"answer","answers":[{"selected":[0]}]})
}

#[tokio::test]
async fn questions_require_explicit_structured_replies_and_the_paired_action() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let headers = csrf_headers(&token);
    let valid = selection();
    let submit = |body: Value| raw_send(&app.router, "POST", "/api/question", &headers, Some(body));
    let unpaired = csrf_headers("no-pairing");
    assert_eq!(
        raw_send(
            &app.router,
            "POST",
            "/api/question",
            &unpaired,
            Some(valid.clone())
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        raw_send(
            &app.router,
            "POST",
            "/api/question",
            &auth_headers(&token),
            Some(valid.clone())
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    // The test host deliberately has no live questions.
    assert_eq!(submit(valid.clone()).await.0, StatusCode::CONFLICT);
    for key in ["target", "action", "createdAt", "questionId", "answers"] {
        let mut missing = valid.clone();
        missing.as_object_mut().unwrap().remove(key);
        assert_eq!(
            submit(missing).await.0,
            StatusCode::BAD_REQUEST,
            "missing {key}"
        );
    }
    for (path, value) in [
        ("/action", json!("skip")), // skip cannot carry answers
        ("/action", json!("automatic")),
        ("/target/turn", Value::Null),
        ("/target/chat/session_id", Value::Null),
        ("/questionId", json!("untrusted-private-sentinel")),
        ("/answers", Value::Null),
        ("/answers", json!([])),
        (
            "/answers",
            json!([{"selected":[],"call_id":"untrusted-private-sentinel"}]),
        ),
        ("/answers", json!([{"selected":[0,1,2,3,4,5,6,7,8]}])),
        ("/answers", json!([{"selected":[-1]}])),
        ("/answers", json!([{"custom":"untrusted-private-sentinel"}])),
        (
            "/answers",
            json!([{"selected":[],"custom":"untrusted-private-sentinel".repeat(4100)}]),
        ),
    ] {
        let mut invalid = valid.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        let (status, _, _, body) = submit(invalid).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert!(!body.contains("untrusted-private-sentinel"));
    }
    let mut extra = valid.clone();
    extra["mcp"] = json!("desktop-only");
    assert_eq!(submit(extra).await.0, StatusCode::BAD_REQUEST);
    let mut skip = valid;
    skip.as_object_mut().unwrap().remove("answers");
    skip["action"] = json!("skip");
    assert_eq!(submit(skip).await.0, StatusCode::CONFLICT);
    assert!(!app
        .backend
        .call_names()
        .iter()
        .any(|name| name == "send_prompt" || name == "reply_permission"));
}
