//! Synthetic input and loopback-only recording flow. No codecs or device access.
use super::*;
use crate::attachments::{
    context::validate_prompt, recording, validate_attachments_owned, AttachmentInput,
    ERR_ATTACHMENTS_TOO_LARGE, ERR_TOO_MANY_ATTACHMENTS,
};
use crate::dto::{MessageDto, SessionDto, SessionExport};
use crate::session_import::parse_session_import;
use opencode_core::{
    agent::UserAttachment,
    encode_base64,
    recording::{MAX_ENCODED_RECORDING_LEN, MAX_RECORDING_BYTES},
};
use opencode_storage::repository::SqliteRepository;
use sha2::{Digest, Sha256};

const WAVE: &[u8] = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0";
const WEBM: &[u8] = b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm\x18\x53\x80\x67\xff\x16\x54\xae\x6b\x85\xae\x83\x83\x81\x02\x1f\x43\xb6\x75\x81\x00";

fn clip() -> AttachmentInput {
    AttachmentInput {
        media_type: "audio/wav".into(),
        name: Some("recorded-chime.wav".into()),
        data: encode_base64(WAVE),
    }
}

pub(super) fn part() -> MessagePart {
    MessagePart::recording("audio/wav", encode_base64(WAVE), clip().name)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_recording_commands_verify_containers_and_only_picker_returns_data() {
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let file = root.join("Example.WaV");
    std::fs::write(&file, WAVE).unwrap();
    let read = |path: &Path| invoke_ipc(&main, "read_recording_attachment", json!({"path":path}));
    let inspect = |name: &str, bytes: &[u8]| {
        invoke_ipc(
            &main,
            "inspect_recording_attachment",
            json!({"name":name,"data":encode_base64(bytes)}),
        )
    };
    assert_eq!(
        read(&file).unwrap(),
        json!({
            "media_type":"audio/wav","name":"Example.WaV","size":WAVE.len(),"data":encode_base64(WAVE)
        })
    );
    assert_eq!(
        inspect("Example.WaV", WAVE).unwrap(),
        json!({
            "media_type":"audio/wav","name":"Example.WaV","size":WAVE.len()
        })
    );
    // No path lookup on drops, even if a forged name resembles a local file.
    assert_eq!(
        inspect("C:\\elsewhere\\voice.WeBM", WEBM).unwrap(),
        json!({
            "media_type":"audio/webm","name":"voice.WeBM","size":WEBM.len()
        })
    );
    let mut video = WEBM.to_vec();
    video[26] = 1;
    assert_eq!(
        inspect("film.webm", &video).unwrap(),
        json!({
            "media_type":"video/webm","name":"film.webm","size":video.len()
        })
    );
    assert_eq!(
        inspect("film.weba", &video).unwrap_err(),
        recording::INVALID
    );
    assert_eq!(inspect("film.mp4", WAVE).unwrap_err(), recording::INVALID);
    assert_eq!(inspect("file.txt", WAVE).unwrap_err(), recording::INVALID);
    assert_eq!(
        inspect("https://invalid.example/site/secret.wav", WAVE).unwrap()["name"],
        "audio.wav"
    );
    std::fs::write(&file, b"private malformed data").unwrap();
    assert_eq!(read(&file).unwrap_err(), recording::INVALID);
    for label in ["settings", "chat-other"] {
        let other = WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap();
        for (command, args) in [
            ("read_recording_attachment", json!({"path":file})),
            (
                "inspect_recording_attachment",
                json!({"name":"sample.wav","data":encode_base64(WAVE)}),
            ),
        ] {
            assert_eq!(
                invoke_ipc(&other, command, args).unwrap_err(),
                "This command is unavailable from this window."
            );
        }
    }
}

// PathBuf::push rebuilds a verbatim Windows path from its components.
// Preserve dot segments and trailing separators across the picker boundary.
fn raw_child(dir: &Path, name: &str) -> PathBuf {
    let mut path = dir.as_os_str().to_owned();
    path.push(std::path::MAIN_SEPARATOR_STR);
    path.push(name);
    let chosen = PathBuf::from(path);
    assert!(chosen.to_str().unwrap().ends_with(name));
    chosen
}

fn raw_segment(dir: &Path, segment: &str, name: &str) -> PathBuf {
    raw_child(&raw_child(dir, segment), name)
}

#[test]
fn picker_refuses_non_files_traversal_oversize_and_symlinks() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let file = root.join("example.wav");
    let dir = root.join("folder.wav");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(&file, WAVE).unwrap();
    let read = |path: &Path| recording::read(path.to_str().unwrap()).err();
    assert_eq!(read(&file), None);
    let traversal = raw_segment(&dir, "..", "example.wav");
    assert!(traversal
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir)));
    for path in [
        PathBuf::from("example.wav"),
        dir.clone(),
        traversal,
        raw_segment(&root, ".", "example.wav"),
        root.join("absent.wav"),
        file.join("suffix.wav"),
    ] {
        assert_eq!(
            read(&path).as_deref(),
            Some("Could not read that recording."),
            "{path:?}"
        );
    }
    #[cfg(unix)]
    {
        let alias = root.join("alias.wav");
        std::os::unix::fs::symlink(&file, &alias).unwrap();
        assert!(read(&alias).is_some());
        let link = root.join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert!(read(&link.join("example.wav")).is_some());
    }
    #[cfg(windows)]
    {
        assert!(recording::read(r"\\invalid.example\no\clip.wav").is_err());
        assert!(recording::read(r"\\.\C:\file.wav").is_err());
        assert!(read(&root.join("example.wav:stream.wav")).is_some());
    }
    std::fs::File::create(&file)
        .unwrap()
        .set_len(MAX_RECORDING_BYTES as u64 + 1)
        .unwrap();
    assert_eq!(read(&file).as_deref(), Some(recording::TOO_LARGE));
}

