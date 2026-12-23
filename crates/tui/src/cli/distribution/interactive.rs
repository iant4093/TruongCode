//! Interactive maintenance is intentionally separate from the CLI's
//! stdout report. The dialog receives only versions and static messages.
//! It cannot supply a target file, archive URL, version or update method.
use std::sync::OnceLock;

use super::{
    archive::{self, Platform},
    feed,
    install::{self, Launch},
    CLI_VERSION,
};

const SOURCE: &str =
    "This build uses its original installation method. Standalone release builds can update here.";
const UNAVAILABLE: &str = "This CLI cannot update in place. Use the original installation method.";
const CHANGED: &str = "The CLI on disk changed. Close and reopen it before checking again.";
const CHECK: &str =
    "Could not check the official TruongCode release. Check your connection and retry.";
const VERIFY: &str = "Could not download and verify this release. The CLI was not changed.";
const BUSY: &str =
    "The CLI changed or another update is running. Close and reopen it before retrying.";
const INSTALL: &str =
    "Could not finish installation. Check the CLI folder for space and write access.";

// A process keeps exactly one handle. Reopening a chat or changing its
// working directory cannot refresh the identity of the running image.
static LAUNCH: OnceLock<Result<Launch, &'static str>> = OnceLock::new();

pub(crate) fn remember_executable() {
    LAUNCH.get_or_init(|| {
        install::require_release().map_err(|_| SOURCE)?;
        let path = std::env::current_exe().map_err(|_| UNAVAILABLE)?;
        Launch::capture(path).map_err(|_| UNAVAILABLE)
    });
}

fn launch() -> Result<&'static Launch, &'static str> {
    LAUNCH
        .get()
        .ok_or(UNAVAILABLE)?
        .as_ref()
        .map_err(|why| *why)
}

/// Run after all foreground work and any confirmed update have ended.
#[cfg(windows)]
pub(crate) fn finish() {
    if let Ok(image) = launch() {
        image.finish();
    }
}

/// Kept by the host, never cloned into editable screen state.
pub(crate) struct Offer {
    release: feed::Release,
}

fn offer(current: &str, release: feed::Release) -> Result<Option<Offer>, &'static str> {
    let current = feed::version_numbers(current).map_err(|_| UNAVAILABLE)?;
    let target = feed::version_numbers(&release.version).map_err(|_| CHECK)?;
    Ok((target > current).then_some(Offer { release }))
}

pub(crate) async fn check() -> Result<Option<Offer>, &'static str> {
    let image = launch()?;
    image.validate().map_err(|_| CHANGED)?;
    let platform = Platform::current().map_err(|_| UNAVAILABLE)?;
    let release = feed::fetch(None, platform).await.map_err(|_| CHECK)?;
    image.validate().map_err(|_| CHANGED)?;
    offer(CLI_VERSION, release)
}

impl Offer {
    pub(crate) fn version(&self) -> &str {
        &self.release.version
    }

    /// Install the exact release shown, even if the latest tag changes.
    /// The flag indicates that an old image may need manual removal.
    pub(crate) async fn install(self) -> Result<bool, &'static str> {
        let image = launch()?;
        let platform = Platform::current().map_err(|_| UNAVAILABLE)?;
        let installed = image.lock().map_err(|_| BUSY)?;
        let archive = self.release.download().await.map_err(|_| VERIFY)?;
        tokio::task::spawn_blocking(move || {
            let binary = archive::extract(platform, &archive).map_err(|_| VERIFY)?;
            image.validate().map_err(|_| CHANGED)?;
            installed
                .replace(&binary)
                .map(|path| path.is_some())
                .map_err(|_| INSTALL)
        })
        .await
        .map_err(|_| INSTALL)?
    }
}

#[cfg(test)]
pub(crate) fn mock_offer(version: &str) -> Offer {
    let platform = Platform::Mac;
    let url = format!(
        "https://github.com/iant4093/TruongCode/releases/download/v{version}/{}",
        platform.archive()
    );
    let manifest = serde_json::json!({"version":version,"cli":{(platform.key()):{"url":url,"signature":"offline"}}});
    let release =
        feed::release_for(&serde_json::to_vec(&manifest).unwrap(), None, platform).unwrap();
    offer("0.0.0", release).unwrap().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_update_only_offers_a_strictly_newer_canonical_version() {
        for (current, target, newer) in [
            ("0.1.79", "0.1.80", true),
            ("0.1.9", "0.1.100", true),
            ("0.2.1", "0.2.1", false),
            ("0.2.0", "0.1.199", false),
        ] {
            let result = offer(current, mock_offer(target).release).unwrap();
            assert_eq!(result.as_ref().map(Offer::version), newer.then_some(target));
        }
        assert!(offer("not a version", mock_offer("0.2.1").release).is_err());
    }

    #[tokio::test]
    async fn source_or_test_executables_fail_before_contacting_the_feed() {
        remember_executable();
        assert!(matches!(check().await, Err(SOURCE | UNAVAILABLE)));
        assert!(matches!(
            mock_offer("0.2.1").install().await,
            Err(SOURCE | UNAVAILABLE)
        ));
    }
}
