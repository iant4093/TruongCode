//! A disposable, offline MCP App preview with no Tauri capability.
//! The custom protocol serves only the one window which owns the pending
//! document. No loopback listener, webview grants or persisted data.
mod document;
mod review;

use crate::app::mcp_apps::review::Review;
pub(crate) use review::{decide, inspect};

use serde_json::Value;
use std::sync::{Arc, Mutex};
use tauri::{
    http::{Method, Request},
    webview::{NewWindowResponse, PermissionResponse},
    AppHandle, Builder, Manager, Runtime, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};
use uuid::Uuid;

const SCHEME: &str = "tcmcp";
const UNAVAILABLE: &str = "Could not open the MCP App preview. Try opening it again.";

pub(crate) struct Payload {
    pub html: String,
    pub input: Value,
    pub result: Value,
}

struct Preview {
    label: String,
    address: Url,
    navigated: bool,
    frame_started: bool,
    document: Option<Vec<u8>>,
    review: Option<Arc<Review>>,
}

impl Preview {
    #[cfg(test)]
    fn new(payload: Payload) -> Result<Self, String> {
        Self::prepare(payload, None)
    }

    fn prepare(payload: Payload, review: Option<Arc<Review>>) -> Result<Self, String> {
        let label = format!("mcp-view-{}", Uuid::new_v4().simple());
        let address = Url::parse(&format!("{SCHEME}://localhost/{}", Uuid::new_v4().simple()))
            .map_err(|_| UNAVAILABLE)?;
        Ok(Self {
            label,
            address,
            navigated: false,
            frame_started: false,
            document: Some(document::render(payload, review.is_some())?),
            review,
        })
    }

    fn revoke(self) -> String {
        if let Some(review) = self.review {
            review.revoke();
        }
        self.label
    }

    fn navigate(&mut self, url: &Url) -> bool {
        // WKWebView also consults this hook for the embedded srcdoc.
        if url.as_str() == "about:srcdoc" {
            if !self.navigated || self.document.is_some() || self.frame_started {
                return false;
            }
            self.frame_started = true;
            return true;
        }
        if self.navigated {
            return false;
        }
        // WebView2 represents a custom scheme as https://scheme.localhost.
        // Wry converts it back before calling our protocol handler.
        let windows = cfg!(windows)
            && url.as_str() == format!("https://{SCHEME}.localhost{}", self.address.path());
        self.navigated = windows || self.address == *url;
        self.navigated
    }
}

#[derive(Clone, Default)]
struct Views(Arc<Mutex<Option<Preview>>>);

impl Views {
    fn replace(&self, preview: Preview) -> Result<Option<String>, String> {
        let mut slot = self.0.lock().map_err(|_| UNAVAILABLE)?;
        let previous = slot.replace(preview);
        drop(slot);
        Ok(previous.map(Preview::revoke))
    }

    fn retire(&self, label: Option<&str>) -> Option<String> {
        let mut slot = self.0.lock().ok()?;
        if label.is_some_and(|expected| slot.as_ref().is_none_or(|live| live.label != expected)) {
            return None;
        }
        let previous = slot.take();
        drop(slot);
        previous.map(Preview::revoke)
    }

    fn current<T>(&self, label: &str, operation: impl FnOnce(&mut Preview) -> T) -> Option<T> {
        let mut slot = self.0.lock().ok()?;
        slot.as_mut()
            .filter(|item| item.label == label)
            .map(operation)
    }

    fn serve(&self, label: &str, request: Request<Vec<u8>>) -> Option<Vec<u8>> {
        if request.method() != Method::GET || !request.body().is_empty() {
            return None;
        }
        self.current(label, |item| {
            let uri = request.uri();
            if !item.navigated
                || uri.scheme_str() != Some(SCHEME)
                || uri.authority().map(|authority| authority.as_str()) != Some("localhost")
                || uri.path_and_query().map(|path| path.as_str()) != Some(item.address.path())
            {
                return None;
            }
            item.document.take()
        })?
    }
}

pub(crate) fn attach<R: Runtime>(builder: Builder<R>) -> Builder<R> {
    let views = Views::default();
    builder
        .manage(views.clone())
        .register_uri_scheme_protocol(SCHEME, move |context, request| {
            document::response(views.serve(context.webview_label(), request))
        })
}

// The mock runtime removes its native dispatcher but does not send a
// Destroyed event to Tauri's window map. Observe successful destruction
// separately and continue checking protocol authority in tests.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Destroyed(pub(crate) Mutex<Vec<String>>);

