use super::*;
use serde_json::Value;

fn format() -> Format {
    serde_json::from_str(r#""ollama""#).unwrap()
}

fn tag(id: &str) -> Value {
    json!({"name":id, "model":id, "size":123456, "digest":"digest-1",
        "details":{"family":"qwen3","format":"gguf","parent_model":""}})
}

#[tokio::test]
async fn ollama_rejects_keys_and_omits_local_setup_credentials_on_both_routes() {
    let (base, task) = server(vec![
        reply(200, json!({"models":[tag("demo")]})),
        reply(200, json!({"capabilities":["completion"]})),
    ])
    .await;
    let err = discover(&base, format(), Some("private"))
        .await
        .unwrap_err();
    assert_eq!(err, DiscoveryError::AnonymousOnly);
    assert!(!err.to_string().contains("private"));
    let result = discover(
        &base.replace("127.0.0.1", "LOCALHOST"),
        format(),
        Some("local-no-key"),
    )
    .await
    .unwrap();
    assert_eq!(result.models.len(), 1);
    let requests = task.await.unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests
        .iter()
        .all(|(head, _)| head.contains("host: localhost:")));

    let (base, task) = mock(vec![reply(200, json!({"models":[]}))]).await;
    discover(&format!("{base}/v1"), lmstudio(), Some("local-no-key"))
        .await
        .unwrap();
    assert!(!task.await.unwrap()[0]
        .to_ascii_lowercase()
        .contains("authorization"));
}

#[tokio::test]
async fn ollama_never_sends_ambiguous_aliases_or_remote_and_credential_markers() {
    let mut rows = [
        "x:CLOUD",
        "org/cloudy:7b",
        "mod:120b-cloud",
        "x:Local",
        "a:b:c",
        "a//b",
        "a.b/model",
        "a/b/c",
        "a/../b",
        ":tag",
        "/path",
        "user/",
        "model:",
        "foo?",
        "foo%",
        "user/SK-probe",
        "foo:xoxb-token",
        "name:AIzasecret",
        "name:ghp_token",
        "sk_secret/model",
        "foo:GITHUB_PAT_TOKEN",
        "model@sha256",
        "bad\u{1b}",
        "😀",
        "x ",
        " name",
        "a",
        "library/a:latest",
        "model",
        "MODEL",
        "coder",
        "coder:latest",
        "mismatch",
        "conflict",
        "hidden",
    ]
    .into_iter()
    .map(tag)
    .collect::<Vec<_>>();
    rows.push(tag(&"m".repeat(81)));
    rows.push(tag(&format!(
        "{}/{}:{}",
        "m".repeat(80),
        "x".repeat(80),
        "t".repeat(40)
    )));
    for (id, key, value) in [
        ("conflict", "digest", json!("digest-2")),
        ("hidden", "remote_host", Value::Null),
        ("misleading", "name", json!("mismatch")),
        ("nolocal", "size", json!(0)),
        ("remote", "remote_model", json!("cloud-model")),
        ("wrong", "model", Value::Null),
        ("source", "source", json!("remote")),
        ("bare", "digest", json!("")),
        ("parent", "details", json!({"parent_model":"foo:cloud"})),
        (
            "nested",
            "details",
            json!({"remoteHost":"https://private.invalid"}),
        ),
        ("unknown", "details", json!(false)),
        ("malformed", "size", json!("10")),
    ] {
        let mut item = tag(id);
        item[key] = value;
        rows.push(item);
    }
    rows.push(tag("conflict"));
    let (base, task) = server(vec![reply(200, json!({"models":rows}))]).await;
    let preview = discover(&base, format(), None).await.unwrap();
    assert!(preview.models.is_empty());
    assert_eq!(preview.omitted, rows.len());
    assert_eq!(task.await.unwrap().len(), 1);
}

