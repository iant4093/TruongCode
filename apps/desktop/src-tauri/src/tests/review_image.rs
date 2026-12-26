//! Exercise the actual IPC route and the same review and repository used
//! by the main workbench. Only temporary workspaces and the local mock.
use super::*;
use crate::app::review_export::IMAGE_UNAVAILABLE;
use image::{DynamicImage, ImageFormat};
use opencode_core::image::encode_base64;
use opencode_storage::repository::SqliteRepository;
use std::{fs, io::Cursor};

fn raster(format: ImageFormat, width: u32) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(width, 3)
        .write_to(&mut bytes, format)
        .unwrap();
    bytes.into_inner()
}

pub(super) fn png() -> Vec<u8> {
    raster(ImageFormat::Png, 3)
}

pub(super) struct Host {
    fixture: WorkspaceFixture,
    provider: MockProvider,
    pub(super) runtime: Arc<AppRuntime>,
    pub(super) main: WebviewWindow<MockRuntime>,
    app: tauri::App<MockRuntime>,
    pub(super) session: Uuid,
    pub(super) workspace: String,
}

impl Host {
    pub(super) async fn start(setup: impl FnOnce(&Path)) -> Self {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        setup(&fixture.workspace);
        init_git_workspace(&fixture.workspace);
        let app = crate::with_commands(mock_builder())
            .build(mock_context_with_updater_plugin())
            .unwrap();
        let (runtime, _) = start_runtime(&fixture).await;
        app.manage(runtime.clone());
        let main = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let session = runtime.new_session().await.unwrap().session.id;
        let workspace = workspace_key(&fixture.workspace);
        Self {
            fixture,
            provider,
            runtime,
            main,
            app,
            session,
            workspace,
        }
    }

    pub(super) fn query(&self, source: &str) -> Value {
        json!({"source":source, "sessionId":self.session,"expectedWorkspace":self.workspace})
    }

    fn review(&self) -> Value {
        invoke_ipc(&self.main, "review_changes", self.query("uncommitted")).unwrap()
    }

    fn preview(&self, review: &Value, path: &str) -> Result<Value, Value> {
        invoke_ipc(
            &self.main,
            "read_review_image",
            json!({"reviewTicket":review["review_ticket"], "path":path}),
        )
    }

    pub(super) fn refused(&self, review: &Value, path: &str) {
        assert_eq!(
            self.preview(review, path).expect_err("no image"),
            IMAGE_UNAVAILABLE,
            "{path:?}"
        );
    }

    pub(super) fn path(&self, path: &str) -> PathBuf {
        self.fixture.workspace.join(path)
    }

    pub(super) fn db(&self) -> SqliteRepository {
        SqliteRepository::open(import_file_path(&self.fixture)).unwrap()
    }

