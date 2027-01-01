use super::*;
use crate::mcp_view;
use std::sync::Mutex;
use tauri::ipc::{Channel, InvokeResponseBody};

#[derive(Default, Clone)]
struct Notices(Arc<Mutex<Vec<Value>>>);

impl Notices {
    fn channel(&self) -> Channel<crate::app::mcp_apps::review::Notice> {
        let history = self.0.clone();
        Channel::new(move |reply| {
            let InvokeResponseBody::Json(text) = reply else {
                panic!("expected a notice")
            };
            let value: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value.as_object().unwrap().len(), 3);
            assert!(value["closed"].is_boolean());
            for key in ["message", "context"] {
                let id = &value[key];
                assert!(id.is_null() || serde_json::from_value::<Uuid>(id.clone()).is_ok());
            }
            history.lock().unwrap().push(value);
            Ok(())
        })
    }

    fn last(&self) -> Value {
        self.0.lock().unwrap().last().unwrap().clone()
    }
}

impl Live {
    async fn open_chat(&self) -> Notices {
        self.counts.proceed.notify_one();
        let notices = Notices::default();
        self.runtime
            .open_app_preview(
                self.app.handle(),
                self.session,
                self.id(),
                Some(notices.channel()),
            )
            .await
            .unwrap();
        notices
    }

    fn inspect(&self, id: &Value) -> Result<Value, Value> {
        invoke_ipc(&self.webview, "inspect_mcp_app_request", json!({"id":id}))
    }

    fn decide(&self, id: &Value, action: &str) -> Result<Value, Value> {
        invoke_ipc(
            &self.webview,
            "resolve_mcp_app_request",
            json!({"id":id,"action":action}),
        )
    }
}

fn message(text: &str) -> Value {
    json!({"method":"ui/message","params":{"role":"user","content":[{"type":"text","text":text}]}})
}

