//! Manual return from a browser on another device. Only the authorization
//! URL is public. Never visit, log or display anything pasted by the user.
use super::{
    callback_code, CallbackIssuer, OAuthError, OAuthErrorKind, Url, MAX_CALLBACK_REQUEST_BYTES,
};
use std::{
    io,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub(super) type Reader<'a> = dyn Fn(&mut RedirectPrompt<'_>) -> io::Result<()> + Sync + 'a;

/// A private sign-in prompt with an immutable deadline. Dropping this
/// without submitting a matching response cancels the sign-in.
pub struct RedirectPrompt<'a> {
    url: &'a str,
    redirect: &'a str,
    state: &'a str,
    issuer: CallbackIssuer<'a>,
    start: Instant,
    timeout: Duration,
    result: Option<Result<Zeroizing<String>, OAuthError>>,
}

impl RedirectPrompt<'_> {
    /// The authorization link the user opens in their own browser.
    pub fn authorization_url(&self) -> &str {
        self.url
    }

    /// Maximum size of one pasted URL, including the address and query.
    pub const MAX_BYTES: usize = MAX_CALLBACK_REQUEST_BYTES;

    /// Remaining input time. Invalid answers never restart the clock.
    pub fn remaining(&self) -> Duration {
        self.timeout.saturating_sub(self.start.elapsed())
    }

    /// Return true for a complete reply to this sign-in, including a
    /// validated denial. False means discard the answer and ask again.
    pub fn submit(&mut self, value: &str) -> bool {
        if self.result.is_some() || self.remaining().is_zero() || value.len() > Self::MAX_BYTES {
            return false;
        }
        // Compare the literal address *before* URL normalization. In
        // particular, do not resolve relative paths, host aliases or userinfo.
        let value = value.trim_matches(' ');
        let Some((address, query)) = value.split_once('?') else {
            return false;
        };
        if address != self.redirect && self.redirect.strip_prefix("http://") != Some(address) {
            return false;
        }
        if !value
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'#' | b'\\'))
            || query.as_bytes().iter().enumerate().any(|(i, &b)| {
                b == b'%'
                    && !query
                        .as_bytes()
                        .get(i + 1..i + 3)
                        .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
            })
        {
            return false;
        }
        let Ok(mut url) = Url::parse(self.redirect) else {
            return false;
        };
        url.set_query(Some(query));
        self.result = match callback_code(&url, self.state, self.issuer) {
            Ok(code) => Some(Ok(Zeroizing::new(code))),
            Err(error) if error.kind() == OAuthErrorKind::Denied => Some(Err(error)),
            Err(_) => None,
        };
        self.result.is_some()
    }
}