#[tokio::test]
async fn ollama_projects_only_confirmed_capabilities_and_conservative_context() {
    let data = [
        json!({"capabilities":["completion"],"model_info":{"llama.context_length":2048}}),
        json!({"capabilities":["tools","completion"],"serving_context_length":10240,
               "model_info":{"qwen.context_length":8192}}),
        json!({"capabilities":["completion"],"parameters":"num_ctx 16384\nnum_ctx 11000"}),
        json!({"capabilities":["completion"],"serving_context_length":0,
               "parameters":"num_ctx 99000 foo\nnum_ctx 0\nnum_ctx -5\ntext num_ctx 2048"}),
        json!({"capabilities":["completion"],"remote_host":"https://private.invalid"}),
        json!({"capabilities":["completion"],"model":"different"}),
        json!({"capabilities":["completion"],"name":"other"}),
        json!({"capabilities":["completion"],"error":"PRIVATE"}),
        json!({"capabilities":["completion",null]}),
        json!({"capabilities":"completion"}),
        json!({"capabilities":["tools","vision"]}),
        json!({"template":"PRIVATE", "capabilities":["embedding"]}),
        json!({"messages":["PRIVATE"],"tools":true}),
    ];
    let rows = (0..data.len())
        .map(|i| tag(&format!("model{i:02}")))
        .collect::<Vec<_>>();
    let mut replies = vec![reply(200, json!({"models":rows}))];
    replies.extend(data.iter().map(|data| reply(200, data)));
    let (base, task) = server(replies).await;
    let result = discover(&base, format(), None).await.unwrap();
    assert_eq!(result.omitted, data.len() - 4);
    assert_eq!(
        result
            .models
            .iter()
            .map(|model| (model.id.as_str(), model.context_window))
            .collect::<Vec<_>>(),
        [
            ("model00", Some(2048)),
            ("model01", Some(8192)),
            ("model02", Some(11000)),
            ("model03", Some(4096))
        ]
    );
    assert_eq!(task.await.unwrap().len(), 1 + data.len());
}

#[tokio::test]
async fn ollama_bounds_tag_count_and_detail_requests_even_for_unsupported_models() {
    let rows = (0..4096)
        .rev()
        .map(|i| tag(&format!("m{i:04}")))
        .collect::<Vec<_>>();
    let mut replies = vec![reply(200, json!({"models":rows}))];
    replies.extend((0..32).map(|i| {
        reply(
            200,
            json!({"capabilities":[if i==0 {"embedding"} else {"completion"}]}),
        )
    }));
    let (base, task) = server(replies).await;
    let result = discover(&base, format(), None).await.unwrap();
    assert_eq!(result.omitted, 4096 - 31);
    assert_eq!(result.models.len(), 31);
    assert_eq!(result.models[0].id, "m0001");
    let sent = task.await.unwrap();
    assert_eq!(sent.len(), 33);
    assert_eq!(sent[32].1, json!({"model":"m0031"}));

    let (base, task) = server(vec![reply(200, json!({"models":vec![Value::Null;4097]}))]).await;
    assert_eq!(
        discover(&base, format(), None).await,
        Err(DiscoveryError::TooLarge)
    );
    assert_eq!(task.await.unwrap().len(), 1);
}

#[tokio::test]
async fn ollama_fails_closed_on_invalid_lists_and_shares_one_response_budget() {
    for data in [
        json!({}),
        json!({"models":[{"id":"not-ollama"}]}),
        json!({"models":[],"has_more":true}),
        json!({"models":[tag("model")],"error":"PRIVATE"}),
        json!({"models":[tag("model")],"next_page_token":"PRIVATE"}),
    ] {
        let (base, task) = server(vec![reply(200, data)]).await;
        assert_eq!(
            discover(&base, format(), None).await,
            Err(DiscoveryError::InvalidList)
        );
        assert_eq!(task.await.unwrap().len(), 1);
    }
    for (response, expected) in [
        ("HTTP/1.1 302 Redirect\r\nLocation: https://private.invalid\r\nContent-Length: 0\r\n\r\n".to_owned(), DiscoveryError::Redirect),
        (reply(403, "PRIVATE"),DiscoveryError::Denied(403)),
        (reply(500, "PRIVATE"),DiscoveryError::Status(500)),
        (reply(200, "PRIVATE"),DiscoveryError::InvalidList),
        ("HTTP/1.1 200 OK\r\nContent-Length: 4194304\r\n\r\n".to_owned(),DiscoveryError::TooLarge),
    ] {
        let (base, task)=server(vec![reply(200,json!({"models":[tag("a"),tag("b")]})),response]).await;
        let err=discover(&base,format(),None).await.unwrap_err();
        assert_eq!(err,expected);
        assert!(!err.to_string().to_ascii_lowercase().contains("private"));
        assert_eq!(task.await.unwrap().len(),2);
    }
}

