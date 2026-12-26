//! Compare wire identifiers literally. Neither URI parsing with path
//! normalization nor filesystem resolution is appropriate here.

use super::limits::MAX_RESOURCE_URI_CHARS;

pub(super) fn name(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && !value.starts_with('-')
        && !value.ends_with('-')
        && !value.contains("--")
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

// Limit this first implementation to unescaped URI segments. This rules
// out encoded separators (including repeated encoding), path traversal,
// userinfo, Windows prefixes, queries and fragments in one place.
fn safe_path(path: &str) -> bool {
    path.split('/').all(|segment| {
        !segment.is_empty()
            && !segment.ends_with('.')
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    })
}

pub(super) fn root(uri: &str) -> Option<&str> {
    if uri.len() > MAX_RESOURCE_URI_CHARS {
        return None;
    }
    let root = uri.strip_suffix("/SKILL.md")?;
    let (scheme, path) = root.split_once("://")?;
    if !scheme
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
        || matches!(
            scheme.to_ascii_lowercase().as_str(),
            "file"
                | "ui"
                | "data"
                | "javascript"
                | "vbscript"
                | "about"
                | "blob"
                | "command"
                | "shell"
        )
        || !safe_path(path)
        || !name(path.rsplit('/').next()?)
    {
        return None;
    }
    Some(root)
}

pub(super) fn relative<'a>(root: &str, uri: &'a str) -> Option<&'a str> {
    if uri.len() > MAX_RESOURCE_URI_CHARS {
        return None;
    }
    let path = uri.strip_prefix(root)?.strip_prefix('/')?;
    safe_path(path).then_some(path)
}
