// Prevents an additional console window from opening on Windows in release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

/// A broken WebView2 installation prevents displaying the normal in-app
/// startup UI. Release builds have no console, so use a native dialog.
#[cfg(windows)]
fn startup_dialog(message: &str) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            kind: u32,
        ) -> i32;
    }
    let title: Vec<u16> = "TruongCode\0".encode_utf16().collect();
    let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
    // SAFETY: MessageBoxW accepts a null owner. Both strings are terminated
    // UTF-16 and stay alive throughout the synchronous call. MB_ICONERROR = 16.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), 16) };
}

fn main() {
    #[cfg(windows)]
    if let Err(error) = tauri::webview_version() {
        eprintln!("WebView2 unavailable: {error}");
        startup_dialog("TruongCode requires Microsoft Edge WebView2. Install or repair the WebView2 Runtime, then reopen TruongCode.");
        std::process::exit(1);
    }
    if let Err(error) = truongcode_desktop_lib::run() {
        eprintln!("TruongCode failed to start: {error}");
        #[cfg(windows)]
        if error.is::<truongcode_desktop_lib::ActivationUnavailable>() {
            startup_dialog("The existing TruongCode window did not respond. Try opening it from the taskbar or system tray.");
        } else {
            startup_dialog("TruongCode could not open its desktop window. Restart the app. If the problem persists, reinstall TruongCode.");
        }
        std::process::exit(1);
    }
}
