use super::*;

fn start(host: &mut Host) -> TurnReply {
    host.options.mini_replay = Some(0);
    host.options.mini_scrollback = true;
    host.state.mini_replay = Some(0);
    host.state.last_error = None;
    prepare_queue_job(host);
    host.state.begin_mini_turn(host.job_seq, &host.runner);
    host.turn_reply(host.job_seq)
}

async fn settle(host: &mut Host) {
    let item = tokio::time::timeout(Duration::from_secs(3), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(&item,Background::Turn{job_id,..} if *job_id==host.job_seq));
    host.handle_background(item).await;
}

fn count(state: &AppState, needle: &str) -> usize {
    state
        .transcript
        .iter()
        .filter(|row| matches!(row,TranscriptEntry::Notice{text,..} if text.contains(needle)))
        .count()
}

#[tokio::test]
async fn pre_step_failure_survives_each_lost_receipt_and_only_appears_once_before_the_summary() {
    let endpoint = MockAnthropic::start().await;
    for case in [
        "complete",
        "no_error",
        "no_finish",
        "no_events",
        "duplicate",
        "separated",
        "other_session",
        "different_error",
        "expired",
    ] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        let reply = start(&mut host);
        host.state.composer.set_text("DRAFT_UNCHANGED");
        let owner = host.session_id;
        let provider = opencode_core::ProviderError::Auth {
            message: "PRIVATE_AGAIN".to_owned(),
        };
        let failure = AgentEvent::Error {
            session_id: Some(if case == "other_session" {
                Uuid::new_v4()
            } else {
                owner
            }),
            message: if case == "different_error" {
                "first problem".into()
            } else {
                provider.to_string()
            },
            fatal: true,
        };
        if !matches!(case, "no_error" | "no_events") {
            host.handle_agent_event(failure.clone())
        }
        match case {
            "duplicate" => host.handle_agent_event(failure),
            "separated" => host
                .state
                .push_notice(NoticeKind::Warning, "Another notice"),
            "expired" => {
                host.state.transcript.clear();
                host.state.transcript_epoch += 1;
                assert!(!host.state.failure_matches(&provider.to_string()));
            }
            _ => {}
        }
        if !matches!(case, "no_finish" | "no_events") {
            host.handle_agent_event(AgentEvent::TurnFinished {
                session_id: owner,
                steps: 0,
                reason: TurnStopReason::Error,
            });
        }
        assert!(host.state.busy);
        reply.send(Err(AgentError::Provider(provider)));
        settle(&mut host).await;
        assert_eq!(count(&host.state, "PRIVATE_AGAIN"), 1, "{case}");
        assert_eq!(
            count(&host.state, "first problem"),
            usize::from(case == "different_error")
        );
        assert_eq!(count(&host.state, "Turn ended with an error"), 0, "{case}");
        assert_eq!(host.state.composer.text(), "DRAFT_UNCHANGED");
        assert!(!host.state.busy && host.state.turn_finished_seen && host.state.failure.is_none());
        assert_eq!(host.state.last_stop, Some(TurnStopReason::Error));
        let lines = &host.state.transcript;
        let summaries = lines
            .iter()
            .filter(|row| matches!(row, TranscriptEntry::TurnSummary(_)))
            .count();
        assert_eq!(summaries, usize::from(case != "expired"), "{case}");
        if case != "expired" {
            let Some(TranscriptEntry::TurnSummary(summary)) = lines.last() else {
                panic!("missing terminal summary for {case}")
            };
            let line = summary.line(120, false, true);
            assert!(
                line.contains("Error") && !line.contains("PRIVATE_AGAIN"),
                "{case} {line}"
            );
            assert_eq!(
                line.contains("0 steps"),
                !matches!(case, "no_finish" | "no_events"),
                "{case} {line}"
            );
        }
        let len = lines.len();
        host.handle_background(Background::Turn {
            job_id: host.job_seq,
            result: Err(AgentError::Storage("STALE".into())),
        })
        .await;
        assert_eq!(host.state.transcript.len(), len);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn two_identical_failures_on_separate_jobs_and_unsolicited_cancellation_keep_their_own_summary(
) {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    for number in 1..=2 {
        let reply = start(&mut host);
        let error = AgentError::Storage("same failure".into());
        host.handle_agent_event(AgentEvent::Error {
            session_id: Some(host.session_id),
            message: error.to_string(),
            fatal: true,
        });
        reply.send(Err(error));
        settle(&mut host).await;
        assert_eq!(count(&host.state, "same failure"), number);
    }
    for requested in [false, true] {
        let reply = start(&mut host);
        host.state.cancelling = requested;
        host.handle_agent_event(AgentEvent::TurnFinished {
            session_id: host.session_id,
            steps: 0,
            reason: TurnStopReason::Cancelled,
        });
        reply.send(Ok(TurnOutcome {
            session_id: host.session_id,
            steps: 0,
            reason: TurnStopReason::Cancelled,
            final_message_id: None,
            final_text: None,
        }));
        settle(&mut host).await;
        assert_eq!(host.state.last_stop, Some(TurnStopReason::Cancelled));
        assert_eq!(count(&host.state, "Turn interrupted"), 1);
        assert_eq!(count(&host.state, "Turn cancelled"), usize::from(requested));
        assert!(
            matches!(host.state.transcript.last(),Some(TranscriptEntry::TurnSummary(summary)) if summary.line(120,false,true).contains("Cancelled") && !summary.line(120,false,false).contains("Cancelled") && summary.line(120,false,false).contains("0 steps"))
        );
    }
    assert_eq!(
        host.state
            .transcript
            .iter()
            .filter(|row| matches!(row, TranscriptEntry::TurnSummary(_)))
            .count(),
        4
    );
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn dropped_turn_task_does_not_strand_the_input_or_reuse_an_earlier_notice() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let reply = start(&mut host);
    host.state.push_notice(NoticeKind::Error, "Previous error");
    drop(reply);
    settle(&mut host).await;
    assert!(!host.state.busy && host.active_job.is_none());
    assert_eq!(count(&host.state, "stopped before its result arrived"), 1);
    assert_eq!(count(&host.state, "Previous error"), 1);
    assert!(matches!(
        host.state.transcript.last(),
        Some(TranscriptEntry::TurnSummary(_))
    ));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
