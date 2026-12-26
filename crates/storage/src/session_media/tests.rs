use super::*;
use crate::{repository::NewSession, session_media::VisibleImage};
use opencode_core::encode_base64;
use rusqlite::StatementStatus;

fn sound(sample: u8) -> String {
    let mut wave = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0".to_vec();
    wave[44] = sample;
    encode_base64(&wave)
}

fn video() -> String {
    encode_base64(b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm\x18\x53\x80\x67\xff\x16\x54\xae\x6b\x85\xae\x83\x83\x81\x01\x1f\x43\xb6\x75\x81\x00")
}

fn row(session: Uuid) -> Message {
    Message::new(
        session,
        Role::User,
        vec![
            MessagePart::text("private prompt"),
            MessagePart::recording("audio/wav", sound(1), Some("声 \"one\".wav".into())),
            MessagePart::image("image/png", "AQIDBA==", None),
            MessagePart::recording("video/webm", video(), None),
        ],
        15,
    )
}

#[test]
fn visible_recording_uses_one_indexed_part_even_with_unreadable_neighbors() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let session = db.create_session(&NewSession::new("work", "test")).unwrap();
    let request = row(session.id);
    db.append_message(&request).unwrap();
    for _ in 0..24 {
        db.append_message(&row(session.id)).unwrap();
    }
    let sound_ref = VisibleRecording::capture(&request, 1).unwrap();
    let video_ref = VisibleRecording::capture(&request, 3).unwrap();
    assert!(VisibleImage::capture(&request, 1).is_none());
    db.lock()
        .unwrap()
        .execute(
            "UPDATE message_parts SET payload_json='{' WHERE message_id!=?1 OR seq IN (0,2)",
            [request.id.to_string()],
        )
        .unwrap();
    let load = |proof: &VisibleRecording| {
        db.visible_recording("work", session.id, None, proof)
            .unwrap()
    };
    assert_eq!(load(&sound_ref), Some(sound(1)));
    {
        let connection = db.lock().unwrap();
        let statement = connection.prepare_cached(LOOKUP).unwrap();
        assert_eq!(statement.get_status(StatementStatus::Run), 1);
        assert_eq!(statement.get_status(StatementStatus::FullscanStep), 0);
        assert_eq!(statement.get_status(StatementStatus::Sort), 0);
    }
    assert_eq!(load(&video_ref), Some(video()));
    db.set_session_archived(session.id, true).unwrap();
    assert!(load(&sound_ref).is_none());
    db.set_session_archived(session.id, false).unwrap();
    assert_eq!(load(&sound_ref), Some(sound(1)));
    db.delete_session(session.id).unwrap();
    assert!(load(&video_ref).is_none());
}

#[test]
fn visible_recording_binds_workspace_parent_session_user_message_and_part() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let parent = db.create_session(&NewSession::new("work", "test")).unwrap();
    let session = db
        .create_session(&NewSession::new("work", "test").with_parent_id(parent.id))
        .unwrap();
    let request = row(session.id);
    db.append_message(&request).unwrap();
    let proof = VisibleRecording::capture(&request, 1).unwrap();
    let load = |proof: &VisibleRecording| {
        db.visible_recording("work", session.id, Some(parent.id), proof)
            .unwrap()
    };
    assert_eq!(load(&proof), Some(sound(1)));
    for (workspace, owner, parent) in [
        ("work", session.id, None),
        ("work", session.id, Some(Uuid::new_v4())),
        ("elsewhere", session.id, Some(parent.id)),
        ("work", parent.id, None),
    ] {
        assert!(db
            .visible_recording(workspace, owner, parent, &proof)
            .unwrap()
            .is_none());
    }
    let mut changed = request.clone();
    changed.created_at += 1;
    assert!(load(&VisibleRecording::capture(&changed, 1).unwrap()).is_none());
    changed = request.clone();
    changed.id = Uuid::new_v4();
    assert!(load(&VisibleRecording::capture(&changed, 1).unwrap()).is_none());
    changed = request.clone();
    changed.parts.swap(1, 3);
    assert!(load(&VisibleRecording::capture(&changed, 3).unwrap()).is_none());
    db.set_session_archived(parent.id, true).unwrap();
    assert!(load(&proof).is_none());
    db.set_session_archived(parent.id, false).unwrap();
    db.lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET workspace_path='elsewhere' WHERE id=?1",
            [parent.id.to_string()],
        )
        .unwrap();
    assert!(load(&proof).is_none());
    db.lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET workspace_path='work' WHERE id=?1",
            [parent.id.to_string()],
        )
        .unwrap();
    assert_eq!(load(&proof), Some(sound(1)));
    db.lock()
        .unwrap()
        .execute("UPDATE messages SET role='assistant'", [])
        .unwrap();
    assert!(load(&proof).is_none());
}