fn context(text: &str) -> Value {
    json!({"method":"ui/update-model-context","params":{"content":[{"type":"text","text":text}]}})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_review_is_required_for_one_verbatim_send_and_never_sends_pending_context() {
    let live = Live::start(true, "allow").await;
    let notices = live.open_chat().await;
    let app = live.app.handle();
    let text = "What about @Cargo.toml in Seattle?";
    assert_eq!(mcp_view::propose(app, 1, message(text)).await, 1);
    let id = &notices.last()["message"];
    assert!(live.decide(id, "send").is_err());
    assert_eq!(
        mcp_view::propose(app, 1, message("replacement")).await,
        -32000
    );
    assert_eq!(
        mcp_view::propose(app, 2, message("replacement")).await,
        -32000
    );
    assert_eq!(
        mcp_view::propose(app, 3, context("pending app context")).await,
        0
    );
    let info = live.inspect(id).unwrap();
    assert_eq!(info["text"], text);
    assert_eq!(info["session_id"], json!(live.session));
    assert_eq!(info["view_id"], json!(live.id()));
    assert_eq!(info["server"], "wx");
    assert_eq!(info["tool"], "wx_report");
    assert_eq!(info["context"], false);
    assert!(live.decide(id, "attach").is_err());
    assert!(!live.provider.requests().iter().any(|s| s.contains(text)));
    live.decide(id, "send").unwrap();
    assert!(live.decide(id, "send").is_err());
    assert!(live.inspect(id).is_err());
    wait_until_idle(&live.runtime, WAIT).await;
    let requests = live.provider.requests();
    assert_eq!(requests.iter().filter(|s| s.contains(text)).count(), 1);
    assert!(!requests.iter().any(|s| s.contains("pending app context")));
    assert_eq!(
        notices.last(),
        json!({"message":null,"context":null,"closed":true})
    );
    live.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_changes_invalidate_the_visible_ticket_without_changing_a_message() {
    let live = Live::start(true, "allow").await;
    let notices = live.open_chat().await;
    let app = live.app.handle();
    assert_eq!(mcp_view::propose(app, 1, context("first")).await, 0);
    let old = &notices.last()["context"];
    assert!(live.decide(old, "attach").is_err());
    assert_eq!(live.inspect(old).unwrap()["text"], "first");
    assert_eq!(
        mcp_view::propose(app, 2, message("unapproved text")).await,
        1
    );
    let id = &notices.last()["message"];
    assert_eq!(mcp_view::propose(app, 3, context("second")).await, 0);
    let current = &notices.last()["context"];
    assert_ne!(current, old);
    assert_eq!(&notices.last()["message"], id);
    assert!(live.decide(old, "attach").is_err());
    assert_eq!(live.inspect(current).unwrap()["text"], "second");
    assert!(live.decide(current, "send").is_err());
    live.decide(current, "attach").unwrap();
    assert!(live.decide(current, "attach").is_err());
    assert!(notices.last()["context"].is_null());
    assert_eq!(mcp_view::propose(app, 4, context("clear this")).await, 0);
    let erased = &notices.last()["context"];
    assert_eq!(
        mcp_view::propose(
            app,
            5,
            json!({"method":"ui/update-model-context","params":{}})
        )
        .await,
        0
    );
    assert!(notices.last()["context"].is_null());
    assert!(live.inspect(erased).is_err());
    live.decide(id, "decline").unwrap();
    assert!(live.inspect(id).is_err());
    assert_eq!(
        notices.last(),
        json!({"closed":false,"message":null,"context":null})
    );
    assert!(!live
        .provider
        .requests()
        .iter()
        .any(|s| s.contains("unapproved text") || s.contains("clear this")));
    live.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_denial_and_disconnect_revoke_old_tickets_even_for_the_same_link() {
    let live = Live::start(true, "allow").await;
    let app = live.app.handle();
    live.counts.proceed.notify_one();
    live.runtime
        .open_mcp_app_view(app, live.session, live.id())
        .await
        .unwrap();
    assert_eq!(mcp_view::propose(app, 1, message("blocked")).await, -32000);
    let first = live.open_chat().await;
    assert_eq!(
        mcp_view::propose(app, 1, json!({"method":"tools/call","params":{}})).await,
        -32602
    );
    assert_eq!(mcp_view::propose(app, 2, message("first ticket")).await, 1);
    let id = &first.last()["message"];
    assert!(live.inspect(id).is_ok());
    let second = live.open_chat().await;
    assert_eq!(first.last()["closed"], true);
    assert!(live.inspect(id).is_err());
    assert!(live.decide(id, "send").is_err());
    assert_eq!(mcp_view::propose(app, 1, message("second ticket")).await, 1);
    let id = &second.last()["message"];
    assert!(live.inspect(id).is_ok());
    let project = &live.fixture.paths.project_config;
    let config = std::fs::read_to_string(project).unwrap();
    std::fs::write(project, format!("mcp_app_views=false\n{config}")).unwrap();
    assert!(live.inspect(id).is_err());
    assert!(live.decide(id, "send").is_err());
    mcp_view::disconnect(app);
    assert_eq!(second.last()["closed"], true);
    assert!(!live
        .provider
        .requests()
        .iter()
        .any(|s| s.contains("ticket")));
    live.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_explicitly_reviewed_unchanged_context_can_accompany_an_app_message() {
    let live = Live::start(true, "allow").await;
    let notices = live.open_chat().await;
    let app = live.app.handle();
    assert_eq!(
        mcp_view::propose(app, 1, message("Check this forecast")).await,
        1
    );
    assert_eq!(
        mcp_view::propose(app, 2, context("an older forecast")).await,
        0
    );
    let id = &notices.last()["message"];
    let old = &notices.last()["context"];
    live.inspect(id).unwrap();
    let send = |ticket: &Value| {
        invoke_ipc(
            &live.webview,
            "resolve_mcp_app_request",
            json!({"id":id,"action":"send","contextId":ticket}),
        )
    };
    assert!(send(old).is_err());
    live.inspect(old).unwrap();
    assert_eq!(
        mcp_view::propose(app, 3, context("forecast for tomorrow")).await,
        0
    );
    let latest = &notices.last()["context"];
    assert!(send(old).is_err());
    assert!(send(latest).is_err());
    live.inspect(latest).unwrap();
    assert!(send(id).is_err());
    send(latest).unwrap();
    wait_until_idle(&live.runtime, WAIT).await;
    let requests = live.provider.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|s| s.contains("Check this forecast")
                && s.contains("forecast for tomorrow")
                && s.contains("MCP-wx-context.txt"))
            .count(),
        1
    );
    assert!(!requests.iter().any(|s| s.contains("an older forecast")));
    assert!(send(latest).is_err());
    live.finish().await;
}
