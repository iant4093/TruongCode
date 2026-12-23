//! The only discovery channel is the public TruongCode release. The
//! manifest itself is untrusted. Construct artifact URLs locally and bind
//! the signed file name and version to the request before extracting.

use std::collections::BTreeMap;
use std::time::Duration;

use minisign_verify::{PublicKey, Signature};
use opencode_core::image::decode_base64;
use reqwest::{redirect::Policy, Client, Url};
use serde::Deserialize;

use super::{archive::Platform, CliError};

const REPO: &str = "https://github.com/iant4093/TruongCode/releases";
const CONFIG: &str = include_str!("../../../../../apps/desktop/src-tauri/tauri.conf.json");
const MANIFEST_LIMIT: usize = 1024 * 1024;
const ARCHIVE_LIMIT: usize = 96 * 1024 * 1024;
const BAD_VERSION: &str = "Use a numeric release version such as 0.1.123 or v0.1.123.";

pub(super) fn parse_version(text: &str) -> Result<String, String> {
    let digits = text.strip_prefix('v').unwrap_or(text);
    version_numbers(digits).map_err(|_| BAD_VERSION.to_string())?;
    Ok(digits.to_owned())
}

pub(super) fn version_numbers(value: &str) -> Result<[u32; 3], CliError> {
    let invalid = || CliError::Message(BAD_VERSION.to_string());
    let mut parts = value.split('.');
    let mut version = [0; 3];
    for n in &mut version {
        let raw = parts.next().ok_or_else(invalid)?;
        *n = raw.parse::<u32>().map_err(|_| invalid())?;
        if n.to_string() != raw {
            return Err(invalid());
        }
    }
    if parts.next().is_some() {
        return Err(invalid());
    }
    Ok(version)
}

#[derive(Deserialize)]
struct Feed {
    version: String,
    #[serde(default)]
    cli: BTreeMap<String, Artifact>,
}

#[derive(Deserialize)]
struct Artifact {
    url: String,
    signature: String,
}

pub(super) struct Release {
    pub(super) version: String,
    platform: Platform,
    archive: Artifact,
}

fn download_url(version: &str, name: &str) -> String {
    format!("{REPO}/download/v{version}/{name}")
}

pub(super) fn release_for(
    bytes: &[u8],
    requested: Option<&str>,
    platform: Platform,
) -> Result<Release, CliError> {
    let mut feed: Feed = serde_json::from_slice(bytes)
        .map_err(|_| CliError::Message("Invalid release manifest.".into()))?;
    version_numbers(&feed.version)?;
    if requested.is_some_and(|version| version != feed.version) {
        return Err(CliError::Message(
            "The release manifest returned a different version.".into(),
        ));
    }
    let archive = feed.cli.remove(platform.key()).ok_or_else(|| {
        CliError::Message("This release has no signed CLI archive for this platform.".into())
    })?;
    if archive.url != download_url(&feed.version, platform.archive())
        || archive.signature.is_empty()
        || archive.signature.len() > 4096
    {
        return Err(CliError::Message(
            "The CLI archive URL or signature is invalid.".into(),
        ));
    }
    Ok(Release {
        version: feed.version,
        platform,
        archive,
    })
}

fn trusted_redirect(url: &Url) -> bool {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    match url.host_str() {
        Some("github.com") => url
            .path()
            .starts_with("/iant4093/TruongCode/releases/download/"),
        Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com") => {
            url.path().starts_with("/github-production-release-asset/")
        }
        _ => false,
    }
}

async fn download(url: &str, limit: usize) -> Result<Vec<u8>, CliError> {
    let client = Client::builder()
        .https_only(true)
        .user_agent("TruongCode-CLI-Updater")
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() <= 4 && trusted_redirect(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| CliError::Message("Could not initialize the release downloader.".into()))?;
    let mut response = client.get(url).send().await.map_err(|_| {
        CliError::Message(
            "Could not reach the TruongCode release. Check your network and try again.".into(),
        )
    })?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(CliError::Message(format!(
            "Release download failed (HTTP {}).",
            response.status().as_u16()
        )));
    }
    let too_large = || CliError::Message("The release download exceeded its size limit.".into());
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| CliError::Message("The release download was interrupted.".into()))?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(super) async fn fetch(version: Option<&str>, platform: Platform) -> Result<Release, CliError> {
    let url = version.map_or_else(
        || format!("{REPO}/latest/download/latest.json"),
        |v| download_url(v, "latest.json"),
    );
    release_for(&download(&url, MANIFEST_LIMIT).await?, version, platform)
}

fn invalid() -> CliError {
    CliError::Message("CLI release verification failed. The executable was not changed.".into())
}

fn decode(input: &str) -> Result<String, CliError> {
    String::from_utf8(decode_base64(input.trim()).map_err(|_| invalid())?).map_err(|_| invalid())
}

fn release_key() -> Result<PublicKey, CliError> {
    let config: serde_json::Value = serde_json::from_str(CONFIG).map_err(|_| invalid())?;
    let key = config["plugins"]["updater"]["pubkey"]
        .as_str()
        .ok_or_else(invalid)?;
    PublicKey::decode(&decode(key)?).map_err(|_| invalid())
}