#[test]
fn visible_recording_rejects_equal_size_replacements_corrupt_rows_and_wrong_media_kinds() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let session = db.create_session(&NewSession::new("work", "test")).unwrap();
    let request = row(session.id);
    db.append_message(&request).unwrap();
    let proof = VisibleRecording::capture(&request, 1).unwrap();
    let original = serde_json::to_string(&request.parts[1]).unwrap();
    let load = || {
        db.visible_recording("work", session.id, None, &proof)
            .unwrap()
    };
    for replacement in [
        original.replace(&sound(1), &sound(2)),
        original.replace("one", "two"),
        original.replace("audio/wav", "audio/ogg"),
        serde_json::to_string(&request.parts[2]).unwrap(),
        "{".to_owned(),
    ] {
        assert_ne!(replacement, original);
        db.lock()
            .unwrap()
            .execute(
                "UPDATE message_parts SET payload_json=?1 WHERE seq=1",
                [replacement],
            )
            .unwrap();
        assert!(load().is_none());
    }
    db.lock()
        .unwrap()
        .execute(
            "UPDATE message_parts SET kind='image', payload_json=?1 WHERE seq=1",
            [&original],
        )
        .unwrap();
    assert!(load().is_none());
    db.lock()
        .unwrap()
        .execute(
            "UPDATE message_parts SET kind='recording', payload_json=CAST(?1 AS BLOB) WHERE seq=1",
            [&original],
        )
        .unwrap();
    assert!(load().is_none());
    db.lock()
        .unwrap()
        .execute(
            "UPDATE message_parts SET payload_json=CAST(X'80' AS TEXT) WHERE seq=1",
            [],
        )
        .unwrap();
    assert!(load().is_none());
    db.lock()
        .unwrap()
        .execute(
            "UPDATE message_parts SET payload_json=CAST(zeroblob(?1) AS TEXT) WHERE seq=1",
            [(MAX_ROW + 1) as i64],
        )
        .unwrap();
    assert!(load().is_none());
}

#[test]
fn visible_recording_accepts_only_valid_bounded_user_media() {
    let mut request = row(Uuid::new_v4());
    for index in [0, 2, 4, usize::MAX] {
        assert!(VisibleRecording::capture(&request, index).is_none());
    }
    for role in [Role::System, Role::Assistant, Role::Tool] {
        request.role = role;
        assert!(VisibleRecording::capture(&request, 1).is_none());
    }
    request.role = Role::User;
    for part in [
        MessagePart::recording("audio/wav", "not-base64", None),
        MessagePart::recording("audio/wav", "AQIDBA==", None),
        MessagePart::recording("audio/wav", video(), None),
        MessagePart::recording("audio/webm", video(), None),
        MessagePart::recording("audio/private", sound(1), None),
        MessagePart::document("audio/wav", sound(1), None),
        MessagePart::image("audio/wav", sound(1), None),
        MessagePart::recording("audio/wav", sound(1), Some("n".repeat(MAX_NAME + 1))),
        MessagePart::recording("audio/wav", "A".repeat(MAX_ENCODED_RECORDING_LEN + 4), None),
    ] {
        request.parts[1] = part;
        assert!(VisibleRecording::capture(&request, 1).is_none());
    }
}

