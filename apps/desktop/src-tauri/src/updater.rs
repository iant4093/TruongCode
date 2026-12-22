//! Tauri 2 signed GitHub Releases self-updater commands.
//!
//! Security and lifecycle guarantees:
//!
//! * The frontend never gets raw `updater` or `process` plugin permissions:
//!   update checks, downloads, installs and relaunches all go through the two
//!   commands in this module (`check_update_feed`, `install_native_update`).
//! * Concurrent installs are blocked by an atomic lock guard held for the whole
//!   check / download / verify / install / relaunch sequence.
//! * Download progress is throttled to ~256 KiB steps so the WebView IPC bridge
//!   is not flooded, and a final `finished: true` event always closes the
//!   progress UI.
//! * Before the downloaded package replaces the macOS `.app` bundle or launches
//!   the Windows NSIS installer, [`AppRuntime::shutdown`] cancels and awaits the
//!   active turn and shuts down LSP/MCP children so no work races the bundle
//!   swap. Shutdown retires the runtime, so `send_prompt` (and every other
//!   command) can no longer start work against a bundle being replaced.
//! * The updater verifies the minisign signature as part of the download,
//!   before the runtime is shut down, so a corrupted or tampered package
//!   leaves the workbench usable.
//! * macOS relaunch waits for this PID to exit and then runs plain
//!   `/usr/bin/open` (no `-n`) so LaunchServices reuses the pinned Dock tile;
//!   other platforms fall back to `app.restart()`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use serde::Serialize;
#[cfg(target_os = "macos")]
use tauri::Manager;
use tauri::{AppHandle, Emitter, Runtime, State};
use tauri_plugin_updater::UpdaterExt;

use crate::app::AppRuntime;

/// Tauri event carrying update download progress to the frontend.
pub const UPDATE_PROGRESS_EVENT: &str = "desktop-update-progress";

/// Minimum growth between two progress events (the final event is always sent).
const PROGRESS_STEP_BYTES: u64 = 256 * 1024;

/// Result of checking the signed release feed for a newer version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateFeedStatus {
    /// Whether a version newer than the running app is available.
    pub available: bool,
    /// The announced version, when one is available.
    pub version: Option<String>,
    /// Release notes or a human-readable explanation of why the feed is
    /// unavailable.
    pub notes: Option<String>,
}

/// RAII guard for the one-at-a-time update installation lock.
///
/// Dropping the guard (including on an error return) releases the lock. The
/// macOS relaunch path exits the process, which releases it with the process.
pub struct UpdateLockGuard {
    flag: Arc<AtomicBool>,
}

impl UpdateLockGuard {
    /// Try to acquire the update lock without blocking. `None` means another
    /// installation is already in progress.
    pub fn try_acquire(flag: &Arc<AtomicBool>) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self {
                flag: Arc::clone(flag),
            })
    }
}

impl Drop for UpdateLockGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

/// Whether a progress event should be emitted for `downloaded` bytes.
///
/// Emits once at least [`PROGRESS_STEP_BYTES`] have accumulated since the last
/// event, or when the announced content length has been reached.
fn should_emit_progress(downloaded: u64, last_emitted: u64, content_length: Option<u64>) -> bool {
    downloaded.saturating_sub(last_emitted) >= PROGRESS_STEP_BYTES
        || content_length.is_some_and(|total| downloaded >= total)
}

/// Checks `latest.json` from GitHub Releases and returns availability + notes.
///
/// A missing or unreachable feed is not an invoke error: it is reported as
/// `available: false` with an explanatory `notes` string so the UI can show it.
#[tauri::command]
pub async fn check_update_feed<R: Runtime>(app: AppHandle<R>) -> Result<UpdateFeedStatus, String> {
    let updater = match app.updater() {
        Ok(updater) => updater,
        Err(error) => {
            return Ok(UpdateFeedStatus {
                available: false,
                version: None,
                notes: Some(format!("Updater unavailable: {error}")),
            });
        }
    };

    match updater.check().await {
        Ok(Some(update)) => Ok(UpdateFeedStatus {
            available: true,
            version: Some(update.version),
            notes: update.body,
        }),
        Ok(None) => Ok(UpdateFeedStatus {
            available: false,
            version: None,
            notes: None,
        }),
        Err(error) => Ok(UpdateFeedStatus {
            available: false,
            version: None,
            notes: Some(format!("Update feed unavailable: {error}")),
        }),
    }
}

const RELEASE_CHANGED: &str =
    "The available release changed. Check for updates again before installing.";

