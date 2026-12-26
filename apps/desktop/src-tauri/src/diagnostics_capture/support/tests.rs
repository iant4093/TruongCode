use super::super::tests::sample;
use super::*;
use crate::bridge::{EventSink, TauriEventSink};
use crate::tests::mock_context_with_updater_plugin;
use serde_json::{json, Value};
use std::{fs, path::Path};

#[test]
fn cancelled_tool_receipts_count_without_inflating_errors_or_disclosing_content() {
    let mut counts = Counts::default();
    assert!(json!(counts).get("tool_cancellations").is_none());
    for cancelled in [true, false, true] {
        counts.record(&AgentEvent::ToolCallCompleted {
            session_id: Uuid::new_v4(),
            message_id: Uuid::new_v4(),
            call_id: "private".into(),
            name: "private".into(),
            output: "Cancelled by user".into(),
            is_error: true,
            cancelled,
            exit_code: None,
            truncated: false,
            diff: None,
            images: vec![],
        });
    }
    let wire = json!(counts);
    assert_eq!(wire["tool_results"], 3);
    assert_eq!(wire["tool_errors"], 1);
    assert_eq!(wire["tool_cancellations"], 2);
    assert!(wire.as_object().unwrap().values().all(|v| v.is_u64()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn support_log_counts_outcomes_without_content_or_recordings() {
    let app = crate::with_commands(tauri::test::mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink = TauriEventSink::new(app.handle().clone());
    let session_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    for reason in [
        TurnStopReason::Completed,
        TurnStopReason::Cancelled,
        TurnStopReason::MaxSteps,
        TurnStopReason::Error,
    ] {
        sink.emit(&AgentEvent::TurnFinished {
            session_id,
            steps: 9,
            reason,
        });
    }
    for status in [Some(429), Some(403), None, Some(503), Some(501)] {
        sink.emit(&AgentEvent::ProviderRetry {
            session_id,
            message_id,
            attempt: 65,
            delay_ms: 2283,
            status,
        });
    }
    for (is_error, truncated) in [(true, true), (false, false), (false, true)] {
        sink.emit(&AgentEvent::ToolCallCompleted {
            session_id,
            message_id,
            call_id: "PRIVATE_CALL".into(),
            name: "PRIVATE_NAME".into(),
            output: "PRIVATE_BODY".into(),
            is_error,
            cancelled: false,
            exit_code: None,
            truncated,
            diff: Some("PRIVATE_DIFF".into()),
            images: vec![],
        });
    }
    sink.emit(&AgentEvent::ContextCompacted {
        session_id,
        compacted_up_to_message_id: message_id,
        summary: "PRIVATE_SUMMARY".into(),
    });
    sink.emit(&AgentEvent::TextDelta {
        session_id,
        message_id,
        delta: "PRIVATE_PROMPT".into(),
    });
    sink.emit(&AgentEvent::Error {
        session_id: Some(session_id),
        fatal: true,
        message: "PRIVATE_ERROR".into(),
    });
    let log = app.state::<Log>();
    let preview = log.preview(&sample().to_string()).unwrap();
    let body: Value = serde_json::from_str(&preview.contents).unwrap();
    assert_eq!(body["capture"], sample());
    assert_eq!(body["format"], "truongcode.support.v1");
    assert_eq!(
        body["events"],
        json!({
            "turns_completed":1,"turns_cancelled":1,"turns_failed":1,"turns_at_step_limit":1,
            "tool_results":3,"tool_errors":1,"tool_previews":2,"context_compactions":1,
            "retry_rate_limit":1,"retry_other":1,"retry_network":1,"retry_server":2,
        })
    );
    assert!(preview.contents.len() < MAX_BYTES as usize);
    assert!(!preview.contents.contains("PRIVATE"));
    for id in [session_id, message_id, preview.ticket] {
        assert!(!preview.contents.contains(&id.to_string()));
    }
    let mut other = sample();
    other["runtime"] = json!("preview");
    assert!(log.preview(&other.to_string()).is_err());
    let next = Log::default().preview(&sample().to_string()).unwrap();
    let json: Value = serde_json::from_str(&next.contents).unwrap();
    assert!(json["events"]
        .as_object()
        .unwrap()
        .values()
        .all(|count| count == 0));
}

#[test]
fn support_log_is_reviewed_exactly_once_expires_and_never_overwrites_files() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("support.json");
    let log = Log::default();
    let capture = sample().to_string();
    let old = log.preview(&capture).unwrap();
    let review = log.preview(&capture).unwrap();
    assert_ne!(review.ticket, old.ticket);
    assert!(log.check(review.ticket, Instant::now() + TTL).is_err());
    assert!(log.save(old.ticket, &path).is_err());
    log.discard(old.ticket);
    assert!(log.check(review.ticket, Instant::now()).is_ok());
    for invalid in [
        "support.tcdiag",
        "new.json:stream",
        "unsafe.txt",
        "support.json.txt",
    ] {
        let wrong = folder.path().join(invalid);
        assert!(log.save(review.ticket, &wrong).is_err());
        assert!(!wrong.exists());
    }
    assert!(log.save(review.ticket, Path::new("relative.json")).is_err());
    log.counts.lock().unwrap().turns_completed = 23;
    log.save(review.ticket, &path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), review.contents);
    assert!(log
        .save(review.ticket, &folder.path().join("duplicate.json"))
        .is_err());
    let changed = log.preview(&capture).unwrap();
    assert!(log.save(changed.ticket, &path).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), review.contents);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt};
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        let link = folder.path().join("linked.json");
        let target = folder.path().join("private");
        symlink(&target, &link).unwrap();
        assert!(log.save(changed.ticket, &link).is_err());
        assert!(!target.exists());
    }
    log.discard(changed.ticket);
    assert!(log.check(changed.ticket, Instant::now()).is_err());
}
