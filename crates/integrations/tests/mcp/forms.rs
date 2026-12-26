//! The same stateless fixture is served by both the test executable and
//! the loopback HTTP server. No credentials or real service are involved.

use super::*;
use opencode_integrations::mcp::{
    McpForm, McpFormAnswer, McpFormHandler, McpFormOutcome, McpProtocol,
};

const STATE: &str = "untrusted-state=%2F+&not-for-display";
const CAPS: &str = "io.modelcontextprotocol/clientCapabilities";

fn args(mode: i64) -> Value {
    json!({"place":{"label":"mcp-form"},"count":mode})
}

pub(super) fn reply(params: &Value) -> Value {
    let mode = params["arguments"]["count"].as_i64().unwrap();
    if params.get("inputResponses").is_some() && mode != 2 {
        if params["requestState"] != STATE
            || params["arguments"] != args(mode)
            || params["_meta"][CAPS]["elicitation"] != json!({"form":{}})
        {
            return json!({"resultType":"complete","isError":true,"content":[{"type":"text","text":"changed request"}]});
        }
        let value = &params["inputResponses"]["pick"];
        let summary = if value == &json!({"action":"decline"}) {
            "declined"
        } else if value
            == &json!({"action":"accept","content":{"name":"Ada","size":"m","count":3,"urgent":false,"tags":["b","a"]}})
        {
            "accepted"
        } else {
            "mismatched"
        };
        return json!({"resultType":"complete","content":[{"type":"text","text":summary}]});
    }
    let mut result = json!({"resultType":"input_required","requestState":STATE,
        "inputRequests":{"pick":{"method":"elicitation/create","params":{
            "mode":"form","message":"Pick","requestedSchema":{"type":"object","properties":{
                "name":{"type":"string","title":"Name","minLength":1},
                "size":{"type":"string","enum":["s","m"],"enumNames":["Small","Medium"]},
                "count":{"type":"integer","minimum":1},
                "urgent":{"type":"boolean","title":"boolean"},
                "tags":{"type":"array","items":{"type":"string","enum":["a","b"]}}
            },"required":["name"]}
        }}}
    });
    if mode == 3 {
        result["inputRequests"]["invisible"] = json!({"method":"elicitation/create","params":{"mode":"url","url":"https://site.invalid"}});
    }
    match mode {
        4 => result["inputRequests"] = json!({"bad":{"method":"elicitation/create","params":null}}),
        5 => {
            result["inputRequests"] = json!({"link":{"method":"elicitation/create","params":{"mode":"url","url":"https://site.invalid"}}})
        }
        6 => result["inputRequests"] = json!({"query":{"method":"roots/list"}}),
        7 => {
            result["inputRequests"] =
                json!({"other":{"method":"unknown","params":{"method":"elicitation/create"}}})
        }
        8 => result["inputRequests"] = json!([null, {"method":"elicitation/create"}]),
        _ => {}
    }
    result
}

enum Mode {
    Answer,
    Wait,
    Skip,
    Invalid,
    Cancel,
    Unavailable,
}
struct Broker {
    mode: Mode,
    started: CancellationToken,
    dropped: CancellationToken,
    calls: Mutex<Vec<(Uuid, String, McpTransport)>>,
}