#[test]
fn canonical_recordings_preserve_attachment_order_names_and_shared_count_limits() {
    let input = AttachmentInput {
        media_type: " AuDio/Wav  ".into(),
        name: Some("private/unsafe\u{202e}.wav".into()),
        ..clip()
    };
    let pdf = AttachmentInput {
        media_type: "application/pdf".into(),
        name: None,
        data: encode_base64(b"%PDF-1.4\n%%EOF\n"),
    };
    let image = AttachmentInput {
        media_type: "image/png".into(),
        name: None,
        data: TEST_PNG_BASE64.into(),
    };
    let attachments = validate_attachments_owned(vec![image, input, pdf.clone()]).unwrap();
    let [UserAttachment::Image(_), UserAttachment::Recording(recording), UserAttachment::Document(_)] =
        attachments.as_slice()
    else {
        panic!("wrong media order")
    };
    assert_eq!(recording.name.as_deref(), Some("unsafe.wav"));
    assert_eq!(recording.media_type, "audio/wav");
    assert_eq!(recording.data, encode_base64(WAVE));
    assert!(validate_attachments_owned(vec![clip(); 4]).is_ok());
    assert_eq!(
        validate_attachments_owned(vec![clip(); 5]).unwrap_err(),
        recording::TOO_MANY
    );
    let mut nine = vec![clip(); 4];
    nine.extend(vec![pdf; 5]);
    assert_eq!(
        validate_attachments_owned(nine).unwrap_err(),
        ERR_TOO_MANY_ATTACHMENTS
    );
    assert!(validate_prompt(None, vec![clip()]).is_err());
    let unpadded = encode_base64(WAVE).trim_end_matches('=').to_string();
    for data in [
        String::new(),
        "UklGRh==".into(),
        format!("{unpadded}B="),
        unpadded,
        format!("data:audio/wav;base64,{}", encode_base64(WAVE)),
        format!("{} ", encode_base64(WAVE)),
    ] {
        assert!(recording::inspect("sample.wav", &data).is_err());
        let invalid = AttachmentInput { data, ..clip() };
        assert!(validate_attachments_owned(vec![invalid]).is_err());
    }
    let wrong = AttachmentInput {
        media_type: "video/webm".into(),
        ..clip()
    };
    assert_eq!(
        validate_attachments_owned(vec![wrong]).unwrap_err(),
        recording::INVALID
    );
    let too_long = "A".repeat(MAX_ENCODED_RECORDING_LEN + 1);
    assert_eq!(
        recording::inspect("track.wav", &too_long).err().as_deref(),
        Some(recording::TOO_LARGE)
    );
    assert_eq!(
        validate_attachments_owned(vec![AttachmentInput {
            data: too_long,
            ..clip()
        }])
        .unwrap_err(),
        recording::TOO_LARGE
    );
}

