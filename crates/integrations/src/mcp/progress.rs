//! Numeric progress stays inside a single live connection. Never display
//! server-supplied messages, route by a model call id or extend a deadline.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use opencode_core::event::{AgentEvent, EventBus};
use opencode_core::tool::ToolContext;
use serde_json::{Number, Value};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const INTERVAL: Duration = Duration::from_millis(250);
const MAX_REPORTS: usize = 10;
const MAX_VALUE: f64 = 1_000_000_000_000.0;

/// Discard arbitrary server text before forwarding to the active call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sample {
    token: Uuid,
    value: Number,
    total: Option<Number>,
}

impl Sample {
    pub(super) fn parse(params: &Value) -> Option<Self> {
        let raw = params["progressToken"].as_str()?;
        if raw.len() != 36 {
            return None;
        }
        let token = Uuid::parse_str(raw).ok()?;
        if raw != token.to_string() {
            return None;
        }
        let value = params["progress"].as_number()?;
        let current = value.as_f64()?;
        if !(0.0..=MAX_VALUE).contains(&current) {
            return None;
        }
        let total = match params.get("total") {
            Some(v) => {
                let total = v.as_number()?;
                let n = total.as_f64()?;
                if n <= 0.0 || n > MAX_VALUE || current > n {
                    return None;
                }
                Some(total.clone())
            }
            None => None,
        };
        Some(Self {
            token,
            value: value.clone(),
            total,
        })
    }
}

struct Call {
    session: Uuid,
    id: String,
    events: EventBus,
    cancel: CancellationToken,
    continued: bool,
    latest: Option<f64>,
    last: Option<Instant>,
    rendered: String,
    reports: usize,
}

impl Call {
    fn observe(&mut self, sample: Sample) {
        let Some(progress) = sample.value.as_f64() else {
            return;
        };
        if self.cancel.is_cancelled()
            || self.reports >= MAX_REPORTS
            || self.latest.is_some_and(|prior| progress <= prior)
        {
            return;
        }
        self.latest = Some(progress);
        let total = sample.total.as_ref().and_then(Number::as_f64);
        let finished = total == Some(progress);
        // The progress event carries an append-only delta. Leave room for
        // the final measurement under fast senders and very long calls.
        if !finished
            && (self.reports >= MAX_REPORTS - 1
                || self.last.is_some_and(|t| t.elapsed() < INTERVAL))
        {
            return;
        }
        let value = if let Some(n) = total {
            format!("{}%", (progress / n * 100.0).floor() as u8)
        } else {
            let mut value = format!("{progress:.2}");
            while value.ends_with('0') {
                value.pop();
            }
            if value.ends_with('.') {
                value.pop();
            }
            value
        };
        if value == self.rendered {
            return;
        }
        let prefix = if self.reports > 0 {
            " → "
        } else if self.continued {
            "\nMCP progress · "
        } else {
            "MCP progress · "
        };
        self.events.publish(AgentEvent::ToolCallProgress {
            session_id: self.session,
            call_id: self.id.clone(),
            delta: format!("{prefix}{value}"),
        });
        self.reports += 1;
        self.last = Some(Instant::now());
        self.rendered = value;
    }
}

/// A manager creates a fresh registry for each connection attempt.
#[derive(Default)]
pub(super) struct Registry(Mutex<HashMap<Uuid, Call>>);

impl Registry {
    pub(super) fn bind(&self, ctx: &ToolContext, continued: bool) -> Lease<'_> {
        let mut calls = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut token = Uuid::new_v4();
        while calls.contains_key(&token) {
            token = Uuid::new_v4();
        }
        calls.insert(
            token,
            Call {
                session: ctx.session_id,
                id: ctx.call_id.clone(),
                events: ctx.events.clone(),
                cancel: ctx.cancel.clone(),
                continued,
                latest: None,
                last: None,
                rendered: String::new(),
                reports: 0,
            },
        );
        Lease {
            registry: self,
            token,
        }
    }

    pub(super) fn observe(&self, sample: Sample) {
        if let Some(call) = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&sample.token)
        {
            call.observe(sample);
        }
    }
}

/// The RPC future owns this lease, not the server or question broker.
/// Dropping the future cancels routing, including during transport errors.
pub(super) struct Lease<'a> {
    registry: &'a Registry,
    token: Uuid,
}
impl Lease<'_> {
    pub(super) fn token(&self) -> String {
        self.token.to_string()
    }
}
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.registry
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn only_fresh_monotonic_numeric_reports_reach_the_exact_owner_until_drop() {
        let registry = Registry::default();
        let events = EventBus::default();
        let mut received = events.subscribe();
        let token = Uuid::new_v4();
        let session = Uuid::new_v4();
        let lease = Lease {
            registry: &registry,
            token,
        };
        let cancel = CancellationToken::new();
        registry.0.lock().unwrap().insert(
            token,
            Call {
                session,
                id: "live-call".into(),
                events,
                cancel: cancel.clone(),
                continued: false,
                latest: None,
                last: None,
                rendered: String::new(),
                reports: 0,
            },
        );
        let report = |v: Value| registry.observe(Sample::parse(&v).unwrap());
        for invalid in [
            json!({"progressToken":token,"progress":-1}),
            json!({"progressToken":token,"progress":2,"total":1}),
            json!({"progressToken":token,"progress":"5"}),
            json!({"progressToken":token,"progress":0,"total":0}),
            json!({"progressToken":token,"progress":1,"total":null}),
            json!({"progressToken":token,"progress":1e200}),
            json!({"progressToken":"bad","progress":1}),
            json!({"progress":2}),
        ] {
            assert!(Sample::parse(&invalid).is_none());
        }
        report(json!({"progressToken":Uuid::new_v4(),"progress":10}));
        assert!(received.try_recv().is_err());
        let send =
            |n| report(json!({"progressToken":token,"progress":n,"total":500,"message":"private"}));
        for n in 0..200 {
            send(n);
        }
        tokio::time::advance(INTERVAL).await;
        send(1);
        send(199);
        let first = received.try_recv().unwrap();
        assert!(
            matches!(first,AgentEvent::ToolCallProgress{session_id,call_id,delta}
            if session_id==session && call_id=="live-call" && delta=="MCP progress · 0%")
        );
        assert!(received.try_recv().is_err());
        for n in 200..=500 {
            tokio::time::advance(INTERVAL).await;
            send(n);
        }
        let mut lines = Vec::new();
        while let Ok(event) = received.try_recv() {
            if let AgentEvent::ToolCallProgress { delta, .. } = event {
                lines.push(delta);
            } else {
                panic!("wrong event");
            }
        }
        assert_eq!(lines.len(), MAX_REPORTS - 1);
        assert_eq!(lines.last().unwrap(), " → 100%");
        assert!(lines.iter().all(|line| !line.contains("private")));
        drop(lease);
        assert!(registry.0.lock().unwrap().is_empty());
        report(json!({"progressToken":token,"progress":900}));
        assert!(received.try_recv().is_err());
    }
}