pub(super) fn receive(
    read: &Reader<'_>,
    url: &str,
    redirect: &str,
    state: &str,
    issuer: CallbackIssuer<'_>,
    timeout: Duration,
) -> Result<Option<Zeroizing<String>>, OAuthError> {
    let mut prompt = RedirectPrompt {
        url,
        redirect,
        state,
        issuer,
        start: Instant::now(),
        timeout,
        result: None,
    };
    let result = read(&mut prompt);
    if prompt.remaining().is_zero()
        || matches!(&result,Err(error) if error.kind()==io::ErrorKind::TimedOut)
    {
        return Err(OAuthError::new(
            OAuthErrorKind::Timeout,
            "Sign-in timed out while waiting for the redirect URL. Try again.",
        ));
    }
    if let Err(error) = result {
        if error.kind() == io::ErrorKind::Interrupted {
            return Ok(None);
        }
        return Err(OAuthError::new(
            OAuthErrorKind::Authorization,
            "Could not complete private terminal input. Sign in again.",
        ));
    }
    prompt.result.transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;
    const REDIRECT: &str = "http://127.0.0.1:8752/callback";
    const RESPONSE: &str = "?state=ours&code=one%2Btwo&iss=https%3A%2F%2Fissuer.invalid";
    fn prompt(read: &Reader<'_>) -> Result<Option<Zeroizing<String>>, OAuthError> {
        receive(
            read,
            "https://issuer.invalid/sign-in",
            REDIRECT,
            "ours",
            CallbackIssuer {
                expected: Some("https://issuer.invalid"),
                required: true,
            },
            Duration::from_secs(40),
        )
    }

    #[test]
    fn only_the_exact_pending_mcp_redirect_can_finish_a_manual_return() {
        for address in [REDIRECT, "127.0.0.1:8752/callback"] {
            let code = prompt(&|entry| {
                assert_eq!(entry.authorization_url(), "https://issuer.invalid/sign-in");
                let time = entry.remaining();
                for other in [
                    "one+two",
                    "https://127.0.0.1:8752/callback",
                    "127.0.0.1:8753/callback",
                    "localhost:8752/callback",
                    "127.0.0.1:8752/callback/",
                    "127.0.0.1:8752/other/../callback",
                    "http://other.invalid@127.0.0.1:8752/callback",
                    "127.0.0.1:8752/call%62ack",
                    "//127.0.0.1:8752/callback",
                ] {
                    assert!(!entry.submit(&format!("{other}{RESPONSE}")));
                }
                for query in [
                    "?state=ours&code=one",
                    "?state=another&code=one&iss=https://issuer.invalid",
                    "?state=ours&error=access_denied&iss=https://different.invalid",
                    "?state=ours&state=ours&code=one&iss=https://issuer.invalid",
                    "?state=ours&code=one&code=two&iss=https://issuer.invalid",
                    "?state=ours&code=one&error=access_denied&iss=https://issuer.invalid",
                    "?state=ours&code=one&iss=https://issuer.invalid#fragment",
                    "?state=ours&code=one%&iss=https://issuer.invalid",
                    "?state=ours&code=one&iss=https://issuer.invalid\n",
                ] {
                    assert!(!entry.submit(&format!("{address}{query}")));
                }
                assert!(!entry.submit(&format!(
                    "{address}{RESPONSE}&extra={}",
                    "x".repeat(RedirectPrompt::MAX_BYTES)
                )));
                assert!(entry.remaining() <= time);
                assert!(entry.submit(&format!(" {address}{RESPONSE} ")));
                assert!(!entry.submit(&format!("{address}{RESPONSE}")));
                Ok(())
            })
            .unwrap()
            .unwrap();
            assert_eq!(code.as_str(), "one+two");
        }
    }
    #[test]
    fn private_input_errors_and_denial_never_release_a_code_or_echo_the_paste() {
        for kind in [
            ErrorKind::Interrupted,
            ErrorKind::Other,
            ErrorKind::TimedOut,
        ] {
            let result = prompt(&|entry| {
                assert!(entry.submit(&format!("{REDIRECT}{RESPONSE}")));
                Err(io::Error::new(kind, "hidden-input"))
            });
            if kind == ErrorKind::Interrupted {
                assert!(result.unwrap().is_none());
            } else {
                let error = result.unwrap_err();
                assert_eq!(
                    error.kind(),
                    if kind == ErrorKind::TimedOut {
                        OAuthErrorKind::Timeout
                    } else {
                        OAuthErrorKind::Authorization
                    }
                );
                assert!(!error.message().contains("hidden-input"));
            }
        }
        let denied=prompt(&|entry| {
            assert!(entry.submit(&format!("{REDIRECT}?state=ours&iss=https://issuer.invalid&error=access_denied&error_description=hidden-input")));
            Ok(())
        }).unwrap_err();
        assert_eq!(denied.kind(), OAuthErrorKind::Denied);
        assert!(!denied.message().contains("hidden-input"));
        let timeout = receive(
            &|entry| {
                assert!(!entry.submit(&format!("{REDIRECT}?state=ours&code=late")));
                Ok(())
            },
            "https://issuer.invalid",
            REDIRECT,
            "ours",
            CallbackIssuer::default(),
            Duration::ZERO,
        )
        .unwrap_err();
        assert_eq!(timeout.kind(), OAuthErrorKind::Timeout);
    }
}
