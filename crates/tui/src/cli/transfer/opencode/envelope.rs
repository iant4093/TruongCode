//! Narrow discriminator for current OpenCode session transfers. A legacy
//! export can still be selected explicitly. The values checked here never
//! become the destination path, model, permissions, identity or usage.
use super::{valid_import_timestamp, MAX_SESSION_IMPORT_BYTES};
use serde::{de::IgnoredAny, Deserialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transfer {
    info: Header,
    // The importer separately checks the bounded array, IDs and parts.
    #[serde(rename = "messages")]
    _messages: IgnoredAny,
    #[serde(default)]
    location: Option<Location>,
}

#[derive(Deserialize)]
struct Header {
    id: String,
    #[serde(rename = "projectID")]
    project: String,
    cost: f64,
    tokens: Usage,
    time: Times,
    location: Location,
}

#[derive(Deserialize)]
struct Location {
    directory: String,
}

#[derive(Deserialize)]
struct Usage {
    input: f64,
    output: f64,
    reasoning: f64,
    cache: Cache,
}

#[derive(Deserialize)]
struct Cache {
    read: f64,
    write: f64,
}

#[derive(Deserialize)]
struct Times {
    created: i64,
    updated: i64,
}

fn nonempty(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control)
}

pub(in crate::cli::transfer) fn current_export(json: &str) -> bool {
    if json.len() > MAX_SESSION_IMPORT_BYTES {
        return false;
    }
    let Ok(Transfer { info, location, .. }) = serde_json::from_str(json) else {
        return false;
    };
    let usage = info.tokens;
    info.id.strip_prefix("ses_").is_some_and(nonempty)
        && nonempty(&info.project)
        && nonempty(&info.location.directory)
        && location.is_none_or(|loc| nonempty(&loc.directory))
        && valid_import_timestamp(info.time.created)
        && valid_import_timestamp(info.time.updated)
        && info.time.created <= info.time.updated
        && [
            info.cost,
            usage.input,
            usage.output,
            usage.reasoning,
            usage.cache.read,
            usage.cache.write,
        ]
        .into_iter()
        .all(|value| value.is_finite() && value >= 0.0)
}