async fn server(replies: Vec<String>) -> (String, JoinHandle<Vec<(String, Value)>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}/team/v1", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let mut requests = Vec::new();
        for response in replies {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                bytes.push(socket.read_u8().await.unwrap());
                assert!(bytes.len() < 8192);
            }
            let head = String::from_utf8(bytes).unwrap().to_ascii_lowercase();
            assert!(!head.contains("authorization") && !head.contains("api-key"));
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map(|s| s.parse::<usize>().unwrap())
                .unwrap_or(0);
            assert!(length < 512);
            let data = if length == 0 {
                assert!(head.starts_with("get /team/api/tags http/1.1"));
                Value::Null
            } else {
                assert!(head.starts_with("post /team/api/show http/1.1"));
                assert!(head.contains("content-type: application/json"));
                let mut data = vec![0; length];
                socket.read_exact(&mut data).await.unwrap();
                serde_json::from_slice(&data).unwrap()
            };
            requests.push((head, data));
            socket.write_all(response.as_bytes()).await.unwrap();
        }
        requests
    });
    (base, task)
}

#[tokio::test]
async fn ollama_lists_only_installed_local_completion_models_with_bounded_configuration() {
    let mut remote = tag("remote:latest");
    remote["remote_host"] = json!("https://remote.invalid");
    let tags = json!({"models":[tag("org/coder:7b"), tag("org/coder:7b"), tag("a:latest"),
        tag("embed"), tag("removed"), remote, tag("x:cloud"), tag("z:20b-cloud"),
        tag("foo:local"), tag("bad\nid"), tag("sk-private"), tag("host.invalid/user/model")],
        "next":"https://never.invalid"});
    let (base, task) = server(vec![
        reply(200, tags),
        reply(
            200,
            json!({"capabilities":["completion"],"model_info":{"x.context_length":131072}}),
        ),
        reply(200, json!({"capabilities":["embedding"]})),
        reply(
            200,
            json!({"capabilities":["vision","tools","thinking","completion"],
            "serving_context_length":16384,"model_info":{"llama.context_length":65536},
            "parameters":"temperature 0.2\n num_ctx 8192","template":"PRIVATE",
            "upstream":"PRIVATE","pricing":{"prompt":"0.9"}}),
        ),
        reply(404, "PRIVATE"),
    ])
    .await;
    let result = discover(&base, format(), None).await.unwrap();
    let sent = task.await.unwrap();
    assert_eq!(
        sent.iter()
            .map(|(_, body)| body.clone())
            .collect::<Vec<_>>(),
        [
            Value::Null,
            json!({"model":"a:latest"}),
            json!({"model":"embed"}),
            json!({"model":"org/coder:7b"}),
            json!({"model":"removed"}),
        ]
    );
    assert_eq!(serde_json::to_value(result.source).unwrap(), "ollama");
    assert_eq!(result.omitted, 10);
    assert_eq!(result.models.len(), 2);
    let first = &result.models[0];
    let second = &result.models[1];
    assert_eq!(first.id, "a:latest");
    assert_eq!(
        (first.context_window, first.tools, first.vision),
        (Some(4096), Some(false), Some(false))
    );
    assert_eq!(second.id, "org/coder:7b");
    assert_eq!(
        (second.context_window, second.tools, second.vision),
        (Some(8192), Some(true), Some(true))
    );
    for row in &result.models {
        assert!(row.pdf.is_none() && row.reasoning.is_none() && row.efforts.is_none());
        assert!(row.upstream.is_none() && row.max_output.is_none());
        assert!(row.input_cost_per_mtok.is_none() && row.output_cost_per_mtok.is_none());
    }
    assert!(!serde_json::to_string(&result)
        .unwrap()
        .to_ascii_lowercase()
        .contains("private"));
}