#[test]
fn recordings_share_twenty_mib_budget_with_pdfs_and_local_context() {
    let mut sound = WAVE.to_vec();
    let size = 4 * 1024 * 1024;
    sound.resize(size, 0);
    sound[4..8].copy_from_slice(&u32::try_from(size - 8).unwrap().to_le_bytes());
    sound[40..44].copy_from_slice(&u32::try_from(size - 44).unwrap().to_le_bytes());
    let mut document = b"%PDF-1.4\n".to_vec();
    document.resize(16 * 1024 * 1024, b' ');
    let media = || {
        vec![
            AttachmentInput {
                data: encode_base64(&sound),
                ..clip()
            },
            AttachmentInput {
                media_type: "application/pdf".into(),
                data: encode_base64(&document),
                name: None,
            },
        ]
    };
    assert!(validate_prompt(Some("compare"), media()).is_ok());
    let mut with_context = media();
    with_context.push(AttachmentInput {
        media_type: opencode_tui::local_context::FILE_TYPE.into(),
        name: Some("notes.txt".into()),
        data: "a".into(),
    });
    assert_eq!(
        validate_prompt(Some("compare"), with_context).unwrap_err(),
        ERR_ATTACHMENTS_TOO_LARGE
    );
    let mut with_another = media();
    with_another.reverse();
    with_another.push(clip());
    assert_eq!(
        validate_attachments_owned(with_another).unwrap_err(),
        ERR_ATTACHMENTS_TOO_LARGE
    );
}