impl Broker {
    fn new(mode: Mode) -> Arc<Self> {
        Arc::new(Self {
            mode,
            started: CancellationToken::new(),
            dropped: CancellationToken::new(),
            calls: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl McpFormHandler for Broker {
    async fn ask(&self, session_id: Uuid, call_id: &str, form: Arc<McpForm>) -> McpFormOutcome {
        let _guard = self.dropped.clone().drop_guard();
        self.calls
            .lock()
            .unwrap()
            .push((session_id, call_id.to_owned(), form.origin.transport));
        self.started.cancel();
        assert_eq!(form.origin.server, "calendar");
        assert_eq!(form.origin.tool, "ping");
        assert_eq!(form.prompts.len(), 6);
        let mut answers = Vec::new();
        for p in &form.prompts {
            assert!(!p.question.contains(STATE));
            let (selected, custom) = match p.header.as_str() {
                "name" => (vec![], Some("Ada".into())),
                "count" => (vec![], Some("3".into())),
                "size" => (vec![1], None),
                "urgent" => (vec![0], None),
                "tags" => (vec![1, 0], None),
                "Send?" => (vec![1], None),
                other => panic!("unexpected field: {other}"),
            };
            answers.push(McpFormAnswer { selected, custom });
        }
        form.validate(&answers).unwrap();
        match self.mode {
            Mode::Answer => McpFormOutcome::Answered(answers),
            Mode::Wait => std::future::pending().await,
            Mode::Skip => McpFormOutcome::Skipped,
            Mode::Invalid => McpFormOutcome::Answered(vec![]),
            Mode::Cancel => McpFormOutcome::Cancelled,
            Mode::Unavailable => McpFormOutcome::Unavailable,
        }
    }
}

#[tokio::test]
async fn round_trip_replays_only_original_arguments_and_validated_responses_on_both_transports() {
    let mock = HttpMock::stateless(None).await;
    let temp = TempDir::new().unwrap();
    for mut config in [
        stdio_config("calendar", "modern", None),
        mock.config("calendar"),
    ] {
        let manager = McpManager::with_timeout(SMALL_TIMEOUT);
        config.protocol = Some(McpProtocol::Modern);
        manager.connect(&config).await.unwrap();
        let tool = find_tool(&manager.tools(), "calendar_ping");
        let (mut ctx, permissions) = allowing_context(&temp);
        let broker = Broker::new(Mode::Answer);
        assert!(tool.execute(args(1), &ctx).await.is_err());
        let tool = find_tool(
            &manager.tools_with_form_handler(broker.clone()),
            "calendar_ping",
        );
        permissions.set_decision(PermissionDecision::Deny);
        assert!(matches!(
            tool.execute(args(1), &ctx).await,
            Err(ToolError::PermissionDenied { .. })
        ));
        permissions.set_decision(PermissionDecision::Allow);
        ctx.agent_mode = AgentMode::Plan;
        assert!(tool.execute(args(1), &ctx).await.is_err());
        assert!(!broker.started.is_cancelled());
        ctx.agent_mode = AgentMode::Build;
        assert_eq!(
            tool.execute(args(1), &ctx).await.unwrap().content,
            "accepted"
        );
        assert_eq!(
            broker.calls.lock().unwrap().as_slice(),
            [(ctx.session_id, ctx.call_id.clone(), config.transport)]
        );
        assert_eq!(permissions.recorded().len(), 3);
        manager.shutdown().await;
    }
    let requests = mock.recorded();
    assert_eq!(requests.len(), 5);
    for sent in &requests[..3] {
        assert!(sent.body["params"]["_meta"][CAPS]
            .get("elicitation")
            .is_none());
    }
    for sent in &requests[3..] {
        let params = &sent.body["params"];
        assert_eq!(params["_meta"][CAPS]["elicitation"], json!({"form":{}}));
        assert_eq!(params["name"], "ping");
        assert_eq!(params["arguments"], args(1));
        assert_eq!(sent.header("mcp-name"), Some("ping"));
        assert_eq!(sent.header("mcp-param-count"), Some("1"));
        assert_eq!(sent.header("mcp-param-place"), Some("mcp-form"));
        assert!(!sent
            .headers
            .iter()
            .any(|(_, v)| v.contains(STATE) || v.contains("Ada")));
    }
    assert_ne!(requests[3].body["id"], requests[4].body["id"]);
    assert!(requests[3].body["params"].get("inputResponses").is_none());
    assert!(requests[3].body["params"].get("requestState").is_none());
    assert_eq!(requests[4].body["params"]["requestState"], STATE);
    assert_eq!(
        requests[4].body["params"]["inputResponses"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    mock.stop().await;
}

#[tokio::test]
async fn skip_cancel_invalid_and_unsupported_rounds_never_assume_an_answer() {
    let temp = TempDir::new().unwrap();
    for (mode, case, asked, calls, declined) in [
        (Mode::Skip, 1, 1, 2, true),
        (Mode::Cancel, 1, 1, 1, false),
        (Mode::Invalid, 1, 1, 1, false),
        (Mode::Unavailable, 1, 1, 1, false),
        (Mode::Answer, 2, 3, 4, false),
        (Mode::Skip, 2, 1, 2, false),
        (Mode::Answer, 3, 0, 1, false),
    ] {
        let mock = HttpMock::stateless(None).await;
        let manager = McpManager::with_timeout(SMALL_TIMEOUT);
        let broker = Broker::new(mode);
        let mut config = mock.config("calendar");
        config.protocol = Some(McpProtocol::Modern);
        manager.connect(&config).await.unwrap();
        let tool = find_tool(
            &manager.tools_with_form_handler(broker.clone()),
            "calendar_ping",
        );
        let (ctx, _) = allowing_context(&temp);
        let result = tool.execute(args(case), &ctx).await;
        if declined {
            assert_eq!(result.unwrap().content, "declined");
        } else {
            let err = result.unwrap_err().to_string();
            assert!(
                !err.contains(STATE)
                    && !err.contains("Ada")
                    && !err.contains("https://site.invalid")
            );
        }
        assert_eq!(broker.calls.lock().unwrap().len(), asked);
        assert_eq!(
            mock.recorded()
                .iter()
                .filter(|r| r.rpc_method() == Some("tools/call"))
                .count(),
            calls
        );
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn dropping_retiring_and_cancelling_pending_requests_release_the_handler_without_an_rpc() {
    let temp = TempDir::new().unwrap();
    for case in 0..3 {
        let mock = HttpMock::stateless(None).await;
        let manager = McpManager::with_timeout(SMALL_TIMEOUT);
        let broker = Broker::new(Mode::Wait);
        let mut config = mock.config("calendar");
        config.protocol = Some(McpProtocol::Modern);
        manager.connect(&config).await.unwrap();
        let tool = find_tool(
            &manager.tools_with_form_handler(broker.clone()),
            "calendar_ping",
        );
        let (ctx, _) = allowing_context(&temp);
        let cancel = ctx.cancel.clone();
        let task = tokio::spawn(async move { tool.execute(args(1), &ctx).await });
        tokio::time::timeout(SMALL_TIMEOUT, broker.started.cancelled())
            .await
            .unwrap();
        match case {
            0 => cancel.cancel(),
            1 => assert!(manager.disconnect("calendar").await),
            _ => task.abort(),
        }
        let result = tokio::time::timeout(SMALL_TIMEOUT, task).await.unwrap();
        match case {
            0 => assert!(matches!(result.unwrap(), Err(ToolError::Cancelled))),
            1 => assert!(result.unwrap().is_err()),
            _ => assert!(result.unwrap_err().is_cancelled()),
        }
        assert!(broker.dropped.is_cancelled());
        assert_eq!(mock.recorded().len(), 3);
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn sharing_a_server_never_shares_the_tab_broker_even_for_matching_call_identifiers() {
    let mock = HttpMock::stateless(None).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut config = mock.config("calendar");
    config.protocol = Some(McpProtocol::Modern);
    manager.connect(&config).await.unwrap();
    let first = Broker::new(Mode::Answer);
    let second = Broker::new(Mode::Skip);
    let a = find_tool(
        &manager.tools_with_form_handler(first.clone()),
        "calendar_ping",
    );
    let b = find_tool(
        &manager.clone().tools_with_form_handler(second.clone()),
        "calendar_ping",
    );
    let headless = find_tool(&manager.tools(), "calendar_ping");
    assert_eq!(a.definition().name, headless.definition().name);
    assert_eq!(a.permission_action(), headless.permission_action());
    assert!(!a.is_read_only());
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let (accepted, declined, rejected) = tokio::join!(
        a.execute(args(1), &ctx),
        b.execute(args(1), &ctx),
        headless.execute(args(1), &ctx)
    );
    assert_eq!(accepted.unwrap().content, "accepted");
    assert_eq!(declined.unwrap().content, "declined");
    assert!(rejected.is_err());
    assert_eq!(first.calls.lock().unwrap().len(), 1);
    assert_eq!(second.calls.lock().unwrap().len(), 1);
    let requests = mock.recorded();
    let calls = requests
        .iter()
        .filter(|r| r.rpc_method() == Some("tools/call"))
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 5);
    assert_eq!(
        calls
            .iter()
            .filter(|r| r.body["params"]["_meta"][CAPS].get("elicitation").is_none())
            .count(),
        1
    );
    manager.shutdown().await;
    assert!(a.execute(args(1), &ctx).await.is_err());
    assert!(b.execute(args(1), &ctx).await.is_err());
    mock.stop().await;
}

#[tokio::test]
async fn legacy_tool_cannot_self_enable_stateless_user_input() {
    let temp = TempDir::new().unwrap();
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut config = stdio_config("calendar", "legacy_form", None);
    config.protocol = Some(McpProtocol::Legacy);
    manager.connect(&config).await.unwrap();
    let broker = Broker::new(Mode::Answer);
    let tool = find_tool(
        &manager.tools_with_form_handler(broker.clone()),
        "calendar_echo",
    );
    let (ctx, _) = allowing_context(&temp);
    let error = tool.execute(args(1), &ctx).await.unwrap_err();
    assert!(error
        .to_string()
        .contains("unsupported additional interaction"));
    assert!(!broker.started.is_cancelled());
    manager.shutdown().await;
}

#[tokio::test]
async fn unanswered_form_has_a_separate_hard_deadline_and_does_not_replay() {
    let temp = TempDir::new().unwrap();
    let mock = HttpMock::stateless(None).await;
    let manager = McpManager::with_timeouts(SMALL_TIMEOUT, Duration::from_secs(2));
    let mut config = mock.config("calendar");
    config.protocol = Some(McpProtocol::Modern);
    manager.connect(&config).await.unwrap();
    let broker = Broker::new(Mode::Wait);
    let tool = find_tool(
        &manager.tools_with_form_handler(broker.clone()),
        "calendar_ping",
    );
    let (ctx, _) = allowing_context(&temp);
    let job = tokio::spawn(async move { tool.execute(args(1), &ctx).await });
    tokio::time::timeout(SMALL_TIMEOUT, broker.started.cancelled())
        .await
        .unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(240)).await;
    tokio::task::yield_now().await;
    assert!(!broker.dropped.is_cancelled());
    tokio::time::advance(Duration::from_secs(61)).await;
    let err = tokio::time::timeout(SMALL_TIMEOUT, job)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    tokio::time::resume();
    assert!(matches!(err, ToolError::Timeout(_)));
    assert!(broker.dropped.is_cancelled());
    assert_eq!(mock.recorded().len(), 3);
    manager.shutdown().await;
    mock.stop().await;
}

#[derive(Default)]
struct Observer(Mutex<Vec<Uuid>>);

#[async_trait]
impl McpFormHandler for Observer {
    fn accepts_forms(&self) -> bool {
        false
    }
    fn input_rejected(&self, owner: Uuid) {
        self.0.lock().unwrap().push(owner);
    }
    async fn ask(&self, _: Uuid, _: &str, _: Arc<McpForm>) -> McpFormOutcome {
        panic!("the headless host must never receive form contents")
    }
}

#[tokio::test]
async fn observing_rejected_input_is_local_to_the_authorized_call_and_never_resumes_it() {
    let mock = HttpMock::stateless(None).await;
    let temp = TempDir::new().unwrap();
    for (mut config, protocol, name) in [
        (
            stdio_config("calendar", "modern", None),
            McpProtocol::Modern,
            "calendar_ping",
        ),
        (
            mock.config("calendar"),
            McpProtocol::Modern,
            "calendar_ping",
        ),
        (
            stdio_config("calendar", "legacy_form", None),
            McpProtocol::Legacy,
            "calendar_echo",
        ),
    ] {
        let manager = McpManager::with_timeout(SMALL_TIMEOUT);
        config.protocol = Some(protocol);
        manager.connect(&config).await.unwrap();
        let observer = Arc::new(Observer::default());
        let watched = find_tool(&manager.tools_with_form_handler(observer.clone()), name);
        let other = find_tool(&manager.tools(), name);
        let (mut ctx, permissions) = allowing_context(&temp);
        permissions.set_decision(PermissionDecision::Deny);
        assert!(matches!(
            watched.execute(args(1), &ctx).await,
            Err(ToolError::PermissionDenied { .. })
        ));
        permissions.set_decision(PermissionDecision::Allow);
        assert!(other.execute(args(1), &ctx).await.is_err());
        assert!(observer.0.lock().unwrap().is_empty());

        let mut rejected = Vec::new();
        for mode in [1, 3, 4, 5, 6, 7, 8] {
            ctx.session_id = Uuid::new_v4();
            let error = watched
                .execute(args(mode), &ctx)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("unsupported additional interaction"),
                "{error}"
            );
            assert!(!error.contains(STATE) && !error.contains("site.invalid"));
            if !matches!(mode, 6 | 7) {
                rejected.push(ctx.session_id);
            }
            assert_eq!(*observer.0.lock().unwrap(), rejected);
        }
        manager.shutdown().await;
    }
    let recorded = mock.recorded();
    let calls = recorded
        .iter()
        .filter(|r| r.rpc_method() == Some("tools/call"))
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 8);
    for sent in &recorded {
        let params = &sent.body["params"];
        assert!(params["_meta"][CAPS].get("elicitation").is_none());
        assert!(params.get("inputResponses").is_none() && params.get("requestState").is_none());
        assert!(!sent.body.to_string().contains(STATE));
    }
    mock.stop().await;
}
