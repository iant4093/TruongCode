//! Optional HTTPS trust for model requests. Neither a workspace file,
//! an injected tool secret nor a WebView argument can set the source.
//! Capture the process environment once, before loading any project.
//! Never apply these roots to updates, web fetches or browser requests.

use reqwest::Certificate;
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};
use zeroize::Zeroizing;

const LIMIT: u64 = 2 * 1024 * 1024;
const MAX_CERTS: usize = 512;

struct Bundle {
    path: PathBuf,
    roots: Vec<Certificate>,
}

static BUNDLE: OnceLock<Option<Bundle>> = OnceLock::new();

/// Called by the desktop and CLI entry points before accepting commands.
/// A missing or unusable bundle leaves the platform's normal trust intact.
pub fn capture() {
    BUNDLE.get_or_init(|| {
        let path = std::env::var_os("NODE_EXTRA_CA_CERTS")?;
        load(Path::new(&path))
    });
}

fn load(path: &Path) -> Option<Bundle> {
    let (path, contents) = super::fs_util::definition::read_trust_file(path, LIMIT).ok()?;
    let contents = Zeroizing::new(contents);
    let count = contents
        .lines()
        .filter(|line| line.trim() == "-----BEGIN CERTIFICATE-----")
        .count();
    if !(1..=MAX_CERTS).contains(&count)
        || contents.lines().any(|line| {
            let line = line.trim();
            line.starts_with("-----BEGIN ") && line != "-----BEGIN CERTIFICATE-----"
        })
    {
        return None;
    }
    let roots = Certificate::from_pem_bundle(contents.as_bytes()).ok()?;
    if roots.len() != count {
        return None;
    }
    Some(Bundle { path, roots })
}

/// Additional roots only for HTTPS with a known project boundary.
/// Clients without a trusted workspace use normal platform verification.
pub fn for_provider(base: &str, workspace: Option<&Path>) -> Vec<Certificate> {
    let Some(Some(bundle)) = BUNDLE.get() else {
        return Vec::new();
    };
    bundle.for_provider(base, workspace)
}

impl Bundle {
    fn for_provider(&self, base: &str, workspace: Option<&Path>) -> Vec<Certificate> {
        if !reqwest::Url::parse(base).is_ok_and(|url| url.scheme() == "https") {
            return Vec::new();
        }
        let Some(root) = workspace else {
            return Vec::new();
        };
        {
            // canonicalize both native spellings (including verbatim Windows
            // prefixes), and never derive extra trust from the project.
            let Ok(root) = root.canonicalize() else {
                return Vec::new();
            };
            if !root.is_dir() || self.path.starts_with(&root) {
                return Vec::new();
            }
            #[cfg(any(windows, target_os = "macos"))]
            if self
                .path
                .ancestors()
                .any(|dir| dir.as_os_str().eq_ignore_ascii_case(root.as_os_str()))
            {
                return Vec::new();
            }
        }
        self.roots.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    // The PEM reader extracts DER payloads. These tiny synthetic blocks
    // test selection only and are never installed in a TLS verifier.
    const ENTRY: &str = "-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n";

    #[test]
    fn only_eligible_https_requests_see_the_startup_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let file = root.join("my local roots.pem");
        fs::write(&file, format!("# development\n{ENTRY}{ENTRY}")).unwrap();
        let bundle = load(&file).unwrap();
        fs::write(&file, "no replacement").unwrap();
        assert!(load(&file).is_none());
        let endpoint = "https://localhost:8443/v1";
        assert_eq!(bundle.for_provider(endpoint, Some(&project)).len(), 2);
        assert!(bundle.for_provider(endpoint, None).is_empty());
        assert!(bundle.for_provider(endpoint, Some(&file)).is_empty());
        assert!(bundle.for_provider(endpoint, Some(&root)).is_empty());
        assert!(bundle
            .for_provider(endpoint, Some(&project.join("missing")))
            .is_empty());
        for url in [
            "localhost",
            "http://localhost/v1",
            "file:///local",
            "ftp://localhost",
        ] {
            assert!(bundle.for_provider(url, Some(&project)).is_empty());
        }
    }
    #[test]
    fn invalid_mixed_and_oversized_bundles_never_enable_extra_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let path = root.join("roots");
        assert!(load(&path).is_none() && load(&root).is_none());
        for body in [
            String::new(),
            "bad".into(),
            format!("{ENTRY}-----BEGIN OTHER-----\n"),
            format!("{ENTRY}-----BEGIN CERTIFICATE-----\n%%%%\n-----END CERTIFICATE-----\n"),
            ENTRY.repeat(MAX_CERTS + 1),
            format!("{ENTRY}{}", " ".repeat(LIMIT as usize)),
        ] {
            fs::write(&path, body).unwrap();
            assert!(load(&path).is_none());
        }
        fs::write(&path, ENTRY).unwrap();
        let dir = root.join("dir");
        fs::create_dir(&dir).unwrap();
        // PathBuf::join removes ".." when appending to a Windows verbatim
        // path. Supply the actual unresolved input a user could put in the
        // environment, for both the native temp path and its canonical form.
        assert!(load(&path).is_some());
        for parent in [tmp.path(), root.as_path()] {
            let mut raw = parent.join("dir").into_os_string();
            for part in ["..", "roots"] {
                raw.push(std::path::MAIN_SEPARATOR_STR);
                raw.push(part);
            }
            let raw = Path::new(&raw);
            assert!(raw
                .components()
                .any(|c| c == std::path::Component::ParentDir));
            assert!(load(raw).is_none());
        }
        assert!(load(Path::new("roots")).is_none());
        fs::hard_link(&path, root.join("also")).unwrap();
        assert!(load(&path).is_none());
    }
    #[cfg(unix)]
    #[test]
    fn trust_file_does_not_follow_an_alias_or_a_linked_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let original = root.join("dir");
        std::fs::create_dir(&original).unwrap();
        fs::write(original.join("cert"), ENTRY).unwrap();
        std::os::unix::fs::symlink(&original, root.join("alias")).unwrap();
        std::os::unix::fs::symlink(original.join("cert"), root.join("other")).unwrap();
        assert!(load(&root.join("alias/cert")).is_none());
        assert!(load(&root.join("other")).is_none());
    }
}
