//! Resolve configured inference paths at the HTTP boundary. A raw adapter
//! need not have originated in a validated application catalog.

use opencode_core::{model::ProviderApi, ProviderError};

pub(crate) fn invalid() -> ProviderError {
    ProviderError::Unsupported {
        message: "Invalid provider API path or protocol for this adapter.".into(),
    }
}

pub(crate) fn endpoint(base: &str, api: &ProviderApi) -> Result<String, ProviderError> {
    let url = api.endpoint(base).ok_or_else(invalid)?;
    let base = reqwest::Url::parse(base).map_err(|_| invalid())?;
    let target = reqwest::Url::parse(&url).map_err(|_| invalid())?;
    if !matches!(base.scheme(), "http" | "https")
        || base.host_str().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.origin() != target.origin()
    {
        return Err(invalid());
    }
    Ok(url)
}