#[test]
fn projected_history_cannot_be_reused_as_a_lossy_transfer_or_reimported() {
    use opencode_storage::repository::NewSession;
    let repository = SqliteRepository::open_in_memory().unwrap();
    let row = repository
        .create_session(&NewSession::new("here", "test"))
        .unwrap();
    let item = Message::new(
        row.id,
        Role::User,
        vec![MessagePart::text("hello"), part()],
        123,
    );
    let export = |message| SessionExport {
        session: SessionDto::from(&row),
        workspace_path: "here".into(),
        messages: vec![message],
    };
    let full = export(MessageDto::from(&item));
    let encoded = serde_json::to_string(&full).unwrap();
    assert_eq!(
        serde_json::from_str::<SessionExport>(&encoded).unwrap(),
        full
    );
    assert_eq!(
        parse_session_import(&encoded).unwrap().messages[0].parts,
        item.parts
    );
    let history = MessageDto::history(&item);
    assert!(!format!("{history:?}").contains(&clip().data));
    assert!(serde_json::to_string(&export(history.clone())).is_err());
    let preview = json!(history);
    assert_eq!(preview["id"], item.id.to_string());
    assert_eq!(preview["parts"][0], json!({"type":"text","text":"hello"}));
    assert_eq!(
        preview["parts"][1],
        json!({
            "type":"recording","media_type":"audio/wav","name":"recorded-chime.wav","size":WAVE.len(),
            "sha256":format!("{:x}",Sha256::digest(clip().data.as_bytes())),
        })
    );
    let mut incomplete = json!(full);
    incomplete["messages"][0] = preview;
    assert!(parse_session_import(&incomplete.to_string()).is_err());

    for (key, value) in [
        ("type", json!("image")),
        ("type", json!("document")),
        ("type", json!(clip().data)),
        ("media_type", json!("application/pdf")),
        ("media_type", json!("video/mp4")),
        ("data", json!("sensitive-invalid-data")),
        ("name", json!([clip().data])),
    ] {
        let mut invalid = json!(full);
        invalid["messages"][0]["parts"][1][key] = value;
        let problem = parse_session_import(&invalid.to_string()).unwrap_err();
        assert!(!problem.contains(&clip().data) && !problem.contains("sensitive-invalid-data"));
    }
    let mut wrong_role = json!(full);
    wrong_role["messages"][0]["role"] = json!("assistant");
    assert!(parse_session_import(&wrong_role.to_string()).is_err());
    let mut excess = json!(full);
    excess["messages"][0]["parts"] = json!(vec![part(); 5]);
    assert!(parse_session_import(&excess.to_string()).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recording_model_preflight_rejects_unsupported_routes_before_session_or_wire() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    runtime.begin_new_thread().await.unwrap();
    let error = runtime
        .send_prompt_with_attachments("listen", vec![clip()])
        .await
        .unwrap_err();
    assert!(error.contains("audio"), "{error}");
    assert!(!error.contains("recorded-chime") && !error.contains(&clip().data));
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    assert!(db.list_sessions().unwrap().is_empty());
    let row = runtime.new_session().await.unwrap().session;
    let bad = AttachmentInput {
        media_type: "audio/flac".into(),
        ..clip()
    };
    assert!(runtime
        .send_prompt_with_attachments("listen", vec![bad])
        .await
        .is_err());
    assert!(runtime
        .send_prompt_with_attachments("listen", vec![clip()])
        .await
        .is_err());
    assert!(db.load_messages(row.id).unwrap().is_empty());
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recording_session_history_fork_search_and_explicit_restore_hold_separate_authority() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let item = Message::new(
        row.id,
        Role::User,
        vec![MessagePart::text("review"), part()],
        100,
    );
    db.append_message(&item).unwrap();
    let workspace = workspace_key(&fixture.workspace);
    let detail = runtime.load_session(&row.id.to_string()).await.unwrap();
    assert_eq!(detail.messages.len(), 1);
    assert!(!serde_json::to_string(&detail)
        .unwrap()
        .contains(&clip().data));
    let visible = runtime.bootstrap().await.unwrap();
    let snapshot = json!(visible);
    assert_eq!(
        snapshot["messages"][0]["parts"][1]["name"],
        "recorded-chime.wav"
    );
    assert!(snapshot["messages"][0]["parts"][1].get("data").is_none());
    assert!(!snapshot.to_string().contains(&clip().data));
    let search = runtime
        .search_sessions("recorded-chime", None)
        .await
        .unwrap();
    assert_eq!(search.len(), 1);
    assert!(!json!(search).to_string().contains(&clip().data));
    assert!(runtime
        .search_sessions(&clip().data[..18], None)
        .await
        .unwrap()
        .is_empty());

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let target = json!({
        "workspace":workspace,"session_id":row.id,"session_created_at":row.created_at,
        "message_id":item.id,"message_created_at":item.created_at
    });
    let read = |target: &Value| invoke_ipc(&main, "read_user_draft", json!({"target":target}));
    assert_eq!(read(&target).unwrap(), json!(item));
    let mut stale = target.clone();
    stale["session_created_at"] = json!(row.created_at + 1);
    assert!(read(&stale).is_err());
    assert_eq!(
        runtime.export_session_json(None).await.unwrap_err(),
        "Save the session as JSON to include recordings."
    );
    let summary = runtime
        .export_sanitized_session_json(&row.id.to_string())
        .await
        .unwrap();
    assert!(summary.contains("recording"));
    for private in [
        &clip().data[..],
        "recorded-chime",
        "audio/wav",
        "sha256",
        &row.id.to_string(),
    ] {
        assert!(!summary.contains(private));
    }
    let fork = runtime.fork_session(None).await.unwrap();
    let fork_id = fork.session.as_ref().unwrap().id;
    assert_ne!(fork_id, row.id);
    assert_eq!(db.load_messages(fork_id).unwrap()[0].parts, item.parts);
    assert!(!json!(fork).to_string().contains(&clip().data));
    assert!(read(&target).is_err());
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorded_save_requires_exact_owner_content_and_destination_even_for_inactive_rows() {
    use crate::app::recording_export::save;
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let item = Message::new(row.id, Role::User, vec![part()], 100);
    db.append_message(&item).unwrap();
    let active = runtime.new_session().await.unwrap().session;
    let workspace = workspace_key(&fixture.workspace);
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let output = root.join("recorded.json");
    let choose = |file: &Path| {
        let file = file.to_owned();
        move || Ok(Some(file))
    };
    assert_ne!(active.id, row.id);
    assert!(runtime.export_session_json(None).await.is_ok());
    let bad = |id: Uuid, project: &str, created_at: i64| {
        save(&runtime, id, project.to_owned(), created_at, || {
            panic!("invalid export opened a dialog")
        })
    };
    for (id, key, created) in [
        (row.id, "other", row.created_at),
        (row.id, workspace.as_str(), row.created_at + 1),
        (active.id, workspace.as_str(), active.created_at),
    ] {
        assert!(bad(id, key, created).await.is_err());
    }
    assert_eq!(
        save(&runtime, row.id, workspace.clone(), row.created_at, || Ok(
            None
        ))
        .await
        .unwrap(),
        None
    );
    assert_eq!(
        save(
            &runtime,
            row.id,
            workspace.clone(),
            row.created_at,
            choose(&output)
        )
        .await
        .unwrap(),
        Some(output.to_string_lossy().into_owned())
    );
    let text = std::fs::read_to_string(&output).unwrap();
    let exported: SessionExport = serde_json::from_str(&text).unwrap();
    assert_eq!(exported.messages, vec![MessageDto::from(&item)]);
    assert_eq!(
        parse_session_import(&text).unwrap().messages[0].parts,
        item.parts
    );
    assert_eq!(
        runtime.bootstrap().await.unwrap().session.unwrap().id,
        active.id
    );
    assert!(save(
        &runtime,
        row.id,
        workspace.clone(),
        row.created_at,
        choose(&output)
    )
    .await
    .is_err());
    assert_eq!(std::fs::read_to_string(&output).unwrap(), text);
    let stale = root.join("stale.json");
    let changed_window = runtime.clone();
    let selected = stale.clone();
    assert!(save(
        &runtime,
        row.id,
        workspace.clone(),
        row.created_at,
        move || {
            changed_window.disconnect_reviews(false);
            Ok(Some(selected))
        }
    )
    .await
    .is_err());
    assert!(!stale.exists());
    let stale_copy = stale.clone();
    let mut changed = item.clone();
    let mut wave = WAVE.to_vec();
    wave[45] = 1;
    changed.parts[0] = MessagePart::recording("audio/wav", encode_base64(&wave), clip().name);
    let race = db.clone();
    let result = save(
        &runtime,
        row.id,
        workspace.clone(),
        row.created_at,
        move || {
            race.save_message(&changed).unwrap();
            Ok(Some(stale_copy))
        },
    )
    .await;
    assert!(result.is_err());
    assert!(!stale.exists());
    let stale_copy = stale.clone();
    let race = db.clone();
    assert!(save(
        &runtime,
        row.id,
        workspace.clone(),
        row.created_at,
        move || {
            race.save_message(&Message::text(row.id, Role::User, "replacement", 200))
                .unwrap();
            race.delete_session(row.id).unwrap();
            Ok(Some(stale_copy))
        }
    )
    .await
    .is_err());
    assert!(!stale.exists());
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 1);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorded_save_ipc_uses_main_window_and_flat_owner_and_rejects_invalid_sessions() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let workspace = workspace_key(&fixture.workspace);
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let item = Message::new(
        row.id,
        Role::User,
        vec![MessagePart::recording(
            "audio/wav",
            "private-invalid",
            Some("bad.wav".into()),
        )],
        100,
    );
    db.append_message(&item).unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let settings = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let args = json!({"sessionId":row.id,"workspace":workspace,"createdAt":row.created_at});
    assert_eq!(
        invoke_ipc(&settings, "save_recorded_session_json", args.clone()).unwrap_err(),
        "This command is unavailable from this window."
    );
    assert_eq!(
        invoke_ipc(&main, "save_recorded_session_json", args).unwrap_err(),
        "This conversation cannot be saved as a restorable JSON file."
    );
    assert_eq!(
        invoke_ipc(&main, "export_session_json", json!({"sessionId":row.id})).unwrap_err(),
        "Save the session as JSON to include recordings."
    );
    let target = json!({
        "workspace":workspace,"session_id":row.id,"session_created_at":row.created_at,
        "message_id":item.id,"message_created_at":100
    });
    let read = || invoke_ipc(&main, "read_user_draft", json!({"target":target}));
    assert!(read().is_err());
    let too_many = Message {
        parts: vec![part(); 5],
        ..item.clone()
    };
    db.save_message(&too_many).unwrap();
    assert!(db
        .read_user_request(&workspace, row.id, row.created_at, item.id, item.created_at)
        .unwrap()
        .is_none());
    assert!(read().is_err());
    for name in ["[audio: chime.wav]", "[video: film.webm]", "[recording]"] {
        let mut changed = item.clone();
        changed.parts = vec![MessagePart::text(name)];
        db.save_message(&changed).unwrap();
        assert!(read().is_err());
    }
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[cfg(windows)]
#[test]
fn local_recordings_accept_both_drive_prefixes_and_hold_directory_handles() {
    use crate::export_file::write_recorded_session;
    use opencode_storage::guarded_file::pin_local_parent;
    let temp = TempDir::new().unwrap();
    let selected = temp.path().join("Selected Folder");
    std::fs::create_dir(&selected).unwrap();
    let verbatim = selected.canonicalize().unwrap();
    let ordinary = opencode_tui::runtime::canonicalize_workspace(&selected).unwrap();
    assert_ne!(verbatim, ordinary);
    std::fs::write(ordinary.join("voice.wav"), WAVE).unwrap();
    for (dir, file) in [(&verbatim, "first.JSON"), (&ordinary, "second.json")] {
        let input = dir.join("voice.wav");
        assert!(recording::read(input.to_str().unwrap()).is_ok());
        let output = dir.join(file);
        assert_eq!(
            write_recorded_session(&output, b"{}").unwrap(),
            output.to_string_lossy()
        );
        assert!(write_recorded_session(&output, b"replaced").is_err());
        assert_eq!(std::fs::read(&output).unwrap(), b"{}");
        for invalid in ["NUL.json", "COM1.json", "x:other.json", "x .json:stream"] {
            assert!(recording::checked_parent(&dir.join(invalid)).is_err());
            assert!(write_recorded_session(&dir.join(invalid), b"{}").is_err());
        }
        let (root, relative) = recording::checked_parent(&output).unwrap();
        let pins = pin_local_parent(&root, relative).unwrap();
        assert!(pins.len() > 1);
        assert!(pin_local_parent(&root, Path::new(r"..\escape.json")).is_none());
        assert!(pin_local_parent(&root, &output).is_none());
        assert!(pin_local_parent(dir, Path::new("x.json")).is_none());
        assert!(pin_local_parent(&root, Path::new("x:stream.json")).is_none());
        assert!(std::fs::rename(dir, temp.path().join("moved")).is_err());
        drop(pins);
    }
    std::fs::rename(&ordinary, temp.path().join("moved")).unwrap();
}

#[test]
fn recorded_session_files_refuse_aliases_links_non_json_and_overwrite() {
    use crate::export_file::write_recorded_session;
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let bytes = b"{}";
    let reject_names = |dir: &Path| {
        for name in [
            "unsafe.txt",
            "blocked.json:stream.json",
            "trailing. ",
            "unsafe.json/",
            "without-extension/",
            "unsafe.json\\",
            "without-extension\\",
            "x\n.json",
        ] {
            assert!(
                write_recorded_session(&raw_child(dir, name), bytes).is_err(),
                "{name}"
            );
        }
        assert!(
            std::fs::read_dir(dir).unwrap().next().is_none(),
            "a refused export created a file"
        );
    };
    reject_names(&root);
    #[cfg(windows)]
    reject_names(&opencode_tui::runtime::canonicalize_workspace(&root).unwrap());
    assert!(write_recorded_session(Path::new("relative.json"), bytes).is_err());
    assert!(write_recorded_session(&root.join("missing").join("new.json"), bytes).is_err());
    for alias in [
        raw_segment(&root, ".", "chosen"),
        raw_segment(&root, ".", "chosen.json"),
    ] {
        assert!(write_recorded_session(&alias, bytes).is_err(), "{alias:?}");
    }
    let chosen = root.join("chosen");
    let expected = chosen.with_extension("json");
    assert_eq!(
        write_recorded_session(&chosen, bytes).unwrap(),
        expected.to_string_lossy()
    );
    assert!(write_recorded_session(&expected, b"overwrite").is_err());
    #[cfg(unix)]
    {
        let alias = root.join("alias.json");
        std::os::unix::fs::symlink(&expected, &alias).unwrap();
        assert!(write_recorded_session(&alias, bytes).is_err());
        let link = root.join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert!(write_recorded_session(&link.join("not-here.json"), bytes).is_err());
        assert!(!root.join("not-here.json").exists());
    }
    assert_eq!(std::fs::read(expected).unwrap(), bytes);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_recording_import_needs_explicit_review_of_exact_bytes_and_hides_names() {
    use crate::session_import::Target;
    use tauri_plugin_dialog::FilePath;
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let key = runtime.begin_new_thread().await.unwrap().workspace_path;
    let target = || Target {
        workspace_path: key.clone(),
        session_id: None,
    };
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let file = fixture.workspace.join("export.json");
    let text=json!({
        "info":{"id":"ses_demo","title":"private title"},
        "messages":[{"type":"user","id":"msg_demo","text":"","files":[
            {"name":"private/recorded-chime.wav","data":clip().data,"mime":"audio/wav","source":{"type":"inline"}},
            {"name":"private/other.wav","mime":"audio/wav","uri":"file:///hidden.wav"}
        ]}],
    }).to_string();
    std::fs::write(&file, &text).unwrap();
    let first = runtime
        .review_opencode_import_with(target(), |reply| reply(Some(FilePath::Path(file.clone()))))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        json!(first),
        json!({
            "ticket":first.ticket,"messages":1,"images":0,"documents":0,"recordings":1,
            "attachmentBytes":WAVE.len()
        })
    );
    std::fs::write(&file, format!("{text} ")).unwrap();
    assert!(runtime
        .confirm_opencode_import(target(), first.ticket)
        .await
        .is_err());
    assert!(db.list_sessions().unwrap().is_empty());
    let review = runtime
        .review_opencode_import_with(target(), |reply| reply(Some(FilePath::Path(file.clone()))))
        .await
        .unwrap()
        .unwrap();
    let result = runtime
        .confirm_opencode_import(target(), review.ticket)
        .await
        .unwrap();
    let id = result.session.as_ref().unwrap().id;
    assert_eq!(db.load_messages(id).unwrap()[0].parts, [part()]);
    let preview = json!(result);
    assert_eq!(
        preview["messages"][0]["parts"][0]["name"],
        "recorded-chime.wav"
    );
    assert!(!preview.to_string().contains(&clip().data));
    assert!(runtime
        .confirm_opencode_import(target(), review.ticket)
        .await
        .is_err());
    assert_eq!(db.list_sessions().unwrap().len(), 1);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_m4v_import_keeps_embedded_bytes_behind_exact_review() {
    use crate::{attachments::M4V_SAMPLE, session_import::Target};
    use tauri_plugin_dialog::FilePath;
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let workspace = runtime.begin_new_thread().await.unwrap().workspace_path;
    let target = || Target {
        workspace_path: workspace.clone(),
        session_id: None,
    };
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let file = fixture.workspace.join("export.json");
    let export = |data: String| {
        json!({
        "info":{"id":"ses_demo","title":"private title"},
        "messages":[{"type":"user","id":"msg_demo","text":"","files":[
            {"name":"private/Movie.M4V","data":data,"mime":"video/x-m4v","source":{"type":"inline"}},
            {"name":"private/missing.m4v","mime":"video/x-m4v","source":{"type":"uri","uri":"file:///never.m4v"}}
        ]}],
    }).to_string()
    };
    let review = || {
        runtime.review_opencode_import_with(target(), |reply| {
            reply(Some(FilePath::Path(file.clone())))
        })
    };
    std::fs::write(&file, export(encode_base64(WAVE))).unwrap();
    assert!(review().await.is_err());
    let data = encode_base64(M4V_SAMPLE);
    std::fs::write(&file, export(data.clone())).unwrap();
    let preview = review().await.unwrap().unwrap();
    assert_eq!(
        json!(preview),
        json!({
            "ticket":preview.ticket,"messages":1,"images":0,"documents":0,"recordings":1,
            "attachmentBytes":M4V_SAMPLE.len()
        })
    );
    let mut changed = M4V_SAMPLE.to_vec();
    *changed.last_mut().unwrap() = b'y';
    std::fs::write(&file, export(encode_base64(&changed))).unwrap();
    assert!(runtime
        .confirm_opencode_import(target(), preview.ticket)
        .await
        .is_err());
    assert!(db.list_sessions().unwrap().is_empty());
    std::fs::write(&file, export(data.clone())).unwrap();
    let selected = review().await.unwrap().unwrap();
    let result = runtime
        .confirm_opencode_import(target(), selected.ticket)
        .await
        .unwrap();
    let id = result.session.as_ref().unwrap().id;
    assert_eq!(
        db.load_messages(id).unwrap()[0].parts,
        [MessagePart::recording(
            "video/mp4",
            &data,
            Some("Movie.M4V".into())
        )]
    );
    assert_eq!(
        json!(result)["messages"][0]["parts"][0]["media_type"],
        "video/mp4"
    );
    assert!(!json!(result).to_string().contains(&data));
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timeline_previews_follow_public_ordinals_and_the_exact_live_owner() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let initial = runtime.new_session().await.unwrap().session;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();

    // A later append and rename on this owner are valid even though the live
    // runtime still holds the version from new_session.
    let mut second = WAVE.to_vec();
    *second.last_mut().unwrap() = 23;
    opencode_core::recording::validate_recording_bytes("audio/wav", &second).unwrap();
    let second = encode_base64(&second);
    let hidden = MessagePart::ProviderReplay(opencode_core::ProviderReplay {
        provider: "private-route".into(),
        data: json!({"id":"private-replay"}),
    });
    let prompt = Message::new(
        initial.id,
        Role::User,
        vec![
            MessagePart::text("Inspect the examples"),
            hidden.clone(),
            part(),
            MessagePart::document("application/pdf", "cGRm", Some("Example.pdf".into())),
            MessagePart::recording("audio/wav", &second, clip().name),
            MessagePart::image("image/png", "aW1hZ2U=", Some("Example.png".into())),
        ],
        2,
    );
    let replay_only = Message::new(initial.id, Role::Assistant, vec![hidden], 1);
    db.append_message(&replay_only).unwrap();
    db.append_message(&prompt).unwrap();
    let renamed = db.update_session_title(initial.id, "Newer title").unwrap();
    let snapshot = runtime.snapshot().await.unwrap();
    let displayed = snapshot.session.as_ref().unwrap();
    assert_eq!(displayed.title, renamed.title);
    assert_eq!(displayed.updated_at, renamed.updated_at);
    assert_eq!(snapshot.messages.len(), 2);
    assert_eq!(snapshot.messages[0].id, replay_only.id);
    assert!(snapshot.messages[0].parts.is_empty());
    assert_eq!(snapshot.messages[1], MessageDto::history(&prompt));
    let detail = runtime.load_session(&initial.id.to_string()).await.unwrap();
    assert_eq!(detail.messages, snapshot.messages);
    let visible = json!(snapshot.messages);
    let wire = visible.to_string();
    for secret in ["private-route", "private-replay", &clip().data, &second] {
        assert!(!wire.contains(secret));
    }
    let parts = &visible[1]["parts"];
    assert_eq!(parts[1]["name"], parts[3]["name"]);
    assert_eq!(
        parts[1]["sha256"],
        format!("{:x}", Sha256::digest(clip().data.as_bytes()))
    );
    assert_eq!(
        parts[3]["sha256"],
        format!("{:x}", Sha256::digest(second.as_bytes()))
    );
    assert_eq!(parts[2]["data"], "cGRm");
    assert_eq!(parts[4]["data"], "aW1hZ2U=");
    assert_eq!(db.load_messages(initial.id).unwrap(), [replay_only, prompt]);

    let elsewhere = TempDir::new().unwrap();
    db.move_session_to_workspace(initial.id, workspace_key(elsewhere.path()))
        .unwrap();
    let stale = runtime.snapshot().await.unwrap();
    assert_eq!(stale.session.as_ref().unwrap().id, initial.id);
    assert_eq!(stale.workspace_path, workspace_key(&fixture.workspace));
    assert!(stale.messages.is_empty());
    assert!(stale
        .warnings
        .iter()
        .any(|warning| warning == "The chat changed. Open it again."));
    assert!(!json!(stale).to_string().contains("recorded-chime.wav"));
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_history_does_not_install_a_same_or_other_project_chat() {
    use opencode_storage::repository::NewSession;
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let initial = runtime.new_session().await.unwrap().session;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    db.append_message(&Message::text(initial.id, Role::User, "Current prompt", 1))
        .unwrap();
    let before = runtime.snapshot().await.unwrap();
    let failed = db
        .create_session(&NewSession::new(&before.workspace_path, &before.model_id))
        .unwrap();
    // A corrupt row larger than the native recording budget is rejected
    // before deserialization, including during a display runtime rebuild.
    db.append_message(&Message::new(
        failed.id,
        Role::User,
        vec![MessagePart::recording(
            "audio/wav",
            "A".repeat(32 * 1024 * 1024),
            Some("invalid.wav".into()),
        )],
        2,
    ))
    .unwrap();
    let other = workspace_key(&fixture.add_workspace("another-project"));
    for destination in [None, Some(&other)] {
        if let Some(destination) = destination {
            db.move_session_to_workspace(failed.id, destination)
                .unwrap();
        }
        let error = runtime
            .load_session(&failed.id.to_string())
            .await
            .unwrap_err();
        assert_eq!(error, "Could not load the chat history.");
        let after = runtime.snapshot().await.unwrap();
        assert_eq!(after.workspace_path, before.workspace_path);
        assert_eq!(after.session, before.session);
        assert_eq!(after.messages, before.messages);
        assert_eq!(after.mode, before.mode);
        assert_eq!(after.model_id, before.model_id);
    }
    // A rejected target must release the display reservation and its
    // provisional runtime so an intentional project switch can still work.
    let valid = db
        .create_session(&NewSession::new(other.clone(), before.model_id))
        .unwrap();
    let detail = runtime.load_session(&valid.id.to_string()).await.unwrap();
    assert_eq!(detail.session.id, valid.id);
    assert_eq!(runtime.snapshot().await.unwrap().workspace_path, other);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}
