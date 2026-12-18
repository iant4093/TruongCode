//! Per-tool monotonic 429 deadlines. Nothing from an API key, query, or
//! provider response body is stored. Keyless and keyed quotas are separate.
use super::{WebsearchKeys, WebsearchProvider, EXA_ONLY, TAVILY_ONLY};
use opencode_core::ToolError;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use std::sync::Mutex;
use tokio::time::{Duration, Instant};

const FALLBACK_SECONDS: u64 = 60;
const MAX_SECONDS: u64 = 300;

#[derive(Default)]
pub(super) struct Cooldowns {
    // Each provider has one slot for keyless calls and one for keyed calls.
    tavily: Mutex<[Option<Instant>; 2]>,
    exa: Mutex<[Option<Instant>; 2]>,
}

impl Cooldowns {
    fn slots(&self, provider: WebsearchProvider) -> &Mutex<[Option<Instant>; 2]> {
        match provider {
            WebsearchProvider::Tavily => &self.tavily,
            WebsearchProvider::Exa => &self.exa,
        }
    }

    pub fn record(&self, provider: WebsearchProvider, keyed: bool, headers: &HeaderMap) {
        // Accept delta-seconds only. Dates or invalid values use the
        // default so a server cannot pin a provider out of rotation.
        let seconds = headers
            .get(RETRY_AFTER)
            .and_then(|header| header.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(FALLBACK_SECONDS)
            .min(MAX_SECONDS);
        let deadline = Instant::now() + Duration::from_secs(seconds);
        let mut slots = self
            .slots(provider)
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let slot = &mut slots[usize::from(keyed)];
        // Two in-flight requests may both receive a 429. A shorter
        // response must never undo the server's longer active deadline.
        *slot = Some(slot.map_or(deadline, |previous| previous.max(deadline)));
    }

    fn until(
        &self,
        provider: WebsearchProvider,
        keys: &WebsearchKeys,
        now: Instant,
    ) -> Option<Instant> {
        let keyed = keys.get(provider).is_some_and(|key| !key.trim().is_empty());
        let slots = self
            .slots(provider)
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        slots[usize::from(keyed)].filter(|deadline| *deadline > now)
    }

    pub fn plan(
        &self,
        keys: &WebsearchKeys,
    ) -> Result<(&'static [WebsearchProvider], Option<WebsearchProvider>), ToolError> {
        let now = Instant::now();
        let tavily = self.until(WebsearchProvider::Tavily, keys, now);
        let exa = self.until(WebsearchProvider::Exa, keys, now);
        match (tavily, exa) {
            (None, None) => Ok((&WebsearchProvider::ALL, None)),
            (Some(_), None) => Ok((&EXA_ONLY, Some(WebsearchProvider::Tavily))),
            (None, Some(_)) => Ok((&TAVILY_ONLY, Some(WebsearchProvider::Exa))),
            (Some(a), Some(b)) => {
                let seconds = (a.min(b) - now).as_millis().div_ceil(1000).max(1);
                Err(ToolError::Other(format!("Web search paused after recent rate limits (HTTP 429) from Tavily and Exa. Try again in {seconds}s.")))
            }
        }
    }
}

pub(super) fn note(provider: WebsearchProvider) -> String {
    format!("{provider} skipped after a recent rate limit (HTTP 429)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn cooldown_bounds_retry_after_and_separates_keyless_quota() {
        let cooldowns = Cooldowns::default();
        let provider = WebsearchProvider::Tavily;
        let keyless = WebsearchKeys::default();
        let keyed = WebsearchKeys {
            tavily: Some("test-key".into()),
            exa: None,
        };
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, "999999".parse().unwrap());
        cooldowns.record(provider, false, &headers);
        headers.insert(RETRY_AFTER, "1".parse().unwrap());
        cooldowns.record(provider, false, &headers);
        tokio::time::advance(Duration::from_secs(299)).await;
        assert_eq!(cooldowns.plan(&keyless).unwrap().1, Some(provider));
        assert_eq!(cooldowns.plan(&keyed).unwrap().1, None);
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(cooldowns.plan(&keyless).unwrap().1, None);
        headers.insert(RETRY_AFTER, "unknown".parse().unwrap());
        cooldowns.record(provider, true, &headers);
        tokio::time::advance(Duration::from_secs(59)).await;
        assert_eq!(cooldowns.plan(&keyed).unwrap().1, Some(provider));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(cooldowns.plan(&keyed).unwrap().1, None);
    }
}
