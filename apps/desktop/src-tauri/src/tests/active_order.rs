use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn working_order_tracks_each_live_turn_across_navigation_completion_and_restart() {
    let (one, first) = ScriptedTurn::gated(text_turn("first"));
    let (two, middle) = ScriptedTurn::gated(text_turn("middle"));
    let (three, last) = ScriptedTurn::gated(text_turn("last"));
    let (four, again) = ScriptedTurn::gated(text_turn("again"));
    let provider = MockProvider::start(vec![one, two, three, four]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let mut ids = [Uuid::nil(); 3];
    for id in &mut ids {
        *id = runtime.new_session().await.expect("new session").session.id;
    }
    // Deliberately oppose UUID sort order even where clock ticks collide.
    ids.sort_unstable_by(|a, b| b.cmp(a));
    let names = ids.map(|id| id.to_string());
    runtime.load_session(&names[2]).await.expect("show last");
    for (i, name) in names.iter().enumerate() {
        runtime
            .send_prompt_to_session(name, "start this turn")
            .await
            .expect("send");
        wait_for_turn_requests(&provider, i + 1, EVENT_TIMEOUT).await;
    }
    let state = runtime.bootstrap().await.expect("first snapshot");
    assert_eq!(state.running_session_ids, names);
    assert_eq!(state.running_session_id, Some(ids[2]));
    runtime.load_session(&names[0]).await.expect("show first");
    let state = runtime.bootstrap().await.expect("switched snapshot");
    assert_eq!(state.running_session_ids, names);
    assert_eq!(state.running_session_id, Some(ids[0]));

    middle.send(()).expect("complete middle");
    wait_for_turn_finished(&sink, ids[1], EVENT_TIMEOUT).await;
    let deadline = Instant::now() + EVENT_TIMEOUT;
    loop {
        let active = runtime
            .bootstrap()
            .await
            .expect("after middle")
            .running_session_ids;
        if !active.contains(&names[1]) {
            assert_eq!(active, [names[0].as_str(), names[2].as_str()]);
            break;
        }
        assert!(Instant::now() < deadline, "middle turn stayed busy");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    runtime
        .send_prompt_to_session(&names[1], "restart second")
        .await
        .expect("restart");
    wait_for_turn_requests(&provider, 4, EVENT_TIMEOUT).await;
    assert_eq!(
        runtime
            .bootstrap()
            .await
            .expect("restart snapshot")
            .running_session_ids,
        [names[0].as_str(), names[2].as_str(), names[1].as_str()]
    );
    first.send(()).expect("finish first");
    last.send(()).expect("finish last");
    again.send(()).expect("finish restarted");
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    runtime.shutdown().await;
    provider.shutdown().await;
}
