use super::*;
use crate::app::{terminal_stamp, AppRuntime};
use crate::bridge::TauriEventSink;
use crate::tests::{invoke_ipc, mock_context_with_updater_plugin, MockProvider, WorkspaceFixture};
use opencode_core::normalize_path;
use opencode_tui::runtime::canonicalize_workspace;
use serde_json::{json, Value};
use tauri::{test::mock_builder, Manager, WebviewWindowBuilder};

#[test]
fn terminal_return_proof_covers_the_exact_project_and_launch_folder() {
    let temp = TempDir::new().unwrap();
    let base = canonicalize_workspace(temp.path()).unwrap();
    let root = base.join("project");
    let child = root.join("child");
    std::fs::create_dir_all(&child).unwrap();
    let initial = terminal_stamp(&root, &child).unwrap();
    let at_root = terminal_stamp(&root, &root).unwrap();
    assert!(terminal_stamp(&child, &root).is_none());
    assert_ne!(initial, terminal_stamp(&base, &child).unwrap());
    assert_ne!(initial, terminal_stamp(&child, &child).unwrap());
    std::fs::write(child.join("demo"), "new").unwrap();
    assert_eq!(terminal_stamp(&root, &child).as_ref(), Some(&initial));
    std::fs::rename(&child, root.join("before")).unwrap();
    assert!(terminal_stamp(&root, &child).is_none());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("before"), &child).unwrap();
        assert!(terminal_stamp(&root, &child).is_none());
        std::fs::remove_file(&child).unwrap();
    }
    std::fs::create_dir(&child).unwrap();
    assert_ne!(terminal_stamp(&root, &child).unwrap(), initial);
    let second = terminal_stamp(&root, &child).unwrap();
    std::fs::rename(&root, base.join("old")).unwrap();
    std::fs::create_dir(&root).unwrap();
    std::fs::rename(base.join("old/child"), &child).unwrap();
    assert_ne!(terminal_stamp(&root, &child).unwrap(), second);
    assert_ne!(terminal_stamp(&root, &root).unwrap(), at_root);
}

