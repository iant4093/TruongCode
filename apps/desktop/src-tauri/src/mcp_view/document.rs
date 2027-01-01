//! Serve a single, inert shell. The trusted script assigns the app to
//! sandboxed srcdoc. Neither the shell nor the child gets a network origin.
use super::Payload;
use serde_json::Value;
use tauri::http::{header, HeaderValue, Response, StatusCode};

const MAX_BYTES: usize = 1024 * 1024;
const INVALID: &str = "This MCP App is too large or has an invalid preview document.";
pub(super) const GUARD: &str = include_str!("guard.js");
const BRIDGE: &str = include_str!("bridge.js");
const SHELL: &str = include_str!("shell.html");

// srcdoc inherits this policy. Apps may contain inline scripts and CSS, but
// cannot import scripts, create network connections, embed other sites,
// submit forms or base relative URLs at a different origin.
const CSP: &str = concat!(
    "default-src 'none'; base-uri 'none'; object-src 'none'; connect-src 'none'; ",
    "frame-src 'none'; child-src 'none'; frame-ancestors 'none'; form-action 'none'; ",
    "worker-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; ",
    "img-src data:; font-src data:; media-src 'none'"
);
const PERMISSIONS: &str = concat!(
    "camera=(), microphone=(), geolocation=(), display-capture=(), fullscreen=(), ",
    "clipboard-read=(), clipboard-write=(), payment=(), usb=(), serial=(), hid=(), ",
    "bluetooth=(), accelerometer=(), gyroscope=(), magnetometer=(), ",
    "publickey-credentials-get=(), storage-access=(), screen-wake-lock=()"
);

fn bounded(value: &Value, depth: usize, remaining: &mut usize) -> bool {
    if depth > 64 || *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    match value {
        Value::Array(array) => array.iter().all(|item| bounded(item, depth + 1, remaining)),
        Value::Object(object) => object
            .values()
            .all(|item| bounded(item, depth + 1, remaining)),
        _ => true,
    }
}

fn valid_object(value: &Value) -> bool {
    value.is_object()
        && bounded(value, 0, &mut 65536)
        && serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= MAX_BYTES)
}

#[cfg(test)]
pub(super) fn shell(payload: Payload) -> Result<Vec<u8>, String> {
    render(payload, false)
}

pub(super) fn render(payload: Payload, review: bool) -> Result<Vec<u8>, String> {
    if payload.html.len() > MAX_BYTES
        || payload.html.trim().is_empty()
        || payload.html.contains('\0')
        || !valid_object(&payload.input)
        || !valid_object(&payload.result)
        || !payload.result.get("content").is_some_and(Value::is_array)
    {
        return Err(INVALID.to_owned());
    }
    let mut boot = serde_json::Map::new();
    if review {
        boot.insert("review".into(), true.into());
    }
    boot.insert("version".into(), env!("CARGO_PKG_VERSION").into());
    boot.insert("guard".into(), GUARD.into());
    boot.insert("html".into(), payload.html.into());
    boot.insert("input".into(), payload.input);
    boot.insert("result".into(), payload.result);
    // Data is in a non-executable JSON script. Escaping every '<' also
    // handles mixed-case end tags, HTML comments and script escape states.
    let escaped = serde_json::to_string(&boot)
        .map_err(|_| INVALID)?
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026");
    Ok(SHELL
        .replacen("__BRIDGE__", BRIDGE, 1)
        .replacen("__PAYLOAD__", &escaped, 1)
        .into_bytes())
}

pub(super) fn response(document: Option<Vec<u8>>) -> Response<Vec<u8>> {
    let status = if document.is_some() {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    };
    let mut response = Response::new(document.unwrap_or_default());
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert("x-dns-prefetch-control", HeaderValue::from_static("off"));
    headers.insert("permissions-policy", HeaderValue::from_static(PERMISSIONS));
    response
}
