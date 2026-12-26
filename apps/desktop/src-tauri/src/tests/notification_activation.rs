use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notification_activation_only_restores_the_existing_main_workbench() {
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let window = |label: &str| {
        WebviewWindowBuilder::new(&app, label, Default::default())
            .visible(false)
            .build()
            .unwrap()
    };
    let command = "reveal_notified_workbench";
    let child = window("chat-0");
    assert!(invoke_ipc(&child, command, json!({})).is_err());
    assert!(app.get_webview_window("main").is_none());
    let main = window("main");
    let settings = window(crate::settings_window::LABEL);
    let preview = window("browser-6");
    for other in [&child, &settings, &preview] {
        assert!(invoke_ipc(other, command, json!({})).is_err());
    }
    // No runtime or session state is installed. Revealing the workbench
    // cannot issue a turn, read a transcript, or decide a pending request.
    assert_eq!(invoke_ipc(&main, command, json!({})), Ok(Value::Null));
    assert_eq!(app.webview_windows().len(), 4);
}