#[test]
fn terminal_return_requires_a_live_registered_visit_even_if_the_stamp_survives() {
    let (temp, _) = temp_workspace();
    let root = canonicalize_workspace(temp.path()).unwrap();
    let sink = Arc::new(RecordingSink::default());
    let manager = TerminalManager::new(sink);
    let original = Arc::new(1u8);
    let next = Arc::new(2u8);
    let launch = Arc::new(());
    let back = Arc::new(());
    let info = manager
        .open_deferred(
            &root,
            90,
            24,
            Some(if cfg!(windows) { "cmd" } else { "sh" }),
            "owner",
            WAIT,
        )
        .unwrap();
    let id = &info.id;
    let proof = terminal_stamp(&root, &root).unwrap();
    manager.bind_workspace_scope(id, &original, &root, &launch, Some(proof.clone()));
    assert!(manager.in_visit(id, &launch));
    assert!(!manager.in_visit(id, &back));
    assert!(
        !manager.resume_workspace_scope(id, &next, &back, |_| panic!(
            "cannot resume a deferred reader"
        ))
    );
    manager.attach(id, "owner").unwrap();
    assert!(!manager.resume_workspace_scope(id, &next, &back, |_| None));
    assert!(!manager.resume_workspace_scope(id, &next, &back, |_| Some("other".into())));
    assert!(!manager.in_visit(id, &back));
    assert_eq!(manager.scope_directory(id, &original), Some(root.clone()));
    assert!(manager.scope_directory(id, &next).is_none());
    assert!(manager.resume_workspace_scope(id, &next, &back, |path| terminal_stamp(&root, path)));
    assert!(!manager.in_visit(id, &launch));
    assert!(manager.in_visit(id, &back));
    assert_eq!(manager.scope_directory(id, &next), Some(root));
    assert!(manager.scope_directory(id, &original).is_none());
    assert!(
        !manager.resume_workspace_scope(id, &original, &launch, |_| {
            assert!(manager.close(id));
            Some(proof)
        })
    );
    assert!(!manager.in_visit(id, &launch));
    assert!(manager.wait_until_idle(WAIT));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_explicit_return_to_the_same_project_resumes_the_existing_shell_and_links() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let root = canonicalize_workspace(&fixture.options().workspace_root.unwrap()).unwrap();
    let workspace = normalize_path(&root);
    let other = root.join("nested");
    std::fs::create_dir(&other).unwrap();
    let nested = normalize_path(&other);
    std::fs::write(root.join("example.rs"), "project").unwrap();
    std::fs::write(other.join("example.rs"), "nested").unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let runtime = AppRuntime::start(
        fixture.options(),
        Arc::new(TauriEventSink::new(app.handle().clone())),
    )
    .await;
    let sink = Arc::new(RecordingSink::default());
    let terminals = Arc::new(TerminalManager::new(sink.clone()));
    app.manage(runtime.clone());
    app.manage(terminals.clone());
    let chat = runtime.new_session().await.unwrap().session;
    let cwd = json!({"sessionId":chat.id,"createdAt":chat.created_at,"parentId":null});
    let open = |hold: bool| {
        invoke_ipc(&webview,"terminal_open",json!({"expectedWorkspace":workspace,"cwd":cwd,"cols":90,"rows":24,"deferOutput":hold, "shell":if cfg!(windows) {"cmd"} else {"sh"}})).unwrap()
    };
    let live = open(false);
    let id = live["id"].as_str().unwrap();
    let write = |data: &str| invoke_ipc(&webview, "terminal_write", json!({"id":id,"data":data}));
    let resize = || {
        invoke_ipc(
            &webview,
            "terminal_resize",
            json!({"id":id,"cols":89,"rows":23}),
        )
    };
    let preview = |key: &str| {
        invoke_ipc(
            &webview,
            "read_workspace_file",
            json!({"terminal":{"workspace":key,"id":id},"path":"example.rs"}),
        )
    };
    let resume = |key: &str, ids: Value| {
        invoke_ipc(
            &webview,
            "terminal_resume",
            json!({"expectedWorkspace":key,"ids":ids}),
        )
    };
    let candidate = json!([id]);
    let bogus = uuid::Uuid::new_v4().to_string();
    assert_eq!(preview(&workspace).unwrap()["content"], "project");
    write(if cfg!(windows) {
        "set TC_RESUME=6823\rset /a 8100+41\r"
    } else {
        "TC_RESUME=6823; printf '%d\\n' $((8100+41))\n"
    })
    .unwrap();
    sink.wait_for_output("8141", WAIT);
    let waiting = open(true);
    let pending = waiting["id"].as_str().unwrap();
    assert_eq!(resume(&workspace, json!([pending])).unwrap(), json!([]));
    for invalid in [
        json!([]),
        json!([id, id]),
        json!(["bad"]),
        json!([null]),
        json!((0..9)
            .map(|_| uuid::Uuid::new_v4().to_string())
            .collect::<Vec<_>>()),
    ] {
        assert!(resume(&workspace, invalid).is_err());
    }
    runtime.open_workspace(&nested).await.unwrap();
    assert!(resume(&workspace, candidate.clone()).is_err());
    assert_eq!(resume(&nested, candidate.clone()).unwrap(), json!([]));
    assert!(write("ignored").is_err());
    assert!(resize().is_err());
    assert!(preview(&workspace).is_err());
    assert!(preview(&nested).is_err());
    runtime.open_workspace(&workspace).await.unwrap();
    assert!(write("ignored").is_err());
    assert!(resize().is_err());
    assert!(preview(&workspace).is_err());
    assert!(invoke_ipc(
        &webview,
        "terminal_attach",
        json!({"id":pending,"expectedWorkspace":workspace,"cwd":cwd})
    )
    .is_err());
    assert_eq!(
        resume(&workspace, json!([pending, bogus, id])).unwrap(),
        candidate
    );
    resize().unwrap();
    assert_eq!(preview(&workspace).unwrap()["content"], "project");
    write(if cfg!(windows) {
        "set /a TC_RESUME+90\r"
    } else {
        "printf '%d\\n' $((TC_RESUME+90))\n"
    })
    .unwrap();
    sink.wait_for_output("6913", WAIT);
    assert!(terminals.close(id));
    assert_eq!(resume(&workspace, json!([id])).unwrap(), json!([]));
    terminals.close_all();
    assert!(terminals.wait_until_idle(WAIT));
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}
