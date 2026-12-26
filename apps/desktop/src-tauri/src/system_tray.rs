//! Optional Windows tray behavior. Creating a notification icon does not
//! guarantee that Explorer has registered it. Keep a taskbar button whenever
//! the shell cannot confirm a way to restore the main window.

#[tauri::command]
pub(crate) fn set_close_to_tray<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    enabled: bool,
) -> Result<(), String> {
    if webview.label() != "main" {
        return Err("Only the main workbench can change window behavior.".into());
    }
    #[cfg(windows)]
    {
        use tauri::Manager;
        native::configure(webview.app_handle(), enabled)
    }
    #[cfg(not(windows))]
    {
        if enabled {
            Err("The system tray is available on Windows only.".into())
        } else {
            Ok(())
        }
    }
}

/// Return true only when a requested close has a usable alternative.
#[cfg(any(windows, test))]
fn keep_open(
    main: bool,
    enabled: bool,
    registered: impl FnOnce() -> bool,
    hide: impl FnOnce() -> bool,
    minimize: impl FnOnce() -> bool,
) -> bool {
    main && enabled && ((registered() && hide()) || minimize())
}

/// WebView2 may still report the document as visible in the tray.
/// Only a real hide should suspend the workbench. The taskbar fallback
/// retains its normal minimize and restore events.
#[cfg(any(windows, test))]
fn hide_to_tray(hide: impl FnOnce() -> bool, notify: impl FnOnce()) -> bool {
    if !hide() {
        return false;
    }
    notify();
    true
}

#[cfg(windows)]
pub(crate) fn visibility<R: tauri::Runtime>(app: &tauri::AppHandle<R>, hidden: bool) {
    use tauri::{Emitter, EventTarget};
    if !hidden {
        crate::attention::restore(app);
    }
    let name = if hidden {
        "main-window-hidden"
    } else {
        "main-window-shown"
    };
    let _ = app.emit_to(EventTarget::webview("main"), name, ());
}

/// Windows has one workbench and may have auxiliary settings or chat
/// windows. Closing a secondary window belongs to that window. Closing the
/// main one without a tray must request the same orderly application exit
/// as Quit, independent of how many WebView2 windows still exist.
#[cfg(any(windows, test))]
fn handle_close(label: &str, retained: bool, prevent: impl FnOnce(), quit: impl FnOnce()) {
    if label != "main" {
        return;
    }
    // Retain the native workbench until Tauri processes the queued exit
    // request. This avoids re-entering teardown in a native close listener.
    prevent();
    if !retained {
        quit();
    }
}

#[cfg(windows)]
pub(crate) use native::attach;

#[cfg(windows)]
mod native {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tauri::{
        menu::{Menu, MenuItem},
        tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
        AppHandle, Builder, Manager, Runtime, WindowEvent,
    };

    const ICON: &str = "truongcode-main";
    const SHOW: &str = "tray-show";
    const QUIT: &str = "tray-quit";
    const UNAVAILABLE: &str = "The Windows notification area is unavailable.";

    #[derive(Default)]
    struct Preference {
        enabled: AtomicBool,
    }

