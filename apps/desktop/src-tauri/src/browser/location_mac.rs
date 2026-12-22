//! WKWebView omits page-load callbacks on anchor clicks and pushState.
//! Observe both URL and loading: a native loadRequest may change URL first.
use objc2::{define_class, msg_send, rc::Retained, DefinedClass, MainThreadOnly};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSDictionary, NSKeyValueChangeKey, NSKeyValueObservingOptions,
    NSObject, NSObjectNSKeyValueObserverRegistration, NSString,
};
use objc2_web_kit::WKWebView;
use std::{ffi::c_void, ptr};
use tauri::webview::PlatformWebview;

struct Callback(Box<dyn Fn(String)>);

define_class!(
    // SAFETY: NSObject requires no special subclass initialization. WebKit
    // installs and calls this observer on the main thread only.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Callback]
    struct TruongCodeLocationObserver;

    impl TruongCodeLocationObserver {
        // SAFETY: This is the documented KVO notification signature. Our
        // only two registrations are on the same retained WKWebView.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn changed(
            &self,
            _key: Option<&NSString>,
            view: &WKWebView,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, objc2::runtime::AnyObject>>,
            _context: *mut c_void,
        ) {
            // SAFETY: The subscription retains the observed view until both
            // registrations are removed on this thread. Ignore provisional URLs.
            let url = unsafe {
                if view.isLoading() {
                    return;
                }
                view.URL()
            };
            if let Some(value) = url.and_then(|url| url.absoluteString()) {
                (self.ivars().0)(value.to_string());
            }
        }
    }
);

pub(super) struct Watch {
    view: Retained<WKWebView>,
    observer: Retained<TruongCodeLocationObserver>,
}

impl Watch {
    pub(super) fn install(
        platform: PlatformWebview,
        changed: impl Fn(String) + 'static,
    ) -> Option<Self> {
        let main = MainThreadMarker::new()?;
        // SAFETY: Tauri passes the live WKWebView pointer to with_webview on
        // this thread. Retain it for the lifetime of the registrations.
        let view = unsafe { Retained::retain(platform.inner().cast::<WKWebView>()) }?;
        let observer =
            TruongCodeLocationObserver::alloc(main).set_ivars(Callback(Box::new(changed)));
        // SAFETY: NSObject's init returns an initialized instance of this class.
        let observer: Retained<TruongCodeLocationObserver> =
            unsafe { msg_send![super(observer), init] };
        for key in [ns_string!("URL"), ns_string!("loading")] {
            // SAFETY: WKWebView documents both properties as KVO compliant.
            // Retain both endpoints and remove each observation once in Drop.
            unsafe {
                view.addObserver_forKeyPath_options_context(
                    &observer,
                    key,
                    NSKeyValueObservingOptions::New,
                    ptr::null_mut(),
                );
            }
        }
        Some(Self { view, observer })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        for key in [ns_string!("URL"), ns_string!("loading")] {
            // SAFETY: The view and observer remain alive until Drop returns.
            // The UI-thread registry owns the only Watch for this view.
            unsafe { self.view.removeObserver_forKeyPath(&self.observer, key) }
        }
    }
}
