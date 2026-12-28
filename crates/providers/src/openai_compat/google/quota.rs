//! Google reports both short rate limits and exhausted quotas as HTTP 429.
//! Only direct Google requests reach this parser. No detail from the RPC
//! envelope is copied into the diagnostic or a retry event.
use crate::timeout::MAX_RETRY_AFTER;
use opencode_core::ProviderError;
use serde_json::Value;
use std::time::Duration;

const FAILURE: &str = "type.googleapis.com/google.rpc.QuotaFailure";
const RETRY: &str = "type.googleapis.com/google.rpc.RetryInfo";

/// Like a header veto, the second return value can only prevent a replay.
/// The caller still owns attempt limits, cancellation and the timer cap.
pub(in crate::openai_compat) fn classify(
    body: &str,
    complete: bool,
    header: Option<Duration>,
) -> (ProviderError, bool) {
    let mut delay = None;
    let mut exhausted = false;
    let mut incomplete = !complete;
    if let Some(value) = complete
        .then(|| serde_json::from_str::<Value>(body).ok())
        .flatten()
    {
        let root = match &value {
            Value::Array(entries) if entries.len() == 1 => &entries[0],
            _ => &value,
        };
        let error = &root["error"];
        if error["status"] == "RESOURCE_EXHAUSTED" && error["code"] == 429 {
            let message = error["message"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let mut short = false;
            let mut hard = zero_limit(&message);
            for detail in error["details"].as_array().into_iter().flatten() {
                match detail["@type"].as_str() {
                    Some(FAILURE) => {
                        let Some(violations) =
                            detail["violations"].as_array().filter(|v| !v.is_empty())
                        else {
                            hard = true;
                            continue;
                        };
                        for violation in violations {
                            if short_period(violation) {
                                short = true;
                            } else {
                                hard = true;
                            }
                        }
                    }
                    Some(RETRY) => {
                        if let Some(hint) = detail["retryDelay"].as_str().and_then(parse_delay) {
                            delay = delay.max(Some(hint));
                        } else if header.is_none() {
                            incomplete = true;
                        }
                    }
                    _ => {}
                }
            }
            exhausted = hard || (!short && message.contains("quota"));
        }
    }
    let message = if exhausted {
        "Google quota exhausted. Check the project's quota and billing settings before retrying."
    } else if incomplete {
        "Google rate limit. Could not verify the retry instructions. Try again later."
    } else {
        "Google rate limit. Wait before retrying."
    };
    (
        ProviderError::RateLimited {
            message: message.into(),
            retry_after: header.or(delay),
        },
        exhausted || incomplete,
    )
}

fn short_period(row: &Value) -> bool {
    let id = row["quotaId"].as_str().unwrap_or_default();
    if !id.contains("PerMinute") && !id.contains("PerSecond") {
        return false;
    }
    // A zero allowance never recovers at the next minute boundary.
    match row.get("quotaValue") {
        None => true,
        Some(Value::String(value)) => value.parse::<u64>().is_ok_and(|v| v > 0),
        Some(value) => value.as_u64().is_some_and(|v| v > 0),
    }
}

fn zero_limit(message: &str) -> bool {
    message.match_indices("limit:").any(|(index, marker)| {
        if message[..index].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            return false;
        }
        let raw = message[index + marker.len()..].trim_start();
        let number = raw
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .next()
            .unwrap_or_default();
        number.parse::<f64>() == Ok(0.0)
    })
}

// RetryInfo normally uses decimal seconds. Some Gemini responses use
// milliseconds. Reject signs, exponents, Unicode digits and partial values.
fn parse_delay(value: &str) -> Option<Duration> {
    let (raw, scale) = if let Some(ms) = value.strip_suffix("ms") {
        (ms, 1_000_u64)
    } else {
        (value.strip_suffix('s')?, 1)
    };
    let (whole, fraction) = match raw.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (raw, ""),
    };
    if whole.is_empty()
        || !whole.bytes().all(|c| c.is_ascii_digit())
        || fraction.len() > 9
        || !fraction.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let seconds = whole.parse::<u64>().unwrap_or(u64::MAX);
    let nanos = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<u64>().ok()? * 10u64.pow(9 - fraction.len() as u32)
    };
    let total = seconds.saturating_mul(1_000_000_000).saturating_add(nanos);
    Some(Duration::from_nanos(total.div_ceil(scale)).min(MAX_RETRY_AFTER))
}

#[cfg(test)]
mod tests;