    pub(crate) fn attach<R: Runtime>(builder: Builder<R>) -> Builder<R> {
        builder
            .manage(Preference::default())
            .on_window_event(|window, event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    let app = window.app_handle();
                    let retained = super::keep_open(
                        window.label() == "main",
                        app.state::<Preference>().enabled.load(Ordering::Acquire),
                        || {
                            app.tray_by_id(ICON)
                                .is_some_and(|icon| matches!(icon.rect(), Ok(Some(_))))
                        },
                        || {
                            super::hide_to_tray(
                                || window.hide().is_ok(),
                                || super::visibility(app, true),
                            )
                        },
                        || window.minimize().is_ok(),
                    );
                    super::handle_close(
                        window.label(),
                        retained,
                        || {
                            crate::trace_window("close-requested");
                            api.prevent_close();
                        },
                        || {
                            crate::trace_window("request-exit");
                            app.exit(0);
                        },
                    );
                }
            })
    }

    fn restore<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
        crate::window_placement::reveal(app)
    }

    fn create<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
        let image = app.default_window_icon().ok_or(UNAVAILABLE)?.clone();
        let open = MenuItem::with_id(app, SHOW, "Open TruongCode", true, None::<&str>)
            .map_err(|_| UNAVAILABLE)?;
        let quit = MenuItem::with_id(app, QUIT, "Quit TruongCode", true, None::<&str>)
            .map_err(|_| UNAVAILABLE)?;
        let menu = Menu::with_items(app, &[&open, &quit]).map_err(|_| UNAVAILABLE)?;
        TrayIconBuilder::with_id(ICON)
            .icon(image)
            .tooltip("TruongCode")
            .menu(&menu)
            .show_menu_on_left_click(false)
            .on_menu_event(|app, event| match event.id().as_ref() {
                SHOW => {
                    let _ = restore(app);
                }
                QUIT => {
                    app.state::<Preference>()
                        .enabled
                        .store(false, Ordering::Release);
                    app.exit(0);
                }
                _ => {}
            })
            .on_tray_icon_event(|tray, event| {
                if matches!(
                    event,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    }
                ) {
                    let _ = restore(tray.app_handle());
                }
            })
            .build(app)
            .map_err(|_| UNAVAILABLE)?;
        Ok(())
    }

    pub(super) fn configure<R: Runtime>(app: &AppHandle<R>, enabled: bool) -> Result<(), String> {
        let state = app.try_state::<Preference>().ok_or(UNAVAILABLE)?;
        if enabled {
            if let Some(icon) = app.tray_by_id(ICON) {
                icon.set_visible(true).map_err(|_| UNAVAILABLE)?;
            } else {
                create(app)?;
            }
            state.enabled.store(true, Ordering::Release);
        } else if let Some(icon) = app.tray_by_id(ICON) {
            // A reload can change local preferences while hidden. Restore
            // the main window before removing its only visible control.
            if app
                .get_webview_window("main")
                .is_some_and(|window| !matches!(window.is_visible(), Ok(true)))
            {
                restore(app)?;
            }
            state.enabled.store(false, Ordering::Release);
            // Reuse the same menu callbacks when turned back on.
            let _ = icon.set_visible(false);
        } else {
            state.enabled.store(false, Ordering::Release);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::keep_open;
    use std::cell::Cell;

    #[test]
    fn windows_main_close_uses_app_quit_unless_a_tray_or_taskbar_restore_is_available() {
        for (label, retained, expected) in [
            ("main", false, "keep quit"),
            ("main", true, "keep"),
            ("settings", false, ""),
            ("chat-example", false, ""),
            ("chat-example", true, ""),
        ] {
            let sequence = std::cell::RefCell::new(String::new());
            super::handle_close(
                label,
                retained,
                || sequence.borrow_mut().push_str("keep"),
                || sequence.borrow_mut().push_str(" quit"),
            );
            assert_eq!(sequence.into_inner(), expected);
        }
    }

    #[test]
    fn tray_notification_follows_a_successful_hide_only() {
        for main in [true, false] {
            for enabled in [true, false] {
                for registered in [true, false] {
                    for hidden in [true, false] {
                        let did_hide = Cell::new(false);
                        let notified = Cell::new(false);
                        let actual = keep_open(
                            main,
                            enabled,
                            || registered,
                            || {
                                super::hide_to_tray(
                                    || {
                                        did_hide.set(hidden);
                                        hidden
                                    },
                                    || {
                                        assert!(did_hide.get());
                                        assert!(!notified.replace(true));
                                    },
                                )
                            },
                            || true,
                        );
                        assert_eq!(actual, main && enabled);
                        assert_eq!(notified.get(), main && enabled && registered && hidden);
                    }
                }
            }
        }
    }

    #[test]
    fn close_is_unchanged_by_default_and_only_main_can_use_the_tray() {
        for (main, enabled) in [(true, false), (false, true), (false, false)] {
            assert!(!keep_open(
                main,
                enabled,
                || panic!("unexpected tray lookup"),
                || panic!("unexpected hide"),
                || panic!("unexpected minimize")
            ));
        }
    }

    #[test]
    fn never_hide_a_window_without_a_registered_icon_or_cancel_a_failed_fallback() {
        for registered in [true, false] {
            for can_hide in [true, false] {
                for can_minimize in [true, false] {
                    let hidden = Cell::new(false);
                    let minimized = Cell::new(false);
                    let kept = keep_open(
                        true,
                        true,
                        || registered,
                        || {
                            hidden.set(true);
                            can_hide
                        },
                        || {
                            minimized.set(true);
                            can_minimize
                        },
                    );
                    assert_eq!(hidden.get(), registered);
                    assert_eq!(minimized.get(), !registered || !can_hide);
                    assert_eq!(kept, (registered && can_hide) || can_minimize);
                }
            }
        }
    }
}
