//! File URI encoding/decoding and canonical path keys.
//!
//! `lsp_types::Uri` is an opaque URI wrapper without filesystem helpers, so
//! this module implements the small subset of RFC 3986 percent-encoding needed
//! to map between `file://` URIs and local paths. Paths used as map keys are
//! canonicalized first so that symlinked roots (for example `/var` ->
//! `/private/var` on macOS) compare equal.

use std::path::{Path, PathBuf};

use lsp_types::Uri;

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Return the canonical form of `path` used to correlate documents and
/// diagnostics.
///
/// Falls back to an absolute (but not canonicalized) path when the file does
/// not exist yet or `canonicalize` fails.
pub(crate) fn canonical_key(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    if path.is_absolute() {
        return path.to_path_buf();
    }
    match std::env::current_dir() {
        Ok(cwd) => cwd.join(path),
        Err(_) => path.to_path_buf(),
    }
}

/// Build a `file://` URI for a path.
///
/// The path is canonicalized first and everything outside the URI path's
/// unreserved set (plus `/` and `:` for Windows drive letters) is
/// percent-encoded as UTF-8 bytes with uppercase hex digits.
pub(crate) fn path_to_file_uri(path: &Path) -> Option<Uri> {
    #[cfg(windows)]
    if !local_windows_path(path) {
        return None;
    }
    canonical_file_uri(&canonical_key(path))
}

/// Encode the already checked physical path. Resolving it again here could
/// redirect a notification after a rename. On Unix a backslash is file data.
pub(crate) fn canonical_file_uri(absolute: &Path) -> Option<Uri> {
    if !absolute.is_absolute() {
        return None;
    }
    #[cfg(windows)]
    if !local_windows_path(absolute) {
        return None;
    }
    #[cfg(windows)]
    let path_part = {
        let normalized = absolute.to_str()?.replace('\\', "/");
        let stripped = normalized.strip_prefix("//?/").unwrap_or(&normalized);
        format!("/{stripped}")
    };
    #[cfg(not(windows))]
    let path_part = absolute.to_str()?.to_owned();
    let encoded = percent_encode(&path_part);
    format!("file://{encoded}").parse::<Uri>().ok()
}

/// Decode a `file://` URI to a local path (percent-decoded).
///
/// Returns `None` for non-file URIs, remote-host file URIs, and malformed
/// percent escapes or UTF-8. A `?` or `#` suffix is treated as a query/fragment.
pub(crate) fn file_uri_to_path(uri: &Uri) -> Option<PathBuf> {
    file_uri_str_to_path(uri.as_str())
}

fn file_uri_str_to_path(raw: &str) -> Option<PathBuf> {
    local_file_uri(raw, false)
}

/// No aliases for separators or dot components in a server-selected path.
/// Check the text before constructing a Path (which hides internal ./).
pub(super) fn navigation_uri_to_path(raw: &str) -> Option<PathBuf> {
    local_file_uri(raw, true)
}

fn local_file_uri(raw: &str, strict: bool) -> Option<PathBuf> {
    let scheme = raw.get(..7)?;
    if !scheme.eq_ignore_ascii_case("file://") {
        return None;
    }
    let rest = &raw[7..];
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
        // A non-local authority is a remote file URI; there is no local path.
        return None;
    }
    if strict
        && path
            .as_bytes()
            .windows(3)
            .any(|s| s.eq_ignore_ascii_case(b"%2f") || s.eq_ignore_ascii_case(b"%5c"))
    {
        return None;
    }
    let decoded = percent_decode(path)?;
    let decoded = String::from_utf8(decoded).ok()?;
    if decoded.is_empty() || decoded.contains('\0') {
        return None;
    }
    if strict
        && (decoded.contains('\\')
            || decoded
                .strip_prefix('/')?
                .split('/')
                .any(|part| matches!(part, "" | "." | "..")))
    {
        return None;
    }
    #[cfg(windows)]
    {
        decode_windows_path(&decoded)
    }
    #[cfg(not(windows))]
    {
        Some(PathBuf::from(decoded))
    }
}

#[cfg(windows)]
fn local_windows_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    match path.components().next() {
        Some(Component::Prefix(prefix)) => {
            matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        _ => true,
    }
}

