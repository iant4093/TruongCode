//! A Serve endpoint is eligible for pairing only when port 443 points
//! exclusively to this listener. Matching a port number in arbitrary JSON
//! could send a pairing PIN to an unrelated application.
use super::CommandRunner;
use serde_json::{json, Value};

pub(super) const CONFLICT: &str =
    "Tailscale HTTPS already has another route on port 443. Its settings were left unchanged.";
pub(super) const UNVERIFIED: &str =
    "Could not verify the Tailscale HTTPS route. Check Tailscale Serve and refresh.";
pub(super) const EXTERNAL: &str =
    "This route is managed outside TruongCode. Change it in Tailscale.";

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(super) enum Route {
    Vacant,
    Exact,
    Other,
    Unverified,
}

pub(super) fn hostname(name: &str) -> bool {
    name.len() <= 253
        && name.contains('.')
        && name.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && name.parse::<std::net::IpAddr>().is_err()
}

pub(super) async fn current(runner: &dyn CommandRunner, url: &str, port: u16) -> Route {
    let Some(name) = url.strip_prefix("https://").filter(|name| hostname(name)) else {
        return Route::Unverified;
    };
    let Ok(output) = runner
        .run("tailscale", &["serve", "status", "--json"])
        .await
    else {
        return Route::Unverified;
    };
    if !output.success {
        return Route::Unverified;
    }
    let Ok(value) = serde_json::from_str::<Value>(&output.stdout) else {
        return Route::Unverified;
    };
    classify(&value, name, port)
}

fn classify(value: &Value, name: &str, port: u16) -> Route {
    // A successful serve status --json may return a nil configuration.
    if value.is_null() {
        return Route::Vacant;
    }
    let Some(config) = value.as_object() else {
        return Route::Unverified;
    };
    if config.keys().any(|key| {
        !matches!(
            key.as_str(),
            "TCP" | "Web" | "Foreground" | "AllowFunnel" | "Services"
        )
    }) || config.values().any(|v| !v.is_object())
    {
        return Route::Unverified;
    }
    if config
        .get("Foreground")
        .and_then(Value::as_object)
        .is_some_and(|m| !m.is_empty())
    {
        return Route::Other;
    }
    let by_port = |section: &str| {
        config
            .get(section)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(key, _)| key.ends_with(":443"))
    };
    if by_port("AllowFunnel").any(|(_, v)| v.as_bool() != Some(false)) {
        return Route::Other;
    }
    let tcp = config.get("TCP").and_then(|v| v.get("443"));
    let mut web = by_port("Web");
    let Some((host, server)) = web.next() else {
        return if tcp.is_none() {
            Route::Vacant
        } else {
            Route::Other
        };
    };
    if web.next().is_some()
        || !host.eq_ignore_ascii_case(&format!("{name}:443"))
        || !tcp.is_some_and(|v| v == &json!({"HTTPS":true}))
    {
        return Route::Other;
    }
    // The CLI's default "off" removes all handlers at this host/port.
    // Even a second path on the same host is a conflicting configuration.
    if server == &json!({"Handlers":{"/":{"Proxy":format!("http://127.0.0.1:{port}")}}}) {
        Route::Exact
    } else {
        Route::Other
    }
}