fn verify(
    bytes: &[u8],
    encoded: &str,
    key: &PublicKey,
    version: &str,
    name: &str,
) -> Result<(), CliError> {
    let text = decode(encoded)?;
    if text.lines().count() != 4 {
        return Err(invalid());
    }
    let signature = Signature::decode(&text).map_err(|_| invalid())?;
    key.verify(bytes, &signature, false)
        .map_err(|_| invalid())?;
    for (prefix, expected) in [("file:", name), ("version:", version)] {
        let mut fields = signature
            .trusted_comment()
            .split('\t')
            .filter_map(|field| field.strip_prefix(prefix));
        if fields.next() != Some(expected) || fields.next().is_some() {
            return Err(invalid());
        }
    }
    Ok(())
}

impl Release {
    pub(super) async fn download(&self) -> Result<Vec<u8>, CliError> {
        let key = release_key()?;
        let bytes = download(&self.archive.url, ARCHIVE_LIMIT).await?;
        verify(
            &bytes,
            &self.archive.signature,
            &key,
            &self.version,
            self.platform.archive(),
        )?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions_are_canonical_and_compare_numerically_across_releases() {
        assert_eq!(parse_version("v0.1.123").unwrap(), "0.1.123");
        assert!(version_numbers("0.1.100").unwrap() > version_numbers("0.1.99").unwrap());
        for invalid in [
            "1",
            "1.0",
            ".1.3",
            "00.1.1",
            "0.1.+2",
            "V1.0.0",
            "v0.1.1/../other",
            "0.1.0-beta",
            "0.1.1.0",
            "1.0.0?test",
            "1.0.0 ",
            "1.1.4294967296",
        ] {
            assert!(parse_version(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn windows_feed_selects_only_the_archive_for_the_running_architecture() {
        let mut data = json!({"version":"0.1.11","cli":{}});
        let x64 = Platform::Windows;
        let arm = Platform::WindowsArm;
        let parse = |data: &serde_json::Value, p: Platform| {
            release_for(&serde_json::to_vec(data).unwrap(), None, p)
        };
        for platform in [x64, arm] {
            data["cli"][platform.key()] =
                json!({"url":download_url("0.1.11",platform.archive()),"signature":platform.key()});
        }
        for platform in [x64, arm] {
            assert_eq!(
                parse(&data, platform).unwrap().archive.signature,
                platform.key()
            );
        }
        data["cli"][arm.key()] = data["cli"][x64.key()].clone();
        assert!(parse(&data, arm).is_err());
        data["cli"].as_object_mut().unwrap().remove(arm.key());
        assert!(parse(&data, arm).is_err());
        assert_eq!(parse(&data, x64).unwrap().archive.signature, x64.key());
    }

    #[test]
    fn manifests_are_bound_to_a_canonical_tag_and_platform_specific_archive() {
        let platform = Platform::Mac;
        let url = download_url("0.1.9", platform.archive());
        let mut manifest = json!({"version":"0.1.9","platforms":{},"cli":{
            "darwin-aarch64":{"signature":"placeholder","url":url}
        }});
        let parse = |m: &serde_json::Value, v: Option<&str>, p: Platform| {
            release_for(&serde_json::to_vec(m).unwrap(), v, p)
        };
        assert!(parse(&manifest, None, platform).is_ok());
        assert!(parse(&manifest, Some("0.1.9"), platform).is_ok());
        assert!(parse(&manifest, Some("0.1.8"), platform).is_err());
        assert!(parse(&manifest, None, Platform::Windows).is_err());
        for invalid in [
            url.replace("iant4093", "untrusted"),
            url.replace("0.1.9", "0.1.7"),
            url.replace("https://", "http://"),
            download_url("0.1.9", Platform::Windows.archive()),
            format!("{url}?other"),
        ] {
            manifest["cli"][platform.key()]["url"] = json!(invalid);
            assert!(parse(&manifest, None, platform).is_err());
        }
        assert!(release_for(br#"{"version":"0.1.9","platforms":{}}"#, None, platform).is_err());
    }

    #[test]
    fn redirects_accept_only_the_public_github_release_chain() {
        let allowed = |raw: &str| trusted_redirect(&Url::parse(raw).unwrap());
        assert!(allowed(&download_url("0.1.9", "latest.json")));
        assert!(allowed("https://release-assets.githubusercontent.com/github-production-release-asset/123/id?sig=token"));
        for rejected in [
            "https://github.com/login",
            "https://github.com/bad/TruongCode/releases/download/v0.1.1/latest.json",
            "https://github.com.invalid/iant4093/TruongCode/releases/download/v0.1.1/latest.json",
            "https://127.0.0.1/cli.zip",
            "http://github.com/iant4093/TruongCode/releases/download/v0.1.1/cli.zip",
            "https://host@github.com/iant4093/TruongCode/releases/download/v0.1.1/cli.zip",
            "https://objects.githubusercontent.com:8080/github-production-release-asset/path",
            "https://release-assets.githubusercontent.com/other/path",
        ] {
            assert!(!allowed(rejected), "{rejected}");
        }
    }

    #[test]
    fn desktop_key_is_valid_and_rejects_unsigned_payloads() {
        let key = release_key().unwrap();
        for sig in ["", "garbage", "YWJj", "e30="] {
            assert!(verify(b"binary", sig, &key, "0.1.9", Platform::Mac.archive()).is_err());
        }
    }
}