#[test]
fn reviewed_recording_loads_one_root_user_part_by_original_index_and_exact_times() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let session = db.create_session(&NewSession::new("work", "test")).unwrap();
    let child = db
        .create_session(&NewSession::new("work", "sub").with_parent_id(session.id))
        .unwrap();
    let request = row(session.id);
    let other = row(child.id);
    db.append_message(&request).unwrap();
    db.append_message(&other).unwrap();
    db.lock()
        .unwrap()
        .execute(
            "UPDATE message_parts SET payload_json='{' WHERE message_id=?1 AND seq!=3",
            [request.id.to_string()],
        )
        .unwrap();
    let session_key = (session.id, session.created_at);
    let message_key = (request.id, request.created_at);
    let read = |workspace: &str, session, message, ordinal| {
        db.reviewed_recording(workspace, session, message, ordinal, |mime, name, data| {
            mime == "video/webm" && name.is_none() && data == video()
        })
        .unwrap()
    };
    let (data, size) = read("work", session_key, message_key, 3).unwrap();
    assert_eq!(data, video());
    assert_eq!(
        size,
        opencode_core::image::decode_base64(&data).unwrap().len()
    );
    {
        let connection = db.lock().unwrap();
        let statement = connection.prepare_cached(LOOKUP).unwrap();
        assert_eq!(statement.get_status(StatementStatus::Run), 1);
        assert_eq!(statement.get_status(StatementStatus::FullscanStep), 0);
        assert_eq!(statement.get_status(StatementStatus::Sort), 0);
    }
    assert!(read("elsewhere", session_key, message_key, 3).is_none());
    assert!(read("work", (session.id, session.created_at + 1), message_key, 3).is_none());
    assert!(read("work", session_key, (request.id, request.created_at + 1), 3).is_none());
    assert!(read(
        "work",
        (child.id, child.created_at),
        (other.id, other.created_at),
        3
    )
    .is_none());
    for ordinal in [0, 1, 2, 4, usize::MAX] {
        assert!(read("work", session_key, message_key, ordinal).is_none());
    }
    assert!(db
        .reviewed_recording("work", session_key, message_key, 3, |_, _, _| false)
        .unwrap()
        .is_none());
    db.set_session_archived(session.id, true).unwrap();
    assert!(read("work", session_key, message_key, 3).is_none());
    db.set_session_archived(session.id, false).unwrap();
    db.lock()
        .unwrap()
        .execute("UPDATE messages SET role='assistant'", [])
        .unwrap();
    assert!(read("work", session_key, message_key, 3).is_none());
}

#[test]
fn reviewed_recording_rejects_replacement_or_archive_during_validation_and_invalid_containers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat.db");
    let db = SqliteRepository::open(&path).unwrap();
    let external = SqliteRepository::open(&path).unwrap();
    let session = db.create_session(&NewSession::new("work", "test")).unwrap();
    let request = row(session.id);
    db.append_message(&request).unwrap();
    let read = |during: &dyn Fn()| {
        db.reviewed_recording(
            "work",
            (session.id, session.created_at),
            (request.id, request.created_at),
            1,
            |_, _, _| {
                during();
                true
            },
        )
        .unwrap()
    };
    assert_eq!(read(&|| {}), Some((sound(1), 46)));
    assert!(read(&|| db.set_session_archived(session.id, true).unwrap()).is_none());
    db.set_session_archived(session.id, false).unwrap();
    let replace = |part| {
        external
            .lock()
            .unwrap()
            .execute(
                "UPDATE message_parts SET payload_json=?1 WHERE seq=1",
                [serde_json::to_string(&part).unwrap()],
            )
            .unwrap();
    };
    assert!(read(&|| replace(MessagePart::recording("audio/wav", sound(2), None))).is_none());
    assert_eq!(read(&|| {}), Some((sound(2), 46)));
    for bad in [
        MessagePart::recording("audio/wav", "AQIDBA==", None),
        MessagePart::recording("video/webm", sound(1), None),
        MessagePart::image("audio/wav", sound(1), None),
        MessagePart::recording("audio/wav", sound(1), Some("n".repeat(MAX_NAME + 1))),
    ] {
        replace(bad);
        assert!(read(&|| {}).is_none());
    }
}

#[test]
fn history_index_defers_decoding_and_never_delivers_invalid_media() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let session = db.create_session(&NewSession::new("work", "test")).unwrap();
    for data in [sound(5), "!!!!".into(), video()] {
        let mut request = row(session.id);
        request.parts[1] = MessagePart::recording("audio/wav", &data, None);
        db.append_message(&request).unwrap();
        let index = VisibleRecording::index(&request, 1).unwrap();
        let valid = data == sound(5);
        assert_eq!(VisibleRecording::capture(&request, 1).is_some(), valid);
        assert_eq!(
            db.visible_recording("work", session.id, None, &index)
                .unwrap(),
            valid.then(|| data.clone())
        );
        assert_eq!(
            db.visible_recording_bytes("work", session.id, None, &index)
                .unwrap(),
            valid.then(|| opencode_core::decode_base64(&data).unwrap())
        );
    }
    let mut wrong = row(session.id);
    assert!(VisibleRecording::index(&wrong, 2).is_none());
    wrong.role = Role::Assistant;
    assert!(VisibleRecording::index(&wrong, 1).is_none());
}
