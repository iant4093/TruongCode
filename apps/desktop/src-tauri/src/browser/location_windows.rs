//! WebView2 SourceChanged is delivered on the controller's UI thread,
//! including same-document transitions without NavigationStarting.
use tauri::webview::PlatformWebview;
use webview2_com::{
    take_pwstr, Microsoft::Web::WebView2::Win32::ICoreWebView2, SourceChangedEventHandler,
};

pub(super) struct Watch {
    view: ICoreWebView2,
    token: i64,
}

impl Watch {
    pub(super) fn install(
        platform: PlatformWebview,
        changed: impl Fn(String) + 'static,
    ) -> Option<Self> {
        // SAFETY: with_webview supplies this tab's live controller on its
        // owning UI thread. The registry and callbacks stay on that thread.
        let view = unsafe { platform.controller().CoreWebView2() }.ok()?;
        let handler = SourceChangedEventHandler::create(Box::new(move |source, event| {
            let (Some(source), Some(event)) = (source, event) else {
                return Ok(());
            };
            let mut new_document = Default::default();
            let mut url = Default::default();
            // SAFETY: WebView2 supplies valid interfaces during this callback.
            // Both out-parameters point to initialized, exclusively owned
            // locals. take_pwstr frees the successful Source allocation once.
            unsafe {
                event.IsNewDocument(&mut new_document)?;
                if new_document.as_bool() {
                    return Ok(());
                }
                source.Source(&mut url)?;
            }
            changed(take_pwstr(url));
            Ok(())
        }));
        let mut token = 0;
        // SAFETY: Registration retains the handler and initializes this token.
        unsafe { view.add_SourceChanged(&handler, &mut token) }.ok()?;
        Some(Self { view, token })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: This is the registering view and matching token. Watch is
        // dropped on the UI thread before the controller closes.
        let _ = unsafe { self.view.remove_SourceChanged(self.token) };
    }
}
