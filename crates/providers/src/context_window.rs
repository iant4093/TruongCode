//! Default working context for GPT-6.1+ Sol and Terra, independent of
//! provider pricing. Names may be qualified by a gateway or region.
pub(crate) fn preferred(id: &str) -> Option<u32> {
    id.match_indices("gpt-")
        .any(|(start, _)| {
            (start == 0 || matches!(id.as_bytes()[start - 1], b'.' | b'/'))
                && uses_larger_window(&id[start + 4..])
        })
        .then_some(500_000)
}

fn uses_larger_window(suffix: &str) -> bool {
    let Some((version, family)) = suffix.split_once('-') else {
        return false;
    };
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    let number = |v: &str| {
        v.as_bytes().first()?.is_ascii_digit().then_some(())?;
        v.parse::<u32>().ok()
    };
    let (Some(major), Some(minor)) = (number(major), number(minor)) else {
        return false;
    };
    (major, minor) >= (6, 1)
        && ["sol", "terra"].iter().any(|name| {
            family
                .strip_prefix(name)
                .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
        })
}
