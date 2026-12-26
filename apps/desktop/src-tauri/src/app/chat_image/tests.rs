use super::*;
use crate::{
    bridge::test_support::RecordingSink,
    tests::{MockProvider, WorkspaceFixture},
};
use opencode_core::{image::encode_base64, Message, MessagePart, Role, ToolResultImage};
use opencode_storage::repository::SqliteRepository;
use serde_json::json;
use std::fs;

struct Fixture {
    provider: MockProvider,
    _workspace: WorkspaceFixture,
    host: Arc<AppRuntime>,
    key: String,
    db: SqliteRepository,
    session: Uuid,
}

fn raster(format: ImageFormat) -> (Vec<u8>, String) {
    let mut buffer = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(2, 3)
        .write_to(&mut buffer, format)
        .unwrap();
    let bytes = buffer.into_inner();
    let encoded = encode_base64(&bytes);
    (bytes, encoded)
}

fn digest(data: &str) -> String {
    format!("{:x}", Sha256::digest(data.as_bytes()))
}

impl Fixture {
    async fn start() -> Self {
        let provider = MockProvider::start(vec![]).await;
        let project = WorkspaceFixture::new(&provider.base_url);
        let host = AppRuntime::start(project.options(), Arc::new(RecordingSink::new())).await;
        let key = host.bootstrap().await.unwrap().workspace_path;
        host.new_session().await.unwrap();
        let (session, db) = {
            let state = host.inner.lock().await;
            (
                state.session.as_ref().unwrap().id,
                state.runtime.as_ref().unwrap().repository.clone(),
            )
        };
        Self {
            provider,
            _workspace: project,
            host,
            key,
            db,
            session,
        }
    }

    fn user(&self, data: &str) -> Message {
        let message = Message::new(
            self.session,
            Role::User,
            vec![MessagePart::Image {
                media_type: "image/png".into(),
                data: data.into(),
                name: Some("../../secret.cmd".into()),
            }],
            opencode_core::now_millis(),
        );
        self.db.append_message(&message).unwrap();
        message
    }

    async fn save(
        &self,
        id: Uuid,
        data: &str,
        choose: impl FnOnce(&str, &str) -> Result<Option<PathBuf>, String> + Send + 'static,
    ) -> Result<bool, String> {
        self.host
            .save_chat_image(&self.key, self.session, id, None, digest(data), choose)
            .await
    }
}

#[test]
fn chat_image_decoder_checks_all_formats_caps_and_truncated_data() {
    for (format, media, ext) in [
        (ImageFormat::Png, "image/png", "png"),
        (ImageFormat::Jpeg, "image/jpeg", "jpg"),
        (ImageFormat::Gif, "image/gif", "gif"),
        (ImageFormat::WebP, "image/webp", "webp"),
    ] {
        let (bytes, data) = raster(format);
        assert!(checked_image(media, &data, bytes.len() - 1).is_none());
        assert!(checked_image("image/svg+xml", &data, bytes.len()).is_none());
        assert!(checked_image(media, &encode_base64(&bytes[..12]), bytes.len()).is_none());
        assert_eq!(checked_image(media, &data, bytes.len()), Some((bytes, ext)));
    }
    assert!(checked_image("image/png", "%%%=", 100).is_none());
    let mut huge = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(MAX_SIDE + 1, 1)
        .write_to(&mut huge, ImageFormat::Png)
        .unwrap();
    assert!(checked_image(
        "image/png",
        &encode_base64(huge.get_ref()),
        MAX_MESSAGE_IMAGE_BYTES
    )
    .is_none());
}

#[tokio::test]
async fn chat_image_exports_exact_original_bytes_from_user_and_older_tool_messages() {
    let f = Fixture::start().await;
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path().canonicalize().unwrap();
    let (bytes, data) = raster(ImageFormat::Png);
    let first = f.user(&data);
    let (tool_bytes, gif) = raster(ImageFormat::Gif);
    let call = Message::new(
        f.session,
        Role::Assistant,
        vec![MessagePart::tool_call("a", "read", json!({}))],
        opencode_core::now_millis(),
    );
    f.db.append_message(&call).unwrap();
    f.db.append_message(&Message::new(
        f.session,
        Role::Tool,
        vec![MessagePart::tool_result_with_images(
            "a",
            "read",
            "text",
            false,
            false,
            vec![
                ToolResultImage::new("image/png", &data, None),
                ToolResultImage::new("image/gif", &gif, Some("unsafe.url".into())),
            ],
        )],
        opencode_core::now_millis(),
    ))
    .unwrap();
    f.user(&data);
    let path = dir.join("verified.png");
    assert!(f
        .save(first.id, &data, move |name, extension| {
            assert_eq!((name, extension), ("image.png", "png"));
            Ok(Some(path))
        })
        .await
        .unwrap());
    assert_eq!(fs::read(dir.join("verified.png")).unwrap(), bytes);
    let path = dir.join("verified.gif");
    assert!(f
        .host
        .save_chat_image(
            &f.key,
            f.session,
            call.id,
            Some("a".into()),
            digest(&gif),
            move |name, ext| {
                assert_eq!((name, ext), ("image.gif", "gif"));
                Ok(Some(path))
            }
        )
        .await
        .unwrap());
    assert_eq!(fs::read(dir.join("verified.gif")).unwrap(), tool_bytes);
    for id in [None, Some("wrong".to_owned()), Some("a\n".to_owned())] {
        assert_eq!(
            f.host
                .save_chat_image(&f.key, f.session, call.id, id, digest(&gif), |_, _| panic!(
                    "invalid call"
                ))
                .await
                .unwrap_err(),
            CHANGED
        );
    }
    f.provider.shutdown().await;
}