/// The feed can advance between displaying the notes and clicking Restart.
/// Never download a replacement release under an earlier confirmation.
fn confirm_release(expected: &str, available: Option<&str>) -> Result<(), String> {
    if expected.is_empty()
        || expected.len() > 128
        || !expected
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
        || available != Some(expected)
    {
        return Err(RELEASE_CHANGED.to_owned());
    }
    Ok(())
}

/// Downloads the confirmed release, verifies, quiesces the runtime, installs, and relaunches the app.
///
/// Progress is emitted as `desktop-update-progress` events shaped
/// `{ "downloaded": number, "total": number | null, "finished": boolean }`.
#[tauri::command]
pub async fn install_native_update<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    expected_version: String,
) -> Result<(), String> {
    let Some(_update_guard) = state.inner().try_lock_update() else {
        return Err("An update installation is already in progress.".to_owned());
    };

    let updater = app
        .updater()
        .map_err(|error| format!("Updater unavailable: {error}"))?;

    let update = updater
        .check()
        .await
        .map_err(|error| format!("Failed to check for updates: {error}"))?;
    confirm_release(
        &expected_version,
        update.as_ref().map(|u| u.version.as_str()),
    )?;
    let update = update.ok_or(RELEASE_CHANGED)?;

    let downloaded = Arc::new(AtomicU64::new(0));
    let last_emitted = Arc::new(AtomicU64::new(0));
    let progress_app = app.clone();
    let finish_app = app.clone();
    let download_counter = Arc::clone(&downloaded);
    let emitted_counter = Arc::clone(&last_emitted);

    let bytes = update
        .download(
            move |chunk_len, content_length| {
                let chunk_len = chunk_len as u64;
                let total_downloaded =
                    download_counter.fetch_add(chunk_len, Ordering::Relaxed) + chunk_len;
                let previous = emitted_counter.load(Ordering::Relaxed);
                if should_emit_progress(total_downloaded, previous, content_length) {
                    emitted_counter.store(total_downloaded, Ordering::Relaxed);
                    let _ = progress_app.emit_filter(
                        UPDATE_PROGRESS_EVENT,
                        serde_json::json!({
                            "downloaded": total_downloaded,
                            "total": content_length,
                            "finished": false,
                        }),
                        crate::settings_window::workbench_target,
                    );
                }
            },
            move || {
                let _ = finish_app.emit_filter(
                    UPDATE_PROGRESS_EVENT,
                    serde_json::json!({
                        "downloaded": downloaded.load(Ordering::Relaxed),
                        "total": serde_json::Value::Null,
                        "finished": true,
                    }),
                    crate::settings_window::workbench_target,
                );
            },
        )
        .await
        .map_err(|error| format!("Failed to download update: {error}"))?;

    // `download` verifies the minisign signature before returning, so an
    // invalid package fails above while the runtime is still usable.

    // Cancel + await any active turn and shut down LSP/MCP children; shutdown
    // retires the runtime so `send_prompt` can no longer start work.
    crate::shutdown_desktop(&app, state.inner()).await;

    update.install(bytes).map_err(|error| {
        format!("Failed to install update: {error}. Restart TruongCode to continue.")
    })?;

    relaunch_after_update(&app);
}

/// Restarts the app after installing an update without spawning a duplicate
/// macOS Dock icon.
///
/// Tauri's built-in `app.restart()` runs `/usr/bin/open -n <bundle>` *before*
/// the old process exits, forcing macOS LaunchServices to bind the updated app
/// to a second Dock tile while the pinned tile is still held by the exiting
/// PID. On macOS we spawn a detached waiter that polls until our PID exits,
/// refreshes LaunchServices registration and opens the `.app` bundle with plain
/// `/usr/bin/open` (no `-n`) so macOS reuses the pinned Dock tile cleanly.
/// Non-macOS targets (and dev builds outside a `.app`) fall back to
/// `app.restart()`.
pub fn relaunch_after_update<R: Runtime>(app: &AppHandle<R>) -> ! {
    #[cfg(target_os = "macos")]
    {
        if let Ok(exe) = tauri::process::current_binary(&app.env()) {
            if let Some(bundle_root) = macos_app_bundle_root(&exe) {
                use std::os::unix::process::CommandExt;
                use std::process::{Command, Stdio};

                let pid = std::process::id().to_string();
                let script = "pid=\"$1\"; app=\"$2\"; i=0; \
                              while [ \"$i\" -lt 200 ] && kill -0 \"$pid\" 2>/dev/null; do \
                                sleep 0.05; i=$((i + 1)); \
                              done; \
                              /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f \"$app\" >/dev/null 2>&1 || true; \
                              /usr/bin/open \"$app\"";
                let spawned = Command::new("/bin/sh")
                    .arg("-c")
                    .arg(script)
                    .arg("--")
                    .arg(&pid)
                    .arg(&bundle_root)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .process_group(0)
                    .spawn();
                if spawned.is_ok() {
                    app.cleanup_before_exit();
                    std::process::exit(0);
                }
            }
        }
    }

    app.restart();
}

