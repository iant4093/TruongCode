//! Optional stderr diagnostics for a packaged launch. The ordinary window
//! trace never inspects the page. Only the installer check requests setup.
use std::{io::Write, time::Duration};
use tauri::{Manager, Runtime, WebviewWindow};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trace {
    Off,
    Lifecycle,
    Setup,
}

fn from_setting(value: Option<&str>) -> Trace {
    match value {
        Some("1") => Trace::Lifecycle,
        Some("setup") => Trace::Setup,
        _ => Trace::Off,
    }
}

fn setting() -> Trace {
    from_setting(std::env::var("TRUONGCODE_WINDOW_TRACE").ok().as_deref())
}

/// Never log page contents, raw errors, IPC payloads, paths or titles.
pub(super) fn stage(name: &'static str) {
    if setting() != Trace::Off {
        let _ = writeln!(std::io::stderr().lock(), "tc-window {name}");
    }
}

fn ready(raw: &str) -> bool {
    // WKWebView and WebView2 differ in JSON-string wrapping.
    matches!(raw.trim(), "true" | "\"true\"")
}

pub(super) fn observe_setup<R: Runtime>(window: &WebviewWindow<R>) {
    if setting() != Trace::Setup || window.label() != "main" {
        return;
    }
    let handle = window.app_handle().clone();
    tauri::async_runtime::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(65), async {
            let mut previous = false;
            loop {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let Some(main) = handle.get_webview_window("main") else {
                    return;
                };
                let (tx, mut rx) = tokio::sync::mpsc::channel(1);
                if main
                    .eval_with_callback(include_str!("window_trace.js"), move |raw| {
                        let _ = tx.try_send(ready(&raw));
                    })
                    .is_err()
                {
                    previous = false;
                    continue;
                }
                // Do not hold a window alive while shutdown is in progress.
                drop(main);
                let current = rx.recv().await == Some(true);
                if previous && current {
                    stage("onboarding-ready");
                    return;
                }
                previous = current;
            }
        })
        .await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn launch_trace_requires_deliberate_setup_and_a_true_boolean() {
        for value in [
            None,
            Some(""),
            Some("true"),
            Some("Setup"),
            Some("setup "),
            Some("on"),
        ] {
            assert!(from_setting(value) == Trace::Off);
        }
        assert!(from_setting(Some("1")) == Trace::Lifecycle);
        assert!(from_setting(Some("setup")) == Trace::Setup);
        assert!(ready("true"));
        assert!(ready(" \"true\"\n"));
        for value in [
            "",
            "null",
            "false",
            "\"false\"",
            "1",
            "{\"ready\":true}",
            "truefalse",
            "true\npath",
        ] {
            assert!(!ready(value));
        }
    }
}