#[cfg(test)]
pub(crate) fn authorized<R: Runtime>(app: &AppHandle<R>, label: &str) -> bool {
    app.state::<Views>().current(label, |_| ()).is_some()
}

fn destroy<R: Runtime>(app: &AppHandle<R>, label: Option<String>) -> Result<(), String> {
    if let Some(window) = label.and_then(|name| app.get_webview_window(&name)) {
        window.destroy().map_err(|_| UNAVAILABLE)?;
        #[cfg(test)]
        if let Some(records) = app.try_state::<Destroyed>() {
            records
                .0
                .lock()
                .map_err(|_| UNAVAILABLE)?
                .push(window.label().to_owned());
        }
    }
    Ok(())
}

/// A main-only asynchronous command calls this after checking the live
/// tool result and resource. WebView2 window construction may block.
#[cfg(test)]
pub(crate) fn show<R: Runtime>(
    app: &AppHandle<R>,
    payload: Payload,
    valid: &dyn Fn() -> bool,
) -> Result<String, String> {
    open(app, payload, valid, None)
}

pub(crate) fn open<R: Runtime>(
    app: &AppHandle<R>,
    payload: Payload,
    valid: &dyn Fn() -> bool,
    review: Option<Arc<Review>>,
) -> Result<String, String> {
    let views = app.try_state::<Views>().ok_or(UNAVAILABLE)?;
    let preview = Preview::prepare(payload, review)?;
    let label = preview.label.clone();
    let address = preview.address.clone();
    if !valid() {
        return Err(UNAVAILABLE.into());
    }
    let old = views.replace(preview)?;
    let result = (|| {
        destroy(app, old)?;
        let owner = label.clone();
        let navigation = views.inner().clone();
        let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::CustomProtocol(address))
            .title("TruongCode · MCP App")
            .theme(Some(tauri::Theme::Dark))
            .inner_size(840., 620.)
            .min_inner_size(340., 260.)
            .center()
            .visible(false)
            .incognito(true)
            .devtools(false)
            .browser_extensions_enabled(false)
            .browser_accelerator_keys(false)
            .use_https_scheme(true)
            .initialization_script_for_all_frames(document::GUARD)
            .on_navigation(move |url| {
                navigation.current(&owner, |item| item.navigate(url)) == Some(true)
            })
            .on_document_title_changed(review::title)
            .on_new_window(|_, _| NewWindowResponse::Deny)
            .on_permission_request(|_, _| PermissionResponse::Deny)
            .on_download(|_, _| false);
        #[cfg(target_os = "macos")]
        let builder = builder.allow_link_preview(false);
        let window = builder.build().map_err(|_| UNAVAILABLE)?;
        let owner = label.clone();
        let cleanup = views.inner().clone();
        window.on_window_event(move |event| {
            if matches!(event, WindowEvent::Destroyed) {
                cleanup.retire(Some(&owner));
            }
        });
        // A replacement, main-window reload or disconnect can win while
        // WebView2 is constructing a controller. Never reveal the loser.
        views.current(&label, |_| ()).ok_or(UNAVAILABLE)?;
        if !valid() {
            return Err(UNAVAILABLE.into());
        }
        window.show().map_err(|_| UNAVAILABLE)?;
        window.set_focus().map_err(|_| UNAVAILABLE)?;
        Ok(label.clone())
    })();
    if result.is_err() {
        views.retire(Some(&label));
        let _ = destroy(app, Some(label));
    }
    result
}

/// Invalidate immediately. Native window destruction runs outside the
/// desktop state lock and addresses only the old, unguessable label.
pub(crate) fn dismiss<R: Runtime>(app: &AppHandle<R>, label: &str) {
    if let Some(views) = app.try_state::<Views>() {
        // A consented send owns one last result. It has already revoked
        // incoming requests. Its task will retire this exact label after
        // reporting success or failure, even if the caller disappears.
        if views.current(label, |view| {
            view.review.as_ref().is_some_and(|r| r.delivering())
        }) == Some(true)
        {
            return;
        }
        if let Some(owned) = views.retire(Some(label)) {
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = destroy(&handle, Some(owned));
            });
        }
    }
}

pub(crate) fn disconnect<R: Runtime>(app: &AppHandle<R>) {
    if let Some(views) = app.try_state::<Views>() {
        let _ = destroy(app, views.retire(None));
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) async fn propose<R: Runtime>(app: &AppHandle<R>, seq: u16, packet: Value) -> i32 {
    let Ok((_, review)) = review::live(app) else {
        return -32000;
    };
    if !review.begin(seq) {
        return -32000;
    }
    review.receive(seq, packet.to_string()).await
}