    pub(super) async fn close(self) {
        assert_eq!(self.provider.request_count(), 0);
        self.runtime.shutdown().await;
        self.provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_images_return_exact_current_rasters_only_to_the_main_review_without_writes() {
    let host = Host::start(|dir| {
        fs::write(dir.join("edited.png"), png()).unwrap();
        fs::write(dir.join("removed.png"), png()).unwrap();
        fs::write(dir.join("unchanged.png"), png()).unwrap();
    })
    .await;
    let files = [
        ("edited.png", "image/png", raster(ImageFormat::Png, 2)),
        ("chart.JpEg", "image/jpeg", raster(ImageFormat::Jpeg, 4)),
        ("art/small.webp", "image/webp", raster(ImageFormat::WebP, 5)),
        ("art/wave.gif", "image/gif", raster(ImageFormat::Gif, 6)),
    ];
    fs::create_dir(host.path("art")).unwrap();
    fs::remove_file(host.path("removed.png")).unwrap();
    for (path, _, data) in &files {
        fs::write(host.path(path), data).unwrap();
    }
    let index = fs::read(host.path(".git/index")).unwrap();
    let review = host.review();
    assert_eq!(review["totals"]["truncated"], false);
    for (path, mime, data) in &files {
        let file = review["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == *path)
            .unwrap();
        assert_eq!(file["binary"], true);
        assert_eq!(
            file["status"],
            if *path == "edited.png" {
                "modified"
            } else {
                "added"
            }
        );
        let result = host.preview(&review, path).unwrap();
        assert_eq!(result["review_ticket"], review["review_ticket"]);
        assert_eq!(result.as_object().unwrap().len(), 2);
        let media: crate::workspace_files::WorkspaceMedia =
            serde_json::from_value(result["media"].clone()).unwrap();
        assert_eq!(media.path, *path);
        assert_eq!(media.name, path.rsplit('/').next().unwrap());
        assert_eq!(media.mime, *mime);
        assert_eq!(media.bytes, data.len() as u64);
        assert_eq!(media.base64, encode_base64(data));
        assert!(!result.to_string().contains(&host.workspace));
        assert_eq!(fs::read(host.path(path)).unwrap(), *data);
    }
    for path in [
        "removed.png",
        "unchanged.png",
        "art/../edited.png",
        "art//wave.gif",
        "file:///edited.png",
        "edited.PNG",
        "miss.png",
        "./edited.png",
        ".git/config",
    ] {
        host.refused(&review, path);
    }
    for label in [crate::settings_window::LABEL, "browser-6", "mcp-preview"] {
        let other = WebviewWindowBuilder::new(&host.app, label, Default::default())
            .build()
            .unwrap();
        assert_eq!(
            invoke_ipc(
                &other,
                "read_review_image",
                json!({"reviewTicket":review["review_ticket"],"path":"edited.png"})
            )
            .unwrap_err(),
            "This command is unavailable from this window."
        );
    }
    assert_eq!(fs::read(host.path(".git/index")).unwrap(), index);
    assert!(host.db().load_messages(host.session).unwrap().is_empty());
    assert_eq!(host.review()["files"], review["files"]);
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn image_review_requires_a_complete_unfiltered_ticket_and_the_same_displayed_owner() {
    let host = Host::start(|_| {}).await;
    fs::write(host.path("mark.png"), png()).unwrap();
    let first = host.review();
    for ticket in [json!("private-invalid-ticket"), json!(Uuid::new_v4())] {
        host.refused(&json!({"review_ticket": ticket}), "mark.png");
    }
    for (source, base, ignore) in [
        ("branch", Some("main"), false),
        ("session", None, false),
        ("uncommitted", Some("unused"), false),
        ("uncommitted", None, true),
        (" uncommitted ", None, false),
    ] {
        let mut args = host.query(source);
        args["base"] = json!(base);
        args["ignoreWhitespace"] = json!(ignore);
        let review = invoke_ipc(&host.main, "review_changes", args).unwrap();
        host.refused(&review, "mark.png");
    }
    host.refused(&first, "mark.png");
    let current = host.review();
    fs::write(host.path("also.txt"), "unseen pending text").unwrap();
    host.refused(&current, "mark.png");
    fs::write(host.path("also.txt"), "a".repeat(3_000)).unwrap();
    let truncated = host.review();
    assert_eq!(truncated["totals"]["truncated"], true);
    host.refused(&truncated, "mark.png");
    fs::remove_file(host.path("also.txt")).unwrap();
    let review = host.review();
    host.runtime.begin_new_thread().await.unwrap();
    host.refused(&review, "mark.png");
    let draft = invoke_ipc(
        &host.main,
        "review_changes",
        json!({"source": "uncommitted", "expectedWorkspace": host.workspace}),
    )
    .unwrap();
    assert_eq!(draft["session_id"], json!(Uuid::nil()));
    host.preview(&draft, "mark.png").unwrap();
    host.runtime.begin_new_thread().await.unwrap();
    host.refused(&draft, "mark.png");
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_rasters_enforce_byte_signature_decoder_and_visibility_limits() {
    let host = Host::start(|_| {}).await;
    let mut too_large = png();
    too_large.resize(crate::workspace_files::MAX_MEDIA_BYTES + 1, 0);
    fs::create_dir(host.path(".internal")).unwrap();
    for (path, bytes) in [
        (".internal/private.png", png()),
        (".secret.png", png()),
        ("mismatch.jpg", png()),
        ("not-a-raster.png", b"\x89PNG\r\n\x1a\n\0broken".to_vec()),
        ("missing.png", b"plain text".to_vec()),
        ("oversized.png", too_large),
        ("wide.png", raster(ImageFormat::Png, 8193)),
        ("vector.svg", b"<svg>\0</svg>".to_vec()),
        ("fake.gif", b"GIF89a\0".to_vec()),
        ("other.bmp", png()),
    ] {
        fs::write(host.path(path), bytes).unwrap();
    }
    let review = host.review();
    assert_eq!(review["totals"]["truncated"], false);
    for path in [
        ".internal/private.png",
        ".secret.png",
        "mismatch.jpg",
        "not-a-raster.png",
        "missing.png",
        "oversized.png",
        "wide.png",
        "vector.svg",
        "fake.gif",
        "other.bmp",
    ] {
        host.refused(&review, path);
    }
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn image_ticket_detects_same_summary_replacements_and_rechecks_during_git() {
    let host = Host::start(|_| {}).await;
    let dir = host.path("images");
    fs::create_dir(&dir).unwrap();
    let path = "images/figure.png";
    fs::write(host.path(path), png()).unwrap();
    let first = host.review();
    let old = host.fixture._root.path().join("saved");
    fs::rename(host.path(path), &old).unwrap();
    fs::write(host.path(path), png()).unwrap();
    host.refused(&first, path);
    let second = host.review();
    assert_eq!(first["files"], second["files"]);
    let moved = host.fixture._root.path().join("moved");
    fs::rename(&dir, &moved).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::rename(moved.join("figure.png"), host.path(path)).unwrap();
    host.refused(&second, path);
    let third = host.review();
    assert_eq!(third["files"], second["files"]);
    let file = host.path(path);
    host.runtime
        .after_review_read(move || {
            fs::rename(&file, file.with_extension("old")).unwrap();
            fs::write(file, png()).unwrap();
        })
        .await;
    host.refused(&third, path);
    assert!(host.path("images/figure.old").is_file());
    let current = host.review();
    fs::remove_file(host.path(path)).unwrap();
    host.refused(&current, path);
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn image_review_rechecks_read_glob_and_current_primary_after_the_review() {
    let host = Host::start(|_| {}).await;
    fs::create_dir(host.path("art")).unwrap();
    let path = "art/badge.png";
    fs::write(host.path(path), png()).unwrap();
    let global = host.fixture.paths.global_config.clone();
    fs::create_dir_all(global.parent().unwrap()).unwrap();
    let review = host.review();
    for (action, pattern) in [
        ("read", "art"),
        ("glob", "art/badge.png"),
        ("read", "art/badge.png"),
        ("glob", "art"),
    ] {
        fs::write(
            &global,
            format!("[permissions]\n{action} = {{ '{pattern}' = 'deny' }}\n"),
        )
        .unwrap();
        host.refused(&review, path);
    }
    fs::write(&global, "[permissions\nsecret = 'no-echo'\n").unwrap();
    host.refused(&review, path);
    fs::write(&global, "").unwrap();
    host.preview(&review, path).unwrap();

    let project = host.path("opencode.toml");
    let config = fs::read_to_string(&project).unwrap();
    for action in ["read", "glob"] {
        let changed = project.clone();
        let policy = format!("{config}\n[permissions]\n{action} = 'deny'\n");
        host.runtime
            .after_review_read(move || fs::write(&changed, &policy).unwrap())
            .await;
        host.refused(&review, path);
        assert!(fs::read_to_string(&project).unwrap().contains("'deny'"));
        fs::write(&project, &config).unwrap();
    }
    let db = import_file_path(&host.fixture);
    let session = host.session;
    host.runtime
        .after_review_read(move || {
            SqliteRepository::open(&db)
                .unwrap()
                .set_session_archived(session, true)
                .unwrap();
        })
        .await;
    host.refused(&review, path);
    host.db().set_session_archived(host.session, false).unwrap();
    let db = import_file_path(&host.fixture);
    let next = workspace_key(&host.fixture.add_workspace("new"));
    host.runtime
        .after_review_read(move || {
            SqliteRepository::open(&db)
                .unwrap()
                .move_session_to_workspace(session, next.clone())
                .unwrap();
        })
        .await;
    host.refused(&review, path);
    assert_ne!(
        host.db()
            .get_session(session)
            .unwrap()
            .unwrap()
            .workspace_path,
        host.workspace
    );
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn renamed_review_image_checks_both_ends_including_the_vanished_old_name() {
    let host = Host::start(|dir| {
        fs::create_dir(dir.join("from")).unwrap();
        fs::write(dir.join("from/original.png"), png()).unwrap();
        fs::write(dir.join(".hidden.png"), raster(ImageFormat::Png, 2)).unwrap();
    })
    .await;
    fs::rename(host.path("from/original.png"), host.path("now.png")).unwrap();
    fs::rename(host.path(".hidden.png"), host.path("public.png")).unwrap();
    assert!(std::process::Command::new("git")
        .arg("-C")
        .arg(&host.fixture.workspace)
        .args(["add", "-A"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .status()
        .unwrap()
        .success());
    let review = host.review();
    for (from, now) in [
        ("from/original.png", "now.png"),
        (".hidden.png", "public.png"),
    ] {
        let file = review["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == now)
            .unwrap();
        assert_eq!(file["status"], "renamed");
        assert_eq!(file["binary"], true);
        assert_eq!(file["old_path"], from);
        host.refused(&review, from);
    }
    host.refused(&review, "public.png");
    host.preview(&review, "now.png").unwrap();
    let global = host.fixture.paths.global_config.clone();
    fs::create_dir_all(global.parent().unwrap()).unwrap();
    for pattern in ["from/original.png", "from", "now.png"] {
        fs::write(
            &global,
            format!("[permissions]\nread = {{ '{pattern}' = 'deny' }}\n"),
        )
        .unwrap();
        host.refused(&review, "now.png");
    }
    fs::write(&global, "").unwrap();
    fs::rename(host.path("from"), host.fixture._root.path().join("moved")).unwrap();
    fs::create_dir(host.path("from")).unwrap();
    host.refused(&review, "now.png");
    #[cfg(unix)]
    {
        let ready = host.review();
        host.preview(&ready, "now.png").unwrap();
        fs::remove_dir(host.path("from")).unwrap();
        std::os::unix::fs::symlink(host.fixture._root.path(), host.path("from")).unwrap();
        host.refused(&ready, "now.png");
    }
    host.close().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_image_declines_hardlinks_and_does_not_follow_substituted_parent_or_leaf_links() {
    let host = Host::start(|_| {}).await;
    fs::create_dir(host.path("files")).unwrap();
    let external = host.fixture._root.path().join("outside.png");
    fs::write(&external, png()).unwrap();
    let path = "files/art.png";
    let file = host.path(path);
    fs::write(&file, png()).unwrap();
    let review = host.review();
    fs::hard_link(&file, host.fixture._root.path().join("linked.png")).unwrap();
    host.refused(&review, path);
    fs::remove_file(&file).unwrap();
    fs::write(&file, png()).unwrap();
    let review = host.review();
    let replaced = file.clone();
    let destination = external.clone();
    host.runtime
        .after_review_read(move || {
            fs::remove_file(&replaced).unwrap();
            std::os::unix::fs::symlink(&destination, &replaced).unwrap();
        })
        .await;
    host.refused(&review, path);
    assert!(file.is_symlink());
    fs::remove_file(&file).unwrap();
    fs::write(&file, png()).unwrap();
    let review = host.review();
    let moved = host.fixture._root.path().join("real");
    fs::rename(host.path("files"), &moved).unwrap();
    std::os::unix::fs::symlink(&moved, host.path("files")).unwrap();
    host.refused(&review, path);
    assert_eq!(fs::read(external).unwrap(), png());
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_image_discards_hidden_or_replaced_documents_and_obscured_names() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let host = Host::start(|_| {}).await;
    let aliases = [
        "mark.png",
        "a#b.png",
        "a%2fb.png",
        "a\u{200b}.png",
        "a\u{fe0f}.png",
        "app.env.png",
    ];
    for name in aliases {
        fs::write(host.path(name), png()).unwrap();
    }
    let review = host.review();
    for name in &aliases[1..] {
        host.refused(&review, name);
    }
    let ticket = Uuid::parse_str(review["review_ticket"].as_str().unwrap()).unwrap();
    let shown = Arc::new(AtomicBool::new(true));
    let signal = shown.clone();
    host.runtime
        .after_review_read(move || signal.store(false, Ordering::Release))
        .await;
    let active = shown.clone();
    assert_eq!(
        host.runtime
            .read_review_image(ticket, "mark.png", move || active.load(Ordering::Acquire))
            .await
            .err()
            .as_deref(),
        Some(IMAGE_UNAVAILABLE)
    );
    assert!(!shown.load(Ordering::Acquire));
    host.preview(&review, "mark.png").unwrap();
    let other = host.fixture.add_workspace("other");
    fs::write(other.join("mark.png"), png()).unwrap();
    host.runtime
        .open_workspace(&workspace_key(&other))
        .await
        .unwrap();
    host.refused(&review, "mark.png");
    host.close().await;
}
