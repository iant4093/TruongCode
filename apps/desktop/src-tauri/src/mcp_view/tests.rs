use super::*;
use crate::tests::invoke_ipc_from;
use serde_json::json;
use tauri::test::{mock_builder, mock_context, noop_assets};

fn sample() -> Payload {
    Payload {
        html: "<p>Local preview</p>".into(),
        input: json!({"x": 1}),
        result: json!({"content":[{"type":"text","text":"value"}]}),
    }
}

#[test]
fn shell_never_interprets_payload_as_host_markup() {
    let attack = "</sCrIpT><img src=x onerror=BAD><!--&__BRIDGE__\u{2028}";
    let payload = Payload {
        html: attack.to_owned(),
        input: json!({"__proto__": attack}),
        result: json!({"content":[{"type":"text","text":attack}]}),
    };
    let html = String::from_utf8(document::shell(payload).unwrap()).unwrap();
    assert!(!html.contains(attack));
    assert!(!html.contains("<img src=x"));
    assert_eq!(html.matches("</script>").count(), 2);
    let data = html
        .split_once("id=\"payload\">")
        .unwrap()
        .1
        .split_once("</script>")
        .unwrap()
        .0;
    let parsed: Value = serde_json::from_str(data).unwrap();
    assert_eq!(parsed["html"], attack);
    assert_eq!(parsed["input"]["__proto__"], attack);
    assert_eq!(parsed["result"]["content"][0]["text"], attack);
}

#[test]
fn invalid_oversized_and_deep_views_never_reach_the_shell() {
    let mut deep = json!(0);
    for _ in 0..66 {
        deep = json!([deep]);
    }
    for payload in [
        Payload {
            html: " ".into(),
            ..sample()
        },
        Payload {
            html: "private".repeat(160_000),
            ..sample()
        },
        Payload {
            input: json!(null),
            ..sample()
        },
        Payload {
            input: json!({"private": "x".repeat(1024*1024)}),
            ..sample()
        },
        Payload {
            result: json!({"content": "private"}),
            ..sample()
        },
        Payload {
            result: json!({"content":[deep]}),
            ..sample()
        },
        Payload {
            result: json!({"content":[{"text": "x".repeat(1024*1024)}]}),
            ..sample()
        },
    ] {
        assert!(!document::shell(payload).unwrap_err().contains("private"));
    }
}

fn request(url: &str) -> Request<Vec<u8>> {
    Request::get(url).body(Vec::new()).unwrap()
}

#[test]
fn exact_window_and_single_use_address_with_no_replay_or_side_loads() {
    let views = Views::default();
    let mut item = Preview::new(sample()).unwrap();
    let label = item.label.clone();
    let address = item.address.clone();
    for bad in [
        "https://example.invalid/",
        "file:///data/local",
        "tauri://localhost/",
        "ipc://localhost/",
        "about:srcdoc",
        "javascript:alert(1)",
        "tcmcp://localhost/other",
    ] {
        assert!(!item.navigate(&Url::parse(bad).unwrap()));
    }
    assert!(item.navigate(&address));
    assert!(!item.navigate(&address));
    views.replace(item).unwrap();
    for other in ["main", "settings", "browser-1", "mcp-view-other"] {
        assert!(views.serve(other, request(address.as_str())).is_none());
    }
    for extra in ["/", "?edit", "?x=1", ".js"] {
        assert!(views
            .serve(&label, request(&format!("{address}{extra}")))
            .is_none());
    }
    let post = Request::post(address.as_str()).body(Vec::new()).unwrap();
    assert!(views.serve(&label, post).is_none());
    let get = Request::get(address.as_str()).body(vec![1]).unwrap();
    assert!(views.serve(&label, get).is_none());
    let hit = document::response(views.serve(&label, request(address.as_str())));
    let replay = document::response(views.serve(&label, request(address.as_str())));
    assert_eq!(hit.status(), 200);
    assert_eq!(replay.status(), 404);
    assert!(replay.body().is_empty());
    assert_eq!(replay.headers(), hit.headers());
    let csp = hit.headers()["content-security-policy"].to_str().unwrap();
    for rule in [
        "default-src 'none'",
        "frame-src 'none'",
        "frame-ancestors 'none'",
        "form-action 'none'",
        "worker-src 'none'",
        "base-uri 'none'",
        "connect-src 'none'",
    ] {
        assert!(csp.contains(rule), "{rule}");
    }
    assert!(!csp.contains("unsafe-eval"));
    assert!(!csp.contains("https:"));
    assert_eq!(hit.headers()["cache-control"], "no-store");
    assert_eq!(hit.headers()["referrer-policy"], "no-referrer");
    assert!(views
        .current(&label, |item| item
            .navigate(&Url::parse("about:srcdoc").unwrap()))
        .unwrap());
}

