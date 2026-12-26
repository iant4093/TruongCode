//! Exercise the real preview, permissions and dispatch gates, replacing
//! discovery and launch with in-process functions. No installed app is used.
use super::*;
use crate::open_in::{ProjectEditor, PROJECT_UNAVAILABLE};
use std::{
    fs,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture {
    provider: MockProvider,
    project: WorkspaceFixture,
    runtime: Arc<AppRuntime>,
    key: String,
}

impl Fixture {
    async fn start() -> Self {
        let provider = MockProvider::start(vec![]).await;
        let project = WorkspaceFixture::new(&provider.base_url);
        let (runtime, _) = start_runtime(&project).await;
        let key = runtime.bootstrap().await.unwrap().workspace_path;
        runtime.new_session().await.unwrap();
        Self {
            provider,
            project,
            runtime,
            key,
        }
    }

    async fn preview(&self, path: &str, bytes: &[u8]) -> ProjectEditor {
        fs::write(self.project.workspace_root().join(path), bytes).unwrap();
        let file = self
            .runtime
            .read_viewer_file(path, &self.key, true)
            .await
            .unwrap();
        ProjectEditor {
            ticket: file.copy_ticket.unwrap(),
            path: path.to_owned(),
            editor: "zed".into(),
            expected_workspace: self.key.clone(),
        }
    }

    async fn refuses(&self, request: ProjectEditor) {
        let result = self
            .runtime
            .open_file_in_project(
                request,
                || true,
                |_, _, _| Ok(()),
                |_| panic!("unexpected launch"),
            )
            .await;
        assert_eq!(result.unwrap_err(), PROJECT_UNAVAILABLE);
    }

    async fn finish(self) {
        self.runtime.shutdown().await;
        self.provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_editor_binds_reviewed_literal_file_and_active_project() {
    let f = Fixture::start().await;
    let root = f.project.workspace_root().canonicalize().unwrap();
    for editor in ["vscode", "cursor", "zed"] {
        let mut request = f.preview("π & --project.txt", b"full").await;
        request.editor = editor.into();
        f.runtime
            .open_file_in_project(
                request,
                || true,
                |base, path, choice| {
                    Ok((
                        base.canonicalize().unwrap(),
                        path.to_owned(),
                        choice.to_owned(),
                    ))
                },
                {
                    let root = root.clone();
                    move |(dir, file, choice)| {
                        assert_eq!(dir, root);
                        assert_eq!(file, "π & --project.txt");
                        assert_eq!(choice, editor);
                        Ok(())
                    }
                },
            )
            .await
            .unwrap();
    }
    for editor in ["system", "sublime", "pwsh", "zed ", "", "other"] {
        let mut request = f.preview("tiny.txt", b"full").await;
        request.editor = editor.into();
        f.refuses(request).await;
    }
    let mut foreign = f.preview("tiny.txt", b"full").await;
    foreign.expected_workspace.push_str("/other");
    f.refuses(foreign).await;
    let mut alias = f.preview("tiny.txt", b"full").await;
    alias.path = "./tiny.txt".into();
    f.refuses(alias).await;
    let mut swapped = f.preview("tiny.txt", b"full").await;
    swapped.path = "π & --project.txt".into();
    f.refuses(swapped).await;
    f.refuses(f.preview("image.bin", b"\0image").await).await;
    f.refuses(
        f.preview(
            "long.txt",
            &vec![b'a'; crate::workspace_files::MAX_READ_BYTES + 1],
        )
        .await,
    )
    .await;
    let stale = f.preview("tiny.txt", b"full").await;
    f.runtime.new_session().await.unwrap();
    f.refuses(stale).await;
    f.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_editor_rechecks_original_contents_policy_visibility_and_document() {
    let f = Fixture::start().await;
    let reviewed = f.preview("sample.txt", b"before").await;
    let result = f
        .runtime
        .open_file_in_project(
            reviewed,
            || true,
            |root, path, _| {
                let file = root.join(path);
                let stamp = file.metadata().unwrap().modified().unwrap();
                fs::write(&file, b"edited").unwrap();
                fs::File::options()
                    .write(true)
                    .open(file)
                    .unwrap()
                    .set_modified(stamp)
                    .unwrap();
                Ok(())
            },
            |_| panic!("changed file launched"),
        )
        .await;
    assert_eq!(result.unwrap_err(), PROJECT_UNAVAILABLE);
    let checks = AtomicUsize::new(0);
    let result = f
        .runtime
        .open_file_in_project(
            f.preview("sample.txt", b"before").await,
            move || checks.fetch_add(1, Ordering::SeqCst) == 0,
            |_, _, _| Ok(()),
            |_| panic!("hidden window launched"),
        )
        .await;
    assert_eq!(result.unwrap_err(), PROJECT_UNAVAILABLE);
    let worker = Arc::clone(&f.runtime);
    let result = f
        .runtime
        .open_file_in_project(
            f.preview("sample.txt", b"before").await,
            || true,
            move |_, _, _| {
                worker.disconnect_reviews(false);
                Ok(())
            },
            |_| panic!("retired preview launched"),
        )
        .await;
    assert_eq!(result.unwrap_err(), PROJECT_UNAVAILABLE);
    let reviewed = f.preview("sample.txt", b"before").await;
    fs::write(
        &f.project.paths().project_config,
        "[permissions]\nread=\"deny\"\n",
    )
    .unwrap();
    f.refuses(reviewed).await;
    f.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_editor_ipc_refuses_invalid_requests_and_other_windows() {
    let f = Fixture::start().await;
    let request = f.preview("entry.txt", b"full").await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(f.runtime.clone());
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let cmd = "open_file_in_project";
    let mut payload = json!({"request":{"ticket": request.ticket,"expectedWorkspace":f.key,"path":"entry.txt","editor":"zed"}});
    assert_eq!(
        invoke_ipc(&other, cmd, payload.clone()).unwrap_err(),
        "This command is unavailable from this window."
    );
    payload["request"]["ticket"] = json!(Uuid::new_v4());
    assert_eq!(
        invoke_ipc(&main, cmd, payload.clone()).unwrap_err(),
        PROJECT_UNAVAILABLE
    );
    payload["request"]["root"] = json!("other");
    assert!(serde_json::from_value::<ProjectEditor>(payload["request"].clone()).is_err());
    assert!(invoke_ipc(&main, cmd, payload).is_err());
    f.finish().await;
}
