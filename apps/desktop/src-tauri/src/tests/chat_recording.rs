//! Saved clips use the original part ordinal, never a disk path or a new turn.
use super::*;
use crate::{app::chat_recording::UNAVAILABLE, dto::MessageDto};
use opencode_core::encode_base64;
use opencode_storage::repository::SqliteRepository;

fn selection(workspace: &str, created: i64, item: &Message, ordinal: usize) -> Value {
    let preview = serde_json::to_value(MessageDto::history(item)).unwrap();
    let part = &preview["parts"][ordinal];
    assert!(part.get("data").is_none());
    assert_eq!(part["type"], "recording");
    json!({
        "target": {
            "workspace":workspace, "session_id":item.session_id, "session_created_at":created,
            "message_id":item.id, "message_created_at":item.created_at
        },
        "ordinal":ordinal, "sha256":part["sha256"], "name":part["name"], "mediaType":part["media_type"]
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_exact_visible_main_chat_recording_is_loaded_on_demand() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let runtime = AppRuntime::start(
        fixture.options(),
        Arc::new(TauriEventSink::new(app.handle().clone())),
    )
    .await;
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let session = runtime.new_session().await.unwrap().session;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let workspace = workspace_key(&fixture.workspace);
    let video = b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm\x18\x53\x80\x67\xff\x16\x54\xae\x6b\x85\xae\x83\x83\x81\x01\x1f\x43\xb6\x75\x81\x00";
    let item = Message::new(
        session.id,
        Role::User,
        vec![
            MessagePart::text("Private prompt"),
            recordings::part(),
            MessagePart::image("image/png", TEST_PNG_BASE64, Some("example.png".into())),
            MessagePart::recording("video/webm", encode_base64(video), None),
        ],
        100,
    );
    db.append_message(&item).unwrap();
    let before = db.load_messages(session.id).unwrap();
    let read = |args: Value| invoke_ipc(&main, "read_chat_recording", args);
    let clip = selection(&workspace, session.created_at, &item, 3);
    let expected = json!({
        "media_type":"video/webm", "name":"video.webm", "size":video.len(), "data":encode_base64(video)
    });
    assert_eq!(read(clip.clone()).unwrap(), expected);
    let audio = selection(&workspace, session.created_at, &item, 1);
    let sound = read(audio.clone()).unwrap();
    assert_eq!(sound["name"], "recorded-chime.wav");
    assert_eq!(sound["media_type"], "audio/wav");
    assert_eq!(sound["size"], 46);
    assert_eq!(
        sound["data"],
        serde_json::to_value(recordings::part()).unwrap()["data"]
    );
    assert_eq!(db.load_messages(session.id).unwrap(), before);
    for (field, changed) in [
        ("workspace", json!("other")),
        ("session_id", json!(Uuid::new_v4())),
        ("session_created_at", json!(session.created_at + 1)),
        ("message_id", json!(Uuid::new_v4())),
        ("message_created_at", json!(101)),
    ] {
        let mut args = clip.clone();
        args["target"][field] = changed;
        assert_eq!(read(args).unwrap_err(), UNAVAILABLE);
    }
    for (field, changed) in [
        ("ordinal", json!(0)),
        ("ordinal", json!(1)),
        ("ordinal", json!(2)),
        ("ordinal", json!(4)),
        ("sha256", audio["sha256"].clone()),
        ("sha256", json!("A".repeat(64))),
        ("name", json!("../video.webm")),
        ("name", json!("different.webm")),
        ("mediaType", json!("audio/webm")),
        ("mediaType", json!("video/private")),
    ] {
        let mut args = clip.clone();
        args[field] = changed;
        assert_eq!(read(args).unwrap_err(), UNAVAILABLE);
    }
    let mut path = clip.clone();
    path["target"]["path"] = json!("video.webm");
    assert!(read(path).is_err());
    let reloading = runtime.clone();
    runtime
        .after_review_read(move || reloading.disconnect_reviews(false))
        .await;
    assert_eq!(read(clip.clone()).unwrap_err(), UNAVAILABLE);
    assert_eq!(read(clip.clone()).unwrap(), expected);
    let navigating = main.clone();
    let local = main.url().unwrap();
    runtime
        .after_review_read(move || navigating.navigate(local.join("/other").unwrap()).unwrap())
        .await;
    assert_eq!(read(clip.clone()).unwrap_err(), UNAVAILABLE);
    assert_eq!(read(clip.clone()).unwrap_err(), UNAVAILABLE);
    main.navigate(main.url().unwrap().join("/index.html").unwrap())
        .unwrap();
    assert_eq!(read(clip.clone()).unwrap(), expected);
    let external = db.clone();
    runtime
        .after_review_read(move || external.set_session_archived(session.id, true).unwrap())
        .await;
    assert_eq!(read(clip.clone()).unwrap_err(), UNAVAILABLE);
    db.set_session_archived(session.id, false).unwrap();
    assert_eq!(read(clip.clone()).unwrap(), expected);
    db.set_session_archived(session.id, true).unwrap();
    assert_eq!(read(clip.clone()).unwrap_err(), UNAVAILABLE);
    db.set_session_archived(session.id, false).unwrap();
    runtime.new_session().await.unwrap();
    assert_eq!(read(clip).unwrap_err(), UNAVAILABLE);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
}

#[tokio::test]
async fn playback_rejects_replaced_scrubbed_and_malformed_clips_without_returning_the_prompt() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.unwrap().session;
    let database = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let workspace = workspace_key(&fixture.workspace);
    let mut item = Message::new(session.id, Role::User, vec![recordings::part()], 42);
    database.append_message(&item).unwrap();
    let args = selection(&workspace, session.created_at, &item, 0);
    let read = |args: Value| {
        runtime.read_chat_recording(
            serde_json::from_value(args["target"].clone()).unwrap(),
            0,
            args["sha256"].as_str().unwrap().to_owned(),
            args["mediaType"].as_str().unwrap().to_owned(),
            args["name"].as_str().unwrap().to_owned(),
        )
    };
    assert!(read(args.clone()).await.is_ok());
    let MessagePart::Recording { data, name, .. } = recordings::part() else {
        panic!()
    };
    let mut bytes = opencode_core::image::decode_base64(&data).unwrap();
    bytes[45] = 1;
    item.parts[0] = MessagePart::recording("audio/wav", encode_base64(&bytes), name.clone());
    database.save_message(&item).unwrap();
    assert_eq!(read(args).await.err().as_deref(), Some(UNAVAILABLE));
    for part in [
        MessagePart::recording(
            "audio/wav",
            &data,
            Some("/private/recorded-chime.wav".into()),
        ),
        MessagePart::recording("audio/wav", &data, Some("desktop-test-key.wav".into())),
        MessagePart::recording("audio/wav", "AQIDBA==", name),
    ] {
        item.parts[0] = part;
        database.save_message(&item).unwrap();
        let forged = selection(&workspace, session.created_at, &item, 0);
        assert_eq!(read(forged).await.err().as_deref(), Some(UNAVAILABLE));
    }
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
}

#[tokio::test]
async fn recording_playback_leaves_a_running_turn_untouched() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("slow"),
        Duration::from_secs(3),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.unwrap().session;
    let database = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let item = Message::new(session.id, Role::User, vec![recordings::part()], 42);
    database.append_message(&item).unwrap();
    let args = selection(
        &workspace_key(&fixture.workspace),
        session.created_at,
        &item,
        0,
    );
    runtime.send_prompt("next").await.unwrap();
    let playback = runtime
        .read_chat_recording(
            serde_json::from_value(args["target"].clone()).unwrap(),
            0,
            args["sha256"].as_str().unwrap().to_owned(),
            args["mediaType"].as_str().unwrap().to_owned(),
            args["name"].as_str().unwrap().to_owned(),
        )
        .await;
    assert_eq!(playback.err().as_deref(), Some(UNAVAILABLE));
    assert!(runtime.cancel_turn().await.unwrap());
    runtime.shutdown().await;
}
