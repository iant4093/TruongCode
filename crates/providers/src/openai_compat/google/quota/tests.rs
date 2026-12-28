use super::*;
use crate::openai_compat::{google, interactions, Media, OpenAiCompatConfig, OpenAiCompatProvider};
use crate::timeout::should_retry;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn rpc(violations: Value, delay: &str) -> Value {
    json!({"error":{
        "code":429, "status":"RESOURCE_EXHAUSTED", "message":"Quota exceeded for private-fixture",
        "details":[{"@type":FAILURE,"violations":violations},{"@type":RETRY,"retryDelay":delay}]
    }})
}

fn minute() -> Value {
    json!({"quotaId":"GenerateRequestsPerMinutePerProjectPerModel-FreeTier","quotaValue":"240"})
}

#[test]
fn google_rpc_delays_match_short_quotas_in_both_envelopes_and_follow_http_precedence() {
    for (period, delay, ms) in [
        (
            "GenerateContentPaidTierInputTokensPerModelPerMinute",
            "23s",
            23000,
        ),
        (
            "GenerateRequestsPerMinutePerProjectPerModel-FreeTier",
            "12.345s",
            12345,
        ),
        ("GenerateRequestsPerSecondPerProjectPerModel", "500ms", 500),
        ("GenerateRequestsPerSecond", "0s", 0),
    ] {
        let value = rpc(json!([{"quotaId":period}]), delay);
        for body in [value.to_string(), json!([value]).to_string()] {
            let (error, veto) = classify(&body, true, None);
            assert!(should_retry(&error) && !veto);
            assert_eq!(error.status(), Some(429));
            assert_eq!(error.retry_after(), Some(Duration::from_millis(ms)));
            assert!(!error.to_string().contains("private-fixture"));
            let header = Some(Duration::from_secs(5));
            assert_eq!(classify(&body, true, header).0.retry_after(), header);
        }
    }
}

#[test]
fn google_daily_mixed_unknown_and_zero_quotas_stop_despite_retry_info() {
    for rows in [
        json!([{"quotaId":"GenerateRequestsPerDayPerModel","quotaValue":"100"}]),
        json!([minute(),{"quotaId":"RequestsPerDay"}]),
        json!([minute(),{"quotaId":"Unexpected"}]),
        json!([{"quotaId":"GenerateRequestsPerMinute","quotaValue":"0"}]),
        json!([{"quotaId":"GenerateRequestsPerSecond","quotaValue":0}]),
        json!([]),
    ] {
        let (error, veto) = classify(&rpc(rows, "38s").to_string(), true, None);
        assert!(veto && error.to_string().contains("quota exhausted"));
        assert_eq!(error.retry_after(), Some(Duration::from_secs(38)));
    }
    let mut value = rpc(json!([minute()]), "42s");
    value["error"]["message"] =
        json!("Quota exceeded for metric: requests, LIMIT: 0, model: private");
    assert!(classify(&value.to_string(), true, Some(Duration::ZERO)).1);
    value["error"]["message"] = json!("Quota exceeded for metric: requests, limit: 0.5");
    assert!(!classify(&value.to_string(), true, None).1);
    value["error"]["details"].as_array_mut().unwrap().remove(0);
    assert!(classify(&value.to_string(), true, None).1);
}

#[test]
fn google_rpc_advice_is_bounded_and_requires_a_complete_unambiguous_response() {
    let mut value = rpc(json!([minute()]), "1s");
    for input in [
        "+1s",
        "-1s",
        ".5s",
        "1.s",
        "1.2.3s",
        "1e4s",
        "0.0000000012s",
        "12",
        "-0s",
        "NaNs",
        "1s\\n",
    ] {
        assert_eq!(parse_delay(input), None);
    }
    assert_eq!(parse_delay("0.000000001s"), Some(Duration::from_nanos(1)));
    assert_eq!(parse_delay("0.000000001ms"), Some(Duration::from_nanos(1)));
    let (error, stop) = classify(&value.to_string(), false, None);
    assert!(stop);
    assert_eq!(error.retry_after(), None);
    let ambiguous = json!([value, value]);
    assert_eq!(
        classify(&ambiguous.to_string(), true, None).0.retry_after(),
        None
    );
    value["error"]["details"][1]["retryDelay"] = json!("not a duration");
    assert!(classify(&value.to_string(), true, None).1);
    value["error"]["details"][1]["retryDelay"] = json!("999999999999999999999999999s");
    let error = classify(&value.to_string(), true, None).0;
    assert_eq!(error.retry_after(), Some(MAX_RETRY_AFTER));
    assert!(!should_retry(&error));
    assert_eq!(classify("{}", true, None).0.retry_after(), None);
}

// Feed a real bounded HTTP rejection through the same classifier that
// handles the Chat and Interactions endpoints. Never contact either one.
async fn rejection(
    provider: &str,
    endpoint: &str,
    status: u16,
    headers: &str,
    body: String,
) -> (ProviderError, bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let reply = format!(
        "HTTP/1.1 {status} Error\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    );
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0_u8; 1024];
        assert_ne!(stream.read(&mut buf).await.unwrap(), 0);
        stream.write_all(reply.as_bytes()).await.unwrap();
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let response = client.get(format!("http://{addr}/")).send().await.unwrap();
    server.await.unwrap();
    let api = OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: endpoint.into(),
        api_key: "synthetic".into(),
    })
    .with_provider_id(provider);
    api.classify_http_error(endpoint, response, None, Media::None, false)
        .await
}

#[tokio::test]
async fn google_rpc_delay_only_applies_to_direct_early_rejections_and_respects_vetoes() {
    let body = rpc(json!([minute()]), "12.345s").to_string();
    for endpoint in [google::ENDPOINT, interactions::ENDPOINT] {
        let (error, veto) = rejection("google", endpoint, 429, "", body.clone()).await;
        assert!(!veto && should_retry(&error));
        assert!(!error.to_string().contains("private-fixture"));
        assert_eq!(error.retry_after(), Some(Duration::from_millis(12345)));
        let (error, veto) = rejection(
            "google",
            endpoint,
            429,
            "retry-after: 5\r\nx-should-retry: false\r\n",
            body.clone(),
        )
        .await;
        assert!(veto);
        assert_eq!(error.retry_after(), Some(Duration::from_secs(5)));
        let (error, veto) = rejection(
            "google",
            endpoint,
            429,
            "",
            format!("{body}{}", " ".repeat(2048)),
        )
        .await;
        assert!(veto);
        assert_eq!(error.retry_after(), None);
    }
    for (provider, endpoint, status) in [
        ("alias", google::ENDPOINT, 429),
        ("google", "https://example.invalid/v1beta/interactions", 429),
        ("google", google::ENDPOINT, 403),
    ] {
        let (error, _) = rejection(provider, endpoint, status, "", body.clone()).await;
        assert_eq!(error.retry_after(), None);
    }
}