#[cfg(any(windows, test))]
fn decode_windows_path(decoded: &str) -> Option<PathBuf> {
    // Check after percent decoding. A second leading separator can turn a
    // local-looking URI into a UNC or device path on canonicalization.
    let without_root = decoded.strip_prefix('/')?;
    if without_root.starts_with(['/', '\\']) {
        return None;
    }
    let local = match without_root.as_bytes() {
        [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => without_root,
        [_, b':', ..] => return None,
        _ => decoded,
    };
    Some(PathBuf::from(local.replace('/', "\\")))
}

fn percent_encode(input: &str) -> String {
    let mut encoded = String::with_capacity(input.len());
    for byte in input.bytes() {
        let ch = char::from(byte);
        if ch.is_ascii_alphanumeric() || matches!(ch, '/' | ':' | '-' | '.' | '_' | '~') {
            encoded.push(ch);
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    encoded
}

fn percent_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = hex_value(*bytes.get(index + 1)?)?;
            let low = hex_value(*bytes.get(index + 2)?)?;
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    Some(decoded)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uri_roundtrips_special_characters() {
        let base = std::env::temp_dir().join("opencode-lsp-uri-test");
        let path = base.join("my dir").join("caf\u{e9} #1 %20.rs");
        let uri = path_to_file_uri(&path).expect("path encodes to a URI");
        let text = uri.as_str();
        assert!(text.starts_with("file:///"), "unexpected URI: {text}");
        assert!(text.contains("my%20dir"), "space must be encoded: {text}");
        assert!(
            text.contains("caf%C3%A9"),
            "non-ASCII must be UTF-8 encoded: {text}"
        );
        assert!(text.contains("%231"), "# must be encoded: {text}");
        assert!(text.contains("%2520"), "% must be encoded: {text}");
        assert!(
            !text.contains(' '),
            "URI must not contain raw spaces: {text}"
        );

        let decoded = file_uri_to_path(&uri).expect("URI decodes to a path");
        // The base directory does not exist, so the path is only made absolute.
        assert_eq!(decoded, path);
    }

    #[test]
    fn file_uri_accepts_localhost_and_uppercase_scheme() {
        let localhost = "FILE://localhost/tmp/some%20file.rs";
        let decoded = file_uri_str_to_path(localhost).expect("localhost URI decodes");
        assert_eq!(decoded, PathBuf::from("/tmp/some file.rs"));

        let lowercase = "file:///tmp/some%20file.rs";
        assert_eq!(
            file_uri_str_to_path(lowercase).expect("plain file URI decodes"),
            PathBuf::from("/tmp/some file.rs")
        );
    }

    #[test]
    fn file_uri_rejects_non_file_and_malformed_uris() {
        assert!(file_uri_str_to_path("https://example.com/a.rs").is_none());
        assert!(file_uri_str_to_path("untitled:Untitled-1").is_none());
        assert!(file_uri_str_to_path("file://remote-host/tmp/a.rs").is_none());
        assert!(file_uri_str_to_path("file:///tmp/bad%2").is_none());
        assert!(file_uri_str_to_path("file:///tmp/bad%ZZ.rs").is_none());
        assert!(file_uri_str_to_path("file:///tmp/bad%FF.rs").is_none());
        assert!(file_uri_str_to_path("file://").is_none());
        assert!(file_uri_str_to_path("file:///tmp/zero%00.rs").is_none());
    }

    #[test]
    fn windows_uris_decode_drives_and_reject_remote_or_device_paths() {
        assert_eq!(
            decode_windows_path("/C:/src/my file.rs").unwrap(),
            PathBuf::from(r"C:\src\my file.rs")
        );
        for path in [
            "//server/share",
            r"/\server\share",
            "//?/C:/file",
            "//./pipe",
            "/c:relative",
        ] {
            assert!(decode_windows_path(path).is_none(), "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_uris_reject_encoded_unc_before_any_filesystem_lookups() {
        for uri in [
            "file:////server/share",
            "file://localhost/%5Cserver/share",
            "file:///%2F%3F/C:/file",
        ] {
            assert!(file_uri_str_to_path(uri).is_none(), "{uri}");
        }
        assert!(path_to_file_uri(Path::new(r"\\server\share")).is_none());
        assert_eq!(
            file_uri_str_to_path("file:///C%3A/dir/source.rs").unwrap(),
            PathBuf::from(r"C:\dir\source.rs")
        );
    }

    #[test]
    fn percent_encoding_roundtrips_bytes() {
        let original = "/tmp/a b/\u{00e9}\u{2603}/x#y?z%w.rs";
        let encoded = percent_encode(original);
        let decoded = percent_decode(&encoded).expect("encoded text decodes");
        assert_eq!(String::from_utf8(decoded).expect("valid UTF-8"), original);
        assert_eq!(
            percent_decode("plain/path.rs").expect("no escapes"),
            b"plain/path.rs"
        );
    }

    #[test]
    fn canonical_key_resolves_relative_paths() {
        let key = canonical_key(Path::new("Cargo.toml"));
        assert!(key.is_absolute(), "key must be absolute: {}", key.display());
        assert!(key.ends_with("Cargo.toml"));
    }
}
