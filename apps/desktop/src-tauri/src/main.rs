// Prevents an additional console window from opening on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Err(error) = truongcode_desktop_lib::run() {
        eprintln!("TruongCode failed to start: {error}");
        std::process::exit(1);
    }
}
