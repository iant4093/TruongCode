use super::*;
use crate::settings::references::{CHANGED, FOLDER, NAME};
use std::fs;
use tauri_plugin_dialog::FilePath;

async fn review(app: &AppRuntime, key: &str, session: Option<Uuid>) -> Uuid {
    let result = app.get_reference_management(key, session).await.unwrap();
    let value = serde_json::to_value(result).unwrap();
    Uuid::parse_str(value["ticket"].as_str().unwrap()).unwrap()
}

fn selected() -> (TempDir, PathBuf) {
    let root = tempfile::Builder::new()
        .prefix("tc-refs-")
        .tempdir()
        .unwrap();
    let path = root.path().join("Private guides");
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("kept.txt"), "kept").unwrap();
    (root, path)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_management_needs_main_and_exact_revision_and_only_edits_registered_names() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = &fixture.paths.global_config;
    fs::create_dir_all(&fixture.paths.global_config_dir).unwrap();
    let before="# private-config\n[permissions]\nedit='ask' # preserved\n[reference]\nold='./private-path'\nquiet={path='../secret',hidden=true}\n";
    fs::write(path, before).unwrap();
    let project = format!(
        "{}\n[references]\nlocal='./docs'\n",
        fixture.read_workspace_file("opencode.toml")
    );
    fs::write(&fixture.paths.project_config, &project).unwrap();
    let (_dir, source) = selected();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    app.manage(runtime.clone());
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let detached = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let key = runtime.begin_new_thread().await.unwrap().workspace_path;
    let owner = json!({"workspacePath":key,"sessionId":null});
    let first = invoke_ipc(&main, "get_reference_management", owner.clone()).unwrap();
    assert_eq!(first["removable"], json!(["old"]));
    assert_eq!(first["references"].as_array().unwrap().len(), 2);
    for word in [
        "private-config",
        "private-path",
        "quiet",
        "../secret",
        "./docs",
    ] {
        assert!(!first.to_string().contains(word));
    }
    let ticket = Uuid::parse_str(first["ticket"].as_str().unwrap()).unwrap();
    let remove = |name: &str| json!({"workspacePath":key,"sessionId":null,"ticket":ticket,"name":name,"path":source});
    for cmd in [
        "get_reference_management",
        "add_global_reference",
        "remove_global_reference",
    ] {
        assert_eq!(
            invoke_ipc(&detached, cmd, remove("old")).unwrap_err(),
            "This command is unavailable from this window."
        );
    }
    for name in ["quiet", "OLD", "local", "missing", "../private-path"] {
        assert_eq!(
            invoke_ipc(&main, "remove_global_reference", remove(name)).unwrap_err(),
            CHANGED
        );
    }
    for name in ["quiet", "OLD", "local", "../private-path"] {
        assert_eq!(
            invoke_ipc(&main, "add_global_reference", remove(name)).unwrap_err(),
            NAME
        );
    }
    assert_eq!(fs::read_to_string(path).unwrap(), before);
    let receipt = invoke_ipc(&main, "remove_global_reference", remove("old")).unwrap();
    assert_ne!(receipt["ticket"], first["ticket"]);
    assert_eq!(receipt["removable"], json!([]));
    assert_eq!(
        invoke_ipc(&main, "remove_global_reference", remove("old")).unwrap_err(),
        CHANGED
    );
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        before.replace("old='./private-path'\n", "")
    );
    assert_eq!(fixture.read_workspace_file("opencode.toml"), project);
    assert!(source.join("kept.txt").exists());
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn reference_management_native_save_is_explicit_roundtrips_and_keeps_comments_and_chat() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = &fixture.paths.global_config;
    let project = fixture.read_workspace_file("opencode.toml");
    let (_dir, source) = selected();
    let (app, _) = start_runtime(&fixture).await;
    let key = app.begin_new_thread().await.unwrap().workspace_path;
    let id = app.new_session().await.unwrap().session.id;
    for original in [
        None,
        Some("# private-config\nreferences = { other = './kept' } # inline\n"),
        Some("references.other = './keep' # dotted\n"),
        Some("[references.other]\npath='./keep'\n# footer\n"),
    ] {
        if let Some(text) = original {
            fs::write(path, text).unwrap();
        }
        let ticket = review(&app, &key, Some(id)).await;
        let add = |choice: Option<FilePath>| {
            app.add_global_reference_with(&key, Some(id), ticket, "my.guide".into(), |reply| {
                reply(choice)
            })
        };
        assert!(add(None).await.unwrap().is_none());
        assert_eq!(fs::read_to_string(path).ok().as_deref(), original);
        let updated = serde_json::to_value(
            add(Some(FilePath::Path(source.clone())))
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(!updated.to_string().contains("Private guides"));
        assert!(!updated.to_string().contains("private-config"));
        assert!(updated["removable"]
            .as_array()
            .unwrap()
            .contains(&json!("my.guide")));
        let next = Uuid::parse_str(updated["ticket"].as_str().unwrap()).unwrap();
        assert_ne!(next, ticket);
        let saved = fs::read_to_string(path).unwrap();
        let raw: toml::Table = toml::from_str(&saved).unwrap();
        assert_eq!(
            fs::canonicalize(raw["references"]["my.guide"].as_str().unwrap()).unwrap(),
            source.canonicalize().unwrap()
        );
        assert!(app
            .add_global_reference_with(&key, Some(id), ticket, "again".into(), |_| panic!(
                "stale dialog"
            ))
            .await
            .is_err());
        let picked = app
            .pick_local_reference_with(
                &key,
                Some(id),
                "my.guide".into(),
                Some(opencode_integrations::config::ConfigScope::Global),
                false,
                |_, reply| reply(Some(FilePath::Path(source.join("kept.txt")))),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(serde_json::to_value(picked).unwrap()["data"], "kept");
        app.remove_global_reference(&key, Some(id), next, "my.guide".into())
            .await
            .unwrap();
        let saved = fs::read_to_string(path).unwrap();
        assert!(!saved.contains("my.guide"));
        if let Some(prev) = original {
            for comment in prev.split('#').skip(1).map(|s| s.lines().next().unwrap()) {
                assert!(saved.contains(comment));
            }
            assert!(saved.contains("other"));
        }
        assert_eq!(app.bootstrap().await.unwrap().session.unwrap().id, id);
        assert_eq!(fs::read_to_string(source.join("kept.txt")).unwrap(), "kept");
    }
    assert_eq!(fixture.read_workspace_file("opencode.toml"), project);
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn reference_management_cannot_replay_a_draft_chat_or_document_or_overwrite_config_drift() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (_dir, source) = selected();
    let (app, _) = start_runtime(&fixture).await;
    let key = app.begin_new_thread().await.unwrap().workspace_path;
    let path = &fixture.paths.global_config;
    fs::create_dir_all(&fixture.paths.global_config_dir).unwrap();
    for action in 0..6 {
        fs::write(path, "# before\n").unwrap();
        app.begin_new_thread().await.unwrap();
        let session = if action == 1 {
            Some(app.new_session().await.unwrap().session.id)
        } else {
            None
        };
        let ticket = review(&app, &key, session).await;
        let (send, got) = tokio::sync::oneshot::channel();
        let picker = app.clone();
        let here = key.clone();
        let pending = tokio::spawn(async move {
            picker
                .add_global_reference_with(&here, session, ticket, "notes".into(), move |reply| {
                    let _ = send.send(reply);
                })
                .await
        });
        let reply = got.await.unwrap();
        assert!(app.get_reference_management(&key, session).await.is_err());
        assert!(app
            .pick_local_context_with(&key, session, false, |_| panic!("two pickers"))
            .await
            .is_err());
        match action {
            0 => {
                app.begin_new_thread().await.unwrap();
            }
            1 => {
                app.new_session().await.unwrap();
                app.load_session(&session.unwrap().to_string())
                    .await
                    .unwrap();
            }
            2 => app.disconnect_reviews(false),
            3 => fs::write(path, "# changed\n").unwrap(),
            4 => fs::write(
                &fixture.paths.project_config,
                "[references]\nnotes='./other'\n",
            )
            .unwrap(),
            _ => {
                let other = fixture.paths.global_config_dir.join("replacement");
                fs::write(&other, "# before\n").unwrap();
                fs::rename(&other, path).unwrap();
            }
        }
        let before = fs::read_to_string(path).unwrap();
        reply(Some(FilePath::Path(source.clone())));
        let error = pending.await.unwrap().err().unwrap();
        if action < 3 {
            assert!(error.contains("active chat changed"));
        } else {
            assert_eq!(error, CHANGED);
        }
        assert_eq!(fs::read_to_string(path).unwrap(), before);
        write_project_config(&fixture.workspace);
    }
    let old = review(&app, &key, None).await;
    let newer = review(&app, &key, None).await;
    assert_ne!(old, newer);
    assert_eq!(
        app.add_global_reference_with(&key, None, old, "notes".into(), |_| panic!("old ticket"))
            .await
            .err()
            .unwrap(),
        CHANGED
    );
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn reference_management_refuses_links_hidden_credentials_and_denied_folders() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (_dir, source) = selected();
    let (app, _) = start_runtime(&fixture).await;
    let key = app.begin_new_thread().await.unwrap().workspace_path;
    let path = &fixture.paths.global_config;
    fs::create_dir_all(&fixture.paths.global_config_dir).unwrap();
    let hidden = source.join(".private");
    let credentials = source.join("desktop-test-key");
    fs::create_dir_all(hidden.join("visible")).unwrap();
    fs::create_dir_all(&credentials).unwrap();
    let denied = source.join("denied");
    fs::create_dir_all(&denied).unwrap();
    let before = "[permissions]\nread={'**/denied'='deny'}\n";
    fs::write(path, before).unwrap();
    let ticket = review(&app, &key, None).await;
    let mut bad = vec![
        FilePath::Path(hidden.join("visible")),
        FilePath::Path(hidden),
        FilePath::Path(credentials),
        FilePath::Path(denied),
        FilePath::Path(PathBuf::from(".")),
        FilePath::Path(source.join("kept.txt")),
        FilePath::Url(tauri::Url::from_directory_path(&source).unwrap()),
    ];
    #[cfg(unix)]
    {
        let alias = source.join("alias");
        std::os::unix::fs::symlink(&source, &alias).unwrap();
        bad.push(FilePath::Path(alias));
    }
    bad.push(FilePath::Path(source.join("gone")));
    for item in bad {
        let error = app
            .add_global_reference_with(&key, None, ticket, "guides".into(), |send| send(Some(item)))
            .await
            .err()
            .unwrap();
        assert_eq!(error, FOLDER);
        assert_eq!(fs::read_to_string(path).unwrap(), before);
    }
    assert_eq!(
        app.add_global_reference_with(&key, None, ticket, "desktop-test-key".into(), |send| send(
            Some(FilePath::Path(source.clone()))
        ))
        .await
        .err()
        .unwrap(),
        FOLDER
    );
    let link = path.with_file_name("sensitive");
    fs::hard_link(path, &link).unwrap();
    assert!(app.get_reference_management(&key, None).await.is_err());
    fs::remove_file(path).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&link, path).unwrap();
        assert!(app.get_reference_management(&key, None).await.is_err());
        fs::remove_file(path).unwrap();
    }
    fs::write(path, "[bad\nsecret='private'\n").unwrap();
    assert!(!app
        .get_reference_management(&key, None)
        .await
        .err()
        .unwrap()
        .contains("private"));
    assert_eq!(fs::read_to_string(link).unwrap(), before);
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[test]
fn reference_management_commit_rechecks_folder_and_both_configs_after_staging() {
    use crate::settings::references::Prepared;
    use opencode_core::agent::AllowAllPermissionRequester;
    use opencode_tui::reference::{ReferenceDocument, ReferenceFolder};
    let fixture = WorkspaceFixture::new("http://127.0.0.1:12345/");
    let path = &fixture.paths.global_config;
    fs::create_dir_all(&fixture.paths.global_config_dir).unwrap();
    let live = Arc::new(AllowAllPermissionRequester);
    for action in 0..3 {
        write_project_config(&fixture.workspace);
        fs::write(path, "# before\n").unwrap();
        let (_dir, source) = selected();
        let folder = ReferenceFolder::capture(&source).unwrap();
        let version = ReferenceDocument::load(&fixture.paths).unwrap().version();
        let ready = Prepared::new(
            &fixture.paths,
            live.clone(),
            version,
            "notes".into(),
            Some(folder),
        )
        .unwrap();
        match action {
            0 => {
                fs::rename(&source, source.with_file_name("moved")).unwrap();
                fs::create_dir(&source).unwrap();
            }
            1 => fs::write(path, "# new value\n").unwrap(),
            _ => fs::write(&fixture.paths.project_config, "# new project\n").unwrap(),
        }
        let before = fs::read_to_string(path).unwrap();
        let error = ready.commit(&fixture.paths, live.clone()).err().unwrap();
        assert_eq!(error, if action == 0 { FOLDER } else { CHANGED });
        assert_eq!(fs::read_to_string(path).unwrap(), before);
        assert_eq!(
            fs::read_dir(&fixture.paths.global_config_dir)
                .unwrap()
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn reference_management_requires_removable_names_to_have_been_shown_without_keys() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = &fixture.paths.global_config;
    fs::create_dir_all(&fixture.paths.global_config_dir).unwrap();
    let text="[references]\ndesktop-test-key='./other'\nguide={path='./help',description='note desktop-test-key'}\n";
    fs::write(path, text).unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let key = app.begin_new_thread().await.unwrap().workspace_path;
    let list = serde_json::to_value(app.list_local_references(&key, None).await.unwrap()).unwrap();
    assert_eq!(
        list,
        json!({"references":[{"name":"guide","description":null,"scope":"global"}],"omitted":0})
    );
    let result =
        serde_json::to_value(app.get_reference_management(&key, None).await.unwrap()).unwrap();
    assert!(!result.to_string().contains("desktop-test-key"));
    assert_eq!(result["removable"], json!(["guide"]));
    let ticket = Uuid::parse_str(result["ticket"].as_str().unwrap()).unwrap();
    // Rotate the key, making the name harmless again. The original
    // review did not display it and cannot authorize its removal.
    fixture
        .paths
        .auth_store()
        .save_api_key("anthropic", "replacement-test-key")
        .unwrap();
    assert_eq!(
        app.remove_global_reference(&key, None, ticket, "desktop-test-key".into())
            .await
            .err()
            .unwrap(),
        CHANGED
    );
    let next = review(&app, &key, None).await;
    fixture.seed_auth();
    assert_eq!(
        app.remove_global_reference(&key, None, next, "desktop-test-key".into())
            .await
            .err()
            .unwrap(),
        CHANGED
    );
    assert_eq!(fs::read_to_string(path).unwrap(), text);
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[test]
fn reference_management_uses_the_shared_writer_lock_and_rechecks_a_staged_name() {
    use crate::settings::references::{Prepared, FAILED};
    use opencode_core::agent::AllowAllPermissionRequester;
    use opencode_tui::reference::{ReferenceDocument, ReferenceFolder};
    let fixture = WorkspaceFixture::new("http://127.0.0.1:12345/");
    let paths = &fixture.paths;
    let (_dir, source) = selected();
    let live = Arc::new(AllowAllPermissionRequester);
    let path = &paths.global_config;
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    fs::write(path, "# before\n").unwrap();
    let prepare = || {
        Prepared::new(
            paths,
            live.clone(),
            ReferenceDocument::load(paths).unwrap().version(),
            "docs".into(),
            Some(ReferenceFolder::capture(&source).unwrap()),
        )
        .unwrap()
    };

    let ready = prepare();
    let lock = paths.global_config_dir.join(".tui-default-model.lock");
    let mut options = fs::File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let pin = options
        .create_new(true)
        .write(true)
        .read(true)
        .open(&lock)
        .unwrap();
    pin.try_lock().unwrap();
    assert_eq!(ready.commit(paths, live.clone()).err(), Some(FAILED));
    assert_eq!(fs::read_to_string(path).unwrap(), "# before\n");
    pin.unlock().unwrap();
    drop(pin);

    let first = prepare();
    let stale = prepare();
    let doc = first.commit(paths, live.clone()).unwrap();
    assert!(doc.catalog().can_remove("docs"));
    let after = fs::read(path).unwrap();
    assert_eq!(stale.commit(paths, live.clone()).err(), Some(CHANGED));
    assert_eq!(fs::read(path).unwrap(), after);
    let removal = Prepared::new(paths, live.clone(), doc.version(), "docs".into(), None).unwrap();
    let replaced = paths.global_config_dir.join("other");
    fs::write(&replaced, &after).unwrap();
    fs::rename(&replaced, path).unwrap();
    assert_eq!(removal.commit(paths, live).err(), Some(CHANGED));
    assert_eq!(fs::read(path).unwrap(), after);
}

#[cfg(unix)]
#[test]
fn reference_management_drops_a_staged_edit_without_cleaning_a_substituted_parent() {
    use crate::settings::references::Prepared;
    use opencode_core::agent::AllowAllPermissionRequester;
    use opencode_tui::reference::{ReferenceDocument, ReferenceFolder};
    let fixture = WorkspaceFixture::new("http://127.0.0.1:12345/");
    let paths = &fixture.paths;
    let (_dir, source) = selected();
    let live = Arc::new(AllowAllPermissionRequester);
    let root = &paths.global_config_dir;
    fs::create_dir_all(root).unwrap();
    let version = ReferenceDocument::load(paths).unwrap().version();
    let files = || {
        fs::read_dir(root)
            .unwrap()
            .map(|x| x.unwrap().file_name())
            .collect::<Vec<_>>()
    };
    let initial = files();
    let ready = Prepared::new(
        paths,
        live.clone(),
        version,
        "docs".into(),
        Some(ReferenceFolder::capture(&source).unwrap()),
    )
    .unwrap();
    let staged = files().into_iter().find(|f| !initial.contains(f)).unwrap();
    fs::rename(root, root.with_file_name("moved")).unwrap();
    fs::create_dir(root).unwrap();
    let other = root.join(staged);
    fs::write(&other, "unrelated").unwrap();
    assert_eq!(ready.commit(paths, live).err(), Some(CHANGED));
    assert_eq!(fs::read_to_string(other).unwrap(), "unrelated");
    assert!(!paths.global_config.exists());
}