#[test]
fn custom_uri_requires_initial_navigation_and_is_claimed_by_one_reader() {
    let views = Views::default();
    let item = Preview::new(sample()).unwrap();
    let label = item.label.clone();
    let address = item.address.clone();
    views.replace(item).unwrap();
    assert!(views.serve(&label, request(address.as_str())).is_none());
    let url = if cfg!(windows) {
        Url::parse(&format!("https://tcmcp.localhost{}", address.path())).unwrap()
    } else {
        address.clone()
    };
    assert_eq!(
        views.current(&label, |item| item.navigate(&url)),
        Some(true)
    );
    let winners = std::thread::scope(|scope| {
        let readers: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| views.serve(&label, request(address.as_str())).is_some()))
            .collect();
        readers
            .into_iter()
            .map(|thread| usize::from(thread.join().unwrap()))
            .sum::<usize>()
    });
    assert_eq!(winners, 1);
    let child = Url::parse("about:srcdoc").unwrap();
    assert_eq!(
        views.current(&label, |item| item.navigate(&child)),
        Some(true)
    );
    assert_eq!(
        views.current(&label, |item| item.navigate(&child)),
        Some(false)
    );
    assert_eq!(
        views.current(&label, |item| item.navigate(&url)),
        Some(false)
    );
}

#[test]
fn late_old_cleanup_cannot_retire_a_new_preview() {
    let views = Views::default();
    let old = Preview::new(sample()).unwrap();
    let old_label = old.label.clone();
    let old_address = old.address.clone();
    let new = Preview::new(sample()).unwrap();
    let label = new.label.clone();
    let address = new.address.clone();
    views.replace(old).unwrap();
    assert_eq!(views.replace(new).unwrap().as_ref(), Some(&old_label));
    assert_eq!(views.retire(Some(&old_label)), None);
    assert!(views
        .serve(&old_label, request(old_address.as_str()))
        .is_none());
    assert!(views.serve(&label, request(old_address.as_str())).is_none());
    assert_eq!(views.retire(None).as_ref(), Some(&label));
    assert!(views.serve(&label, request(address.as_str())).is_none());
}

#[tokio::test]
async fn native_preview_has_no_workbench_command_grant_and_disconnect_revokes_it() {
    let builder = mock_builder().invoke_handler(crate::settings_window::scoped(|_| {
        panic!("preview reached a privileged command")
    }));
    let app = attach(builder).build(mock_context(noop_assets())).unwrap();
    show(app.handle(), sample(), &|| true).unwrap();
    let views = app.state::<Views>();
    let label = views.0.lock().unwrap().as_ref().unwrap().label.clone();
    let window = app.get_webview_window(&label).unwrap();
    let address = views.current(&label, |item| item.address.clone()).unwrap();
    // The preview opts into HTTPS on WebView2. A plain HTTP workbench URL
    // hits the framework ACL before the window-scoped dispatcher.
    let origin = if cfg!(any(windows, target_os = "android")) {
        Url::parse(&format!("https://{SCHEME}.localhost{}", address.path())).unwrap()
    } else {
        address
    };
    let foreign = Url::parse(&format!("http://{SCHEME}.localhost{}", origin.path())).unwrap();
    for command in [
        "bootstrap",
        "browser_open_external",
        "settings_window_action",
        "send_prompt",
        "terminal_open",
        "resolve_permission",
        "list_mcp_prompts",
        "list_mcp_app_views",
        "open_mcp_app_view",
    ] {
        assert_eq!(
            invoke_ipc_from(&window, command, json!({}), origin.clone()).unwrap_err(),
            "This command is unavailable from this window."
        );
        let framework_denial = if cfg!(debug_assertions) {
            format!("{command} not allowed. Plugin not found")
        } else {
            format!("Command {command} not allowed by ACL")
        };
        assert_eq!(
            invoke_ipc_from(&window, command, json!({}), foreign.clone()).unwrap_err(),
            framework_denial
        );
    }
    let capabilities: Value =
        serde_json::from_str(include_str!("../../capabilities/default.json")).unwrap();
    assert_eq!(capabilities["webviews"], json!(["main"]));
    assert!(capabilities.get("windows").is_none());
    disconnect(app.handle());
    assert!(views.current(&label, |_| ()).is_none());
    disconnect(app.handle());
}