/// `/Applications/TruongCode.app/Contents/MacOS/truongcode-desktop` →
/// `/Applications/TruongCode.app`; `None` for anything outside a `.app` bundle.
#[cfg(target_os = "macos")]
fn macos_app_bundle_root(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::ffi::OsStr;
    use std::path::Component;

    let macos_dir = exe.parent()?;
    if macos_dir.components().next_back() != Some(Component::Normal(OsStr::new("MacOS"))) {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.components().next_back() != Some(Component::Normal(OsStr::new("Contents"))) {
        return None;
    }
    let bundle_root = contents_dir.parent()?;
    if bundle_root.extension() != Some(OsStr::new("app")) {
        return None;
    }
    Some(bundle_root.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_feed_status_serializes_available_and_unavailable_shapes() {
        let available = UpdateFeedStatus {
            available: true,
            version: Some("0.1.42".to_owned()),
            notes: Some("Fixes and polish.".to_owned()),
        };
        let value = serde_json::to_value(&available).expect("serialize available status");
        assert_eq!(
            value,
            serde_json::json!({
                "available": true,
                "version": "0.1.42",
                "notes": "Fixes and polish.",
            })
        );

        let unavailable = UpdateFeedStatus {
            available: false,
            version: None,
            notes: Some("Update feed unavailable: offline".to_owned()),
        };
        let value = serde_json::to_value(&unavailable).expect("serialize unavailable status");
        assert_eq!(
            value,
            serde_json::json!({
                "available": false,
                "version": null,
                "notes": "Update feed unavailable: offline",
            })
        );
    }

    #[test]
    fn only_the_exact_confirmed_release_can_start_a_download() {
        for version in ["0.1.98", "1.0.0-beta.1+arm64"] {
            assert!(super::confirm_release(version, Some(version)).is_ok());
        }
        for (expected, available) in [
            ("0.1.98", Some("0.1.99")),
            ("0.1.98", None),
            ("0.1.98", Some("0.1.98-beta.1")),
            ("0.1.98", Some("0.1.98+new")),
            ("", Some("")),
            (" 0.1.98", Some(" 0.1.98")),
            ("a\nb", Some("a\nb")),
        ] {
            assert_eq!(
                super::confirm_release(expected, available).unwrap_err(),
                super::RELEASE_CHANGED
            );
        }
    }

    #[test]
    fn update_lock_admits_one_install_and_releases_on_drop() {
        let flag = Arc::new(AtomicBool::new(false));
        let first = UpdateLockGuard::try_acquire(&flag).expect("first lock acquisition");
        assert!(
            UpdateLockGuard::try_acquire(&flag).is_none(),
            "a concurrent install must be rejected while the guard is held"
        );
        drop(first);
        assert!(
            UpdateLockGuard::try_acquire(&flag).is_some(),
            "dropping the guard (success or error return) releases the lock"
        );
    }

    #[test]
    fn progress_emits_every_256_kib_or_when_complete() {
        assert!(!should_emit_progress(100, 0, Some(1_000)));
        assert!(!should_emit_progress(PROGRESS_STEP_BYTES - 1, 0, None));
        assert!(should_emit_progress(PROGRESS_STEP_BYTES, 0, None));
        assert!(!should_emit_progress(
            PROGRESS_STEP_BYTES + 1_000,
            PROGRESS_STEP_BYTES,
            None
        ));
        assert!(should_emit_progress(
            PROGRESS_STEP_BYTES * 2,
            PROGRESS_STEP_BYTES,
            None
        ));
        assert!(
            should_emit_progress(128, 0, Some(128)),
            "a small download still reports completion at its content length"
        );
        assert!(!should_emit_progress(128, 0, Some(256)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_bundle_root_detects_app_bundles_only() {
        let bundle = std::path::Path::new("/Applications/TruongCode.app");
        assert_eq!(
            macos_app_bundle_root(&bundle.join("Contents/MacOS/truongcode-desktop")),
            Some(bundle.to_path_buf())
        );
        assert_eq!(
            macos_app_bundle_root(std::path::Path::new("/usr/local/bin/truongcode-desktop")),
            None
        );
        assert_eq!(
            macos_app_bundle_root(std::path::Path::new(
                "/Applications/TruongCode.app/Contents/MacOS/nested/tool"
            )),
            None
        );
        assert_eq!(
            macos_app_bundle_root(std::path::Path::new(
                "/tmp/TruongCode/Contents/MacOS/truongcode-desktop"
            )),
            None
        );
    }
}