#[tokio::test]
async fn chat_image_refuses_unknown_or_replaced_sources_unsafe_names_and_overwrites() {
    let f = Fixture::start().await;
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path().canonicalize().unwrap();
    let (_, data) = raster(ImageFormat::Png);
    let first = f.user(&data);
    assert_eq!(
        f.save(first.id, "other", |_, _| panic!("forged"))
            .await
            .unwrap_err(),
        CHANGED
    );
    let bad = f.user("bad");
    assert_eq!(
        f.save(bad.id, "bad", |_, _| panic!("corrupt"))
            .await
            .unwrap_err(),
        UNSUPPORTED
    );
    assert!(!f.save(first.id, &data, |_, _| Ok(None)).await.unwrap());
    let existing = dir.join("existing.png");
    fs::write(&existing, b"keep").unwrap();
    for file in [
        "existing.png",
        "script.exe",
        "misleading.gif",
        "fake.cmd.png.exe",
        "fake.png:stream",
    ] {
        let path = dir.join(file);
        assert_eq!(
            f.save(first.id, &data, move |_, _| Ok(Some(path)))
                .await
                .unwrap_err(),
            INVALID
        );
    }
    assert_eq!(fs::read(&existing).unwrap(), b"keep");
    let db = f.db.clone();
    let path = dir.join("changed.png");
    let id = first.id;
    assert_eq!(
        f.save(id, &data, move |_, _| {
            db.save_message(&first).unwrap();
            Ok(Some(path))
        })
        .await
        .unwrap_err(),
        CHANGED
    );
    f.db.set_session_archived(f.session, true).unwrap();
    assert_eq!(
        f.save(id, &data, |_, _| panic!("archived"))
            .await
            .unwrap_err(),
        CHANGED
    );
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    f.provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_image_rechecks_window_and_chat_even_after_returning_to_the_same_session() {
    let f = Fixture::start().await;
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path().canonicalize().unwrap();
    let (_, data) = raster(ImageFormat::Png);
    let row = f.user(&data);
    let host = f.host.clone();
    let path = dir.join("reload.png");
    assert_eq!(
        f.save(row.id, &data, move |_, _| {
            host.disconnect_reviews(false);
            Ok(Some(path))
        })
        .await
        .unwrap_err(),
        CHANGED
    );
    let host = f.host.clone();
    let id = f.session.to_string();
    let path = dir.join("switched.png");
    assert_eq!(
        f.save(row.id, &data, move |_, _| {
            tokio::runtime::Handle::current().block_on(async {
                host.new_session().await.unwrap();
                host.load_session(&id).await.unwrap();
            });
            Ok(Some(path))
        })
        .await
        .unwrap_err(),
        CHANGED
    );
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    let permit = f.host.copy_dialog.try_acquire().unwrap();
    assert_eq!(
        f.save(row.id, &data, |_, _| panic!("overlapping dialog"))
            .await
            .unwrap_err(),
        BUSY
    );
    drop(permit);
    f.provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_image_ipc_rejects_other_windows_and_never_accepts_a_webview_payload() {
    use crate::tests::{invoke_ipc, mock_context_with_updater_plugin};
    use tauri::{test::mock_builder, Manager, WebviewWindowBuilder};
    let f = Fixture::start().await;
    let (_, data) = raster(ImageFormat::Png);
    let row = f.user(&data);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(f.host.clone());
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let action = "save_chat_image";
    let mut input = json!({
        "expectedWorkspace":f.key, "sessionId":f.session, "messageId":row.id,
        "callId":null, "sha256":digest(&data)
    });
    assert_eq!(
        invoke_ipc(&other, action, input.clone()).unwrap_err(),
        "This command is unavailable from this window."
    );
    let (_, replacement) = raster(ImageFormat::Jpeg);
    input["sha256"] = json!(digest(&replacement));
    input["data"] = json!(replacement);
    input["destination"] = json!("ignored.jpg");
    assert_eq!(
        invoke_ipc(&main, action, input.clone()).unwrap_err(),
        CHANGED
    );
    input["sha256"] = json!(digest(&data));
    input["callId"] = json!("forged");
    assert_eq!(invoke_ipc(&main, action, input).unwrap_err(), CHANGED);
    f.provider.shutdown().await;
}
