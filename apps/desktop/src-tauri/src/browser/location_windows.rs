//! WebView2 SourceChanged is delivered on the controller's UI thread,
//! including same-document transitions without NavigationStarting.
use super::NativeChange;
use std::rc::Rc;
use tauri::webview::PlatformWebview;
use webview2_com::{
    take_pwstr, Microsoft::Web::WebView2::Win32::ICoreWebView2, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, SourceChangedEventHandler,
};

pub(super) struct Watch {
    view: ICoreWebView2,
    token: i64,
    starting: Option<i64>,
    completed: Option<i64>,
}

impl Watch {
    pub(super) fn install(
        platform: PlatformWebview,
        changed: impl Fn(NativeChange) + 'static,
    ) -> Option<Self> {
        // SAFETY: with_webview supplies this tab's live controller on its
        // owning UI thread. The registry and callbacks stay on that thread.
        let view = unsafe { platform.controller().CoreWebView2() }.ok()?;
        let native = Rc::new(changed);
        let changed = Rc::clone(&native);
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
            changed(NativeChange::SameDocument(take_pwstr(url)));
            Ok(())
        }));
        let mut token = 0;
        // SAFETY: Registration retains the handler and initializes this token.
        unsafe { view.add_SourceChanged(&handler, &mut token) }.ok()?;
        let mut watch = Self {
            view,
            token,
            starting: None,
            completed: None,
        };

        let starting = Rc::clone(&native);
        let handler = NavigationStartingEventHandler::create(Box::new(move |_, event| {
            let Some(event) = event else { return Ok(()) };
            let mut key = 0;
            let mut url = Default::default();
            // SAFETY: Both out-parameters are local to this UI callback.
            // WebView2 allocates Uri on success, consumed once by take_pwstr.
            unsafe {
                event.NavigationId(&mut key)?;
                event.Uri(&mut url)?;
            }
            starting(NativeChange::Started(key, take_pwstr(url)));
            Ok(())
        }));
        // SAFETY: The registering controller retains the callback. Store the
        // token on success so a partial installation is also removed in Drop.
        unsafe { watch.view.add_NavigationStarting(&handler, &mut token) }.ok()?;
        watch.starting = Some(token);
        let handler = NavigationCompletedEventHandler::create(Box::new(move |source, event| {
            let (Some(source), Some(event)) = (source, event) else {
                return Ok(());
            };
            let mut key = 0;
            let mut url = Default::default();
            let mut success = Default::default();
            // SAFETY: The event source is valid for the callback. The
            // Source output belongs to us after the successful property read.
            unsafe {
                event.NavigationId(&mut key)?;
                event.IsSuccess(&mut success)?;
                source.Source(&mut url)?;
            }
            native(NativeChange::Ended(
                key,
                Some(take_pwstr(url)),
                Some(success.as_bool()),
            ));
            Ok(())
        }));
        // SAFETY: Same controller and UI thread as the other registrations.
        unsafe { watch.view.add_NavigationCompleted(&handler, &mut token) }.ok()?;
        watch.completed = Some(token);
        Some(watch)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: This is the registering view and matching token. Watch is
        // dropped on the UI thread before the controller closes.
        unsafe {
            if let Some(token) = self.completed {
                let _ = self.view.remove_NavigationCompleted(token);
            }
            if let Some(token) = self.starting {
                let _ = self.view.remove_NavigationStarting(token);
            }
            let _ = self.view.remove_SourceChanged(self.token);
        }
    }
}
