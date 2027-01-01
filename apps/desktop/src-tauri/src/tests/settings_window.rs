use super::*;
use crate::settings_window::{workbench_target, LABEL};
use tauri::{ipc::InvokeResponseBody, EventTarget};

fn display() -> Value {
    json!({
        "colorScheme":"dark","themePreset":"default","uiFont":"system","codeFont":"system",
        "textRendering":"default","zoom":100,"pinchZoom":true,"reduceMotion":"system","screenReader":"auto","timelineWidth":"focused",
        "highReadability":false,"wrapCodeBlocks":false,"wrapFileLines":true,"wrapProseLines":false,"foldUserMessages":false,
        "timelineShell":"expanded","timelineEdits":"separate","timelineReasoning":"grouped",
        "timelineWorkers":"grouped","timelineNotices":"hidden","timelineTools":"separate",
        "timelineCommentary":"grouped","turnTokens":"off",
        "scrollToBottomOnSubmit":true,"rememberTranscriptPosition":false,
        "findPreviews":true,"interfaceLayout":"side","inboxNeedsAttentionOnly":false,
        "sidebarVisible":true,"rememberChatPanels":true
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn isolated_settings_window_reuses_one_child_and_the_live_workbench_channel() {
    let (tx, rx) = std::sync::mpsc::channel();
    let app = crate::with_commands(
        mock_builder().channel_interceptor(move |view, id, _, body| {
            let InvokeResponseBody::Json(raw) = body else {
                panic!("Expected JSON")
            };
            let data: Value = serde_json::from_str(raw).unwrap();
            tx.send((view.label().to_string(), id.0, data)).unwrap();
            true
        }),
    )
    .build(mock_context_with_updater_plugin())
    .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let open = |tab: &str, actions: &str| {
        invoke_ipc(
            &main,
            "open_settings_window",
            json!({"actions":actions,"preferences":display(),"tab":tab}),
        )
    };
    let sync =
        |value: Value| invoke_ipc(&main, "sync_settings_window", json!({"preferences":value}));
    assert_eq!(
        sync(display()).unwrap_err(),
        "The settings window is closed."
    );
    assert!(open("transcript", "__CHANNEL__:9").is_err());
    assert!(app.get_webview_window(LABEL).is_none());
    open("appearance", "__CHANNEL__:10").unwrap();
    let child = app.get_webview_window(LABEL).unwrap();
    let subscribe =
        |id: &str| invoke_ipc(&child, "subscribe_settings_window", json!({"updates":id}));
    subscribe("__CHANNEL__:21").unwrap();
    let receive = || rx.recv_timeout(EVENT_TIMEOUT).unwrap();
    assert_eq!(
        receive(),
        (
            LABEL.to_owned(),
            21,
            json!({"tab":"appearance","preferences":display()})
        )
    );

    let submit =
        |action: Value| invoke_ipc(&child, "settings_window_action", json!({"action":action}));
    let change = json!({"type":"change","patch":{"themePreset":"warm","zoom":110}});
    submit(change.clone()).unwrap();
    assert_eq!(receive(), ("main".to_owned(), 10, change));
    let mut current = display();
    current["themePreset"] = json!("warm");
    current["zoom"] = json!(110);
    sync(current.clone()).unwrap();
    assert_eq!(
        receive(),
        (
            LABEL.to_owned(),
            21,
            json!({"tab":null,"preferences":current})
        )
    );
    // Remount replaces the subscriber. Reopening retargets the same window
    // and only the latest main callback can receive a child action.
    subscribe("__CHANNEL__:22").unwrap();
    assert_eq!(
        receive(),
        (
            LABEL.to_owned(),
            22,
            json!({"tab":"appearance","preferences":current})
        )
    );
    open("timeline", "__CHANNEL__:11").unwrap();
    assert_eq!(app.webview_windows().len(), 2);
    assert_eq!(
        receive(),
        (
            LABEL.to_owned(),
            22,
            json!({"tab":"timeline","preferences":display()})
        )
    );
    let remember = json!({"type":"change","patch":{"rememberTranscriptPosition":true}});
    submit(remember.clone()).unwrap();
    assert_eq!(receive(), ("main".to_owned(), 11, remember));
    for enabled in [true, false] {
        let pinch = json!({"type":"change","patch":{"pinchZoom":enabled}});
        submit(pinch.clone()).unwrap();
        assert_eq!(receive(), ("main".to_owned(), 11, pinch));
        let readable = json!({"type":"change","patch":{"highReadability":enabled}});
        submit(readable.clone()).unwrap();
        assert_eq!(receive(), ("main".to_owned(), 11, readable));
        let attention = json!({"type":"change","patch":{"inboxNeedsAttentionOnly":enabled}});
        submit(attention.clone()).unwrap();
        assert_eq!(receive(), ("main".to_owned(), 11, attention));
    }
    for wrap in [true, false] {
        let prose = json!({"type":"change","patch":{"wrapProseLines":wrap}});
        submit(prose.clone()).unwrap();
        assert_eq!(receive(), ("main".to_owned(), 11, prose));
    }
    for level in ["summary", "detailed", "off"] {
        let tokens = json!({"type":"change","patch":{"turnTokens":level}});
        submit(tokens.clone()).unwrap();
        assert_eq!(receive(), ("main".to_owned(), 11, tokens));
    }
    let inline = json!({"type":"open","tab":"providers"});
    submit(inline.clone()).unwrap();
    assert_eq!(receive(), ("main".to_owned(), 11, inline.clone()));
    assert_eq!(
        invoke_ipc(
            &child,
            "settings_window_control",
            json!({"control":"isMaximized"})
        )
        .unwrap(),
        json!(false)
    );
    for bad in [
        json!({"type":"change","patch":{"autoAcceptPermissions":true}}),
        json!({"type":"change","patch":{"terminalShell":"bad"}}),
        json!({"type":"change","patch":{"colorScheme":"light","openTabs":[]}}),
        json!({"type":"change","patch":{"zoom":101}}),
        json!({"type":"change","patch":{"uiFont":[]}}),
        json!({"type":"change","patch":{"findPreviews":"true"}}),
        json!({"type":"change","patch":{"inboxNeedsAttentionOnly":"true"}}),
        json!({"type":"change","patch":{"inboxNeedsAttentionOnly":1}}),
        json!({"type":"change","patch":{"interfaceLayout":"inbox","inboxNeedsAttentionOnly":null}}),
        json!({"type":"change","patch":{"highReadability":"true"}}),
        json!({"type":"change","patch":{"highReadability":1}}),
        json!({"type":"change","patch":{"timelineWidth":"wide","highReadability":null}}),
        json!({"type":"change","patch":{"wrapProseLines":"true"}}),
        json!({"type":"change","patch":{"wrapProseLines":1}}),
        json!({"type":"change","patch":{"wrapFileLines":false,"wrapProseLines":null}}),
        json!({"type":"change","patch":{"pinchZoom":"true"}}),
        json!({"type":"change","patch":{"pinchZoom":0}}),
        json!({"type":"change","patch":{"pinchZoom":true,"providerKey":"private"}}),
        json!({"type":"change","patch":{"rememberTranscriptPosition":"true"}}),
        json!({"type":"change","patch":{"rememberTranscriptPosition":{"turn":"private"}}}),
        json!({"type":"change","patch":{"timelineShell":1}}),
        json!({"type":"change","patch":{"timelineReasoning":"separate"}}),
        json!({"type":"change","patch":{"timelineWorkers":"expanded"}}),
        json!({"type":"change","patch":{"timelineNotices":"expanded"}}),
        json!({"type":"change","patch":{"timelineTools":"expanded"}}),
        json!({"type":"change","patch":{"timelineCommentary":"expanded"}}),
        json!({"type":"change","patch":{"turnTokens":true}}),
        json!({"type":"change","patch":{"turnTokens":"detailed "}}),
        json!({"type":"change","patch":{"turnTokens":{"tokens":123}}}),
        json!({"type":"change","patch":{}}),
        json!({"type":"change","patch":{"colorScheme":"light"},"payload":"sneak"}),
        json!({"type":"open","tab":"../../../bad"}),
        json!({"type":"open","tab":"appearance","path":"file://removed"}),
        json!({"type":"set_permissions"}),
    ] {
        assert!(submit(bad.clone()).is_err(), "{bad}");
    }
    let mut extra = display();
    extra["latestDraft"] = json!("private");
    assert!(sync(extra).is_err());
    let mut missing = display();
    assert_eq!(missing.as_object().unwrap().len(), 30);
    let mut without_pinch = display();
    without_pinch.as_object_mut().unwrap().remove("pinchZoom");
    assert!(sync(without_pinch).is_err());
    let mut without_attention = display();
    without_attention
        .as_object_mut()
        .unwrap()
        .remove("inboxNeedsAttentionOnly");
    assert!(sync(without_attention).is_err());
    let mut invalid_attention = display();
    invalid_attention["inboxNeedsAttentionOnly"] = json!({"enabled": true});
    assert!(sync(invalid_attention).is_err());
    let mut old = display();
    old.as_object_mut().unwrap().remove("highReadability");
    assert!(sync(old).is_err());
    let mut malformed = display();
    malformed["highReadability"] = json!({"text":"private"});
    assert!(sync(malformed).is_err());
    missing.as_object_mut().unwrap().remove("turnTokens");
    assert!(sync(missing).is_err());
    let mut legacy = display();
    legacy.as_object_mut().unwrap().remove("wrapProseLines");
    assert!(sync(legacy).is_err());
    let mut invalid = display();
    invalid["turnTokens"] = json!(null);
    assert!(sync(invalid).is_err());
    assert!(sync(json!({"timelineWidth":"wide"})).is_err());
    assert!(rx.try_recv().is_err());
    crate::settings_window::disconnect(app.handle());
    assert!(submit(inline).is_err());
    assert!(sync(display()).is_err());
    assert!(rx.try_recv().is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn even_local_child_webviews_cannot_invoke_workbench_commands_or_plugins() {
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let view = |label: &str| {
        WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap()
    };
    let main = view("main");
    let child = view(LABEL);
    let browser = view("browser-6");
    for view in [&child, &browser] {
        for name in [
            "bootstrap",
            "open_mcp_app_chat",
            "inspect_mcp_app_request",
            "resolve_mcp_app_request",
            "send_prompt",
            "terminal_open",
            "browser_open_terminal_link",
            "browser_open_preview_link",
            "terminal_attach",
            "open_in_terminal",
            "list_mcp_prompts",
            "list_session_jobs",
            "read_session_job",
            "stop_session_job",
            "prepare_model_setup",
            "complete_model_setup",
            "cancel_model_setup",
            "preview_provider_models",
            "add_provider_model",
            "cancel_provider_models",
            "begin_dictation",
            "end_dictation",
            "set_close_to_tray",
            "install_update",
            "save_provider",
            "read_image_attachment",
            "read_user_draft",
            "read_chat_recording",
            "remote_start",
            "remote_set_screen_active",
            "resolve_permission",
            "open_settings_window",
            "sync_settings_window",
            "arbitrary_command",
        ] {
            assert_eq!(
                invoke_ipc(view, name, json!({})).unwrap_err(),
                "This command is unavailable from this window.",
                "{name}"
            );
        }
    }
    for view in [&main, &browser] {
        for name in [
            "settings_window_action",
            "subscribe_settings_window",
            "settings_window_control",
        ] {
            assert_eq!(
                invoke_ipc(view, name, json!({})).unwrap_err(),
                "This command is unavailable from this window.",
                "{name}"
            );
        }
    }
    assert!(workbench_target(&EventTarget::app()));
    assert!(workbench_target(&EventTarget::webview("main")));
    assert!(!workbench_target(&EventTarget::webview(LABEL)));
    assert!(!workbench_target(&EventTarget::webview("browser-1")));
}

#[test]
fn screen_reader_detection_belongs_to_the_main_window_only() {
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let child = WebviewWindowBuilder::new(&app, LABEL, Default::default())
        .build()
        .unwrap();
    assert!(invoke_ipc(&main, "screen_reader_active", json!({}))
        .unwrap()
        .is_boolean());
    assert!(invoke_ipc(&child, "screen_reader_active", json!({})).is_err());
}
