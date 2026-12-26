use super::*;
use crate::{
    bridge::test_support::RecordingSink,
    tests::{MockProvider, WorkspaceFixture},
    workspace_files::MAX_READ_BYTES,
};
use std::fs;

struct Fixture {
    provider: MockProvider,
    project: WorkspaceFixture,
    host: Arc<AppRuntime>,
    key: String,
}

impl Fixture {
    async fn start(read: &str) -> Self {
        let provider = MockProvider::start(vec![]).await;
        let project = WorkspaceFixture::new(&provider.base_url);
        fs::create_dir_all(&project.paths().global_config_dir).unwrap();
        fs::write(
            &project.paths().global_config,
            format!("[permissions]\nread=\"{read}\"\n[lsp]\ntool=false\n"),
        )
        .unwrap();
        let host = AppRuntime::start(project.options(), Arc::new(RecordingSink::new())).await;
        let key = host.bootstrap().await.unwrap().workspace_path;
        host.new_session().await.unwrap();
        Self {
            provider,
            project,
            host,
            key,
        }
    }

    fn root(&self) -> &Path {
        self.project.workspace_root()
    }

    async fn preview(&self, path: &str, bytes: &[u8]) -> WorkspaceFileContent {
        fs::write(self.root().join(path), bytes).unwrap();
        self.host
            .read_viewer_file(path, &self.key, true)
            .await
            .unwrap()
    }

    async fn lookup(&self, id: Uuid) -> Result<Arc<Proof>, String> {
        self.host.copy_source(&*self.host.inner.lock().await, id)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copy_requires_main_preview_and_preserves_raw_bytes_without_lsp() {
    let f = Fixture::start("ask").await;
    for (name, bytes) in [
        ("blank.txt", Vec::new()),
        ("notes.txt", b"\xef\xbb\xbfhello\r\n".to_vec()),
        ("test.bin", vec![0xff, 0x00, 0x99, 0x20]),
        ("long.md", vec![b'w'; MAX_READ_BYTES + 8192]),
    ] {
        let preview = f.preview(name, &bytes).await;
        assert!(preview.outline_ticket.is_none());
        let id = preview.copy_ticket.unwrap();
        assert!(!id.is_nil());
        let source = f.lookup(id).await.unwrap();
        assert_eq!(source.path, name);
        assert_eq!(source.preview.len, bytes.len().min(MAX_READ_BYTES + 1));
        assert_eq!(source.bytes().unwrap(), bytes);
        let child = f.host.read_viewer_file(name, &f.key, false).await.unwrap();
        assert!(child.copy_ticket.is_none());
        assert!(serde_json::to_value(child)
            .unwrap()
            .get("copy_ticket")
            .is_none());
        let diagnostic = f.host.read_workspace_file(name, Some(&f.key)).await;
        if preview.binary {
            assert_eq!(
                diagnostic.unwrap_err(),
                "The reported source file is unavailable."
            );
        } else {
            assert!(diagnostic.unwrap().copy_ticket.is_none());
        }
        assert!(f
            .host
            .read_workspace_file(name, None)
            .await
            .unwrap()
            .copy_ticket
            .is_none());
    }
    f.provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copy_refuses_hidden_aliases_protected_files_and_denials() {
    let f = Fixture::start("ask").await;
    for path in [".quiet.txt", "secrets.json", "cert.pem", "id_rsa"] {
        assert!(f.preview(path, b"hidden").await.copy_ticket.is_none());
    }
    let large = f.root().join("large.txt");
    fs::File::create(large)
        .unwrap()
        .set_len((MAX_BYTES + 1) as u64)
        .unwrap();
    assert!(f
        .host
        .read_viewer_file("large.txt", &f.key, true)
        .await
        .unwrap()
        .copy_ticket
        .is_none());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("large.txt", f.root().join("alias")).unwrap();
        assert!(f
            .host
            .read_viewer_file("alias", &f.key, true)
            .await
            .unwrap()
            .copy_ticket
            .is_none());
        std::os::unix::fs::symlink("secrets.json", f.root().join("visible.json")).unwrap();
        assert!(f
            .host
            .read_viewer_file("visible.json", &f.key, true)
            .await
            .unwrap()
            .copy_ticket
            .is_none());
    }
    f.provider.shutdown().await;
    let denied = Fixture::start("deny").await;
    assert!(denied
        .preview("data.txt", b"no")
        .await
        .copy_ticket
        .is_none());
    denied.provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copy_detects_replacement_in_place_updates_and_new_read_rules() {
    let f = Fixture::start("ask").await;
    let path = f.root().join("sample.txt");
    let id = f
        .preview("sample.txt", b"before")
        .await
        .copy_ticket
        .unwrap();
    let proof = f.lookup(id).await.unwrap();
    fs::write(&path, b"inside").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(proof.modified)
        .unwrap();
    assert_eq!(proof.bytes().unwrap_err(), CHANGED);
    fs::rename(&path, f.root().join("stashed")).unwrap();
    fs::write(&path, b"before").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(proof.modified)
        .unwrap();
    assert_eq!(proof.bytes().unwrap_err(), CHANGED);
    let current = f
        .host
        .read_viewer_file("sample.txt", &f.key, true)
        .await
        .unwrap();
    let proof = f.lookup(current.copy_ticket.unwrap()).await.unwrap();
    assert_eq!(proof.bytes().unwrap(), b"before");
    fs::write(
        &f.project.paths().project_config,
        "[permissions]\nread=\"deny\"\n",
    )
    .unwrap();
    assert_eq!(proof.bytes().unwrap_err(), CHANGED);
    f.provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copy_expires_on_window_reload_chat_change_age_and_eviction() {
    let f = Fixture::start("ask").await;
    let ticket = || async { f.preview("tiny.txt", b"ok").await.copy_ticket.unwrap() };
    assert!(f.lookup(Uuid::nil()).await.is_err());
    let first = ticket().await;
    assert!(f.lookup(first).await.is_ok());
    f.host.disconnect_reviews(false);
    assert!(f.lookup(first).await.is_err());
    let second = ticket().await;
    f.host.new_session().await.unwrap();
    assert!(f.lookup(second).await.is_err());
    let before_issue = Instant::now();
    let third = ticket().await;
    {
        let mut state = f.host.inner.lock().await;
        let latest = Arc::get_mut(state.copies.0.back_mut().unwrap()).unwrap();
        // A fresh Windows VM can have less uptime than the lifetime.
        assert!(latest.expires >= before_issue + LIFETIME);
        assert!(latest.expires <= Instant::now() + LIFETIME);
        latest.expires = Instant::now();
    }
    assert!(f.lookup(third).await.is_err());
    let first = ticket().await;
    for _ in 0..MAX_TICKETS {
        ticket().await;
    }
    assert!(f.lookup(first).await.is_err());
    assert_eq!(f.host.inner.lock().await.copies.0.len(), MAX_TICKETS);
    f.provider.shutdown().await;
}

fn output_dir() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    (temp, dir)
}

#[test]
fn m4v_copy_suffix_requires_a_verified_video() {
    assert_eq!(
        suggestion("clips/Demo.M4V", crate::attachments::M4V_SAMPLE),
        ("Demo.M4V".to_owned(), "m4v".to_owned())
    );
    assert_eq!(
        suggestion("clips/Demo.M4V", b"not mpeg"),
        ("Demo.M4V.bin".to_owned(), "bin".to_owned())
    );
    assert_eq!(
        suggestion("Demo.M4V.cmd", crate::attachments::M4V_SAMPLE).1,
        "txt"
    );
}

#[test]
fn copy_keeps_safe_suffixes_and_never_proposes_a_launcher() {
    for name in [
        "Résumé.md",
        "book.PDF",
        "notes.json",
        "code.rs",
        "sample.mp4",
        "asset.png",
    ] {
        let (proposal, ext) = suggestion(name, &[]);
        assert_eq!(proposal, name);
        assert!(valid_leaf(&proposal, &ext));
    }
    for name in [
        "installer.exe",
        "app.bat",
        "look.html",
        "evil.LNK",
        "abc.js",
        "shell.ps1",
        "run.command",
        "image.svg",
        "app.app",
        "link.url",
        "script",
        "NUL",
        "doc.docm",
    ] {
        let (proposal, ext) = suggestion(name, &[]);
        assert!(matches!(ext.as_str(), "bin" | "txt"), "{name}");
        assert!(valid_leaf(&proposal, &ext), "{proposal}");
    }
    for name in [
        "x.exe",
        "ok.txt.",
        "CON.txt",
        "a/b.txt",
        "../outside.txt",
        "abc\\out.txt",
        "secret.txt",
        "pass.key.txt",
        "archive\u{202e}abc.txt",
        "file.txt:log.txt",
        "file\u{000a}.txt",
        ".hidden.txt",
        "ab?.txt",
        " .txt",
    ] {
        assert!(!valid_leaf(name, "txt"), "{name:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn save_copy_uses_native_picker_and_never_replaces_existing_data() {
    let f = Fixture::start("ask").await;
    let (_temp, dir) = output_dir();
    for (name, content) in [
        ("entry.rs", b"fn f() {}\r\n".to_vec()),
        ("blank.txt", vec![]),
        ("opaque.bin", vec![0, 255, 0, 120]),
        ("full.txt", vec![b'k'; MAX_READ_BYTES + 77]),
    ] {
        let id = f.preview(name, &content).await.copy_ticket.unwrap();
        let output = dir.join(name);
        assert!(!f.host.save_copy(id, |_, _| Ok(None)).await.unwrap());
        assert!(!output.exists());
        let pick = output.clone();
        assert!(f
            .host
            .save_copy(id, move |proposal, _| {
                assert_eq!(proposal, name);
                Ok(Some(pick))
            })
            .await
            .unwrap());
        assert_eq!(fs::read(&output).unwrap(), content);
        fs::write(&output, b"existing").unwrap();
        let pick = output.clone();
        assert_eq!(
            f.host
                .save_copy(id, move |_, _| Ok(Some(pick)))
                .await
                .unwrap_err(),
            INVALID
        );
        assert_eq!(fs::read(output).unwrap(), b"existing");
    }
    assert_eq!(fs::read_dir(dir).unwrap().count(), 4);
    f.provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn save_rechecks_unpreviewed_tail_permissions_and_document_after_dialog() {
    use std::io::{Seek, SeekFrom, Write};
    let f = Fixture::start("ask").await;
    let (_temp, dir) = output_dir();
    let file = f
        .preview("tail.txt", &vec![b'a'; MAX_READ_BYTES + 128])
        .await;
    let ticket = file.copy_ticket.unwrap();
    let source = f.root().join("tail.txt");
    let proof = f.lookup(ticket).await.unwrap();
    let before = proof.modified;
    let pick = dir.join("changed.txt");
    assert_eq!(
        f.host
            .save_copy(ticket, move |_, _| {
                let mut stream = fs::File::options().write(true).open(source).unwrap();
                stream.seek(SeekFrom::End(-1)).unwrap();
                stream.write_all(b"z").unwrap();
                stream.set_modified(before).unwrap();
                Ok(Some(pick))
            })
            .await
            .unwrap_err(),
        CHANGED
    );
    let ticket = f.preview("test.txt", b"fresh").await.copy_ticket.unwrap();
    let pick = dir.join("stale.txt");
    let window = f.host.clone();
    assert_eq!(
        f.host
            .save_copy(ticket, move |_, _| {
                window.disconnect_reviews(false);
                Ok(Some(pick))
            })
            .await
            .unwrap_err(),
        CHANGED
    );
    let ticket = f
        .preview("another.txt", b"public")
        .await
        .copy_ticket
        .unwrap();
    let config = f.project.paths().project_config.clone();
    let pick = dir.join("denied.txt");
    assert_eq!(
        f.host
            .save_copy(ticket, move |_, _| {
                fs::write(config, "[permissions]\nread=\"deny\"\n").unwrap();
                Ok(Some(pick))
            })
            .await
            .unwrap_err(),
        CHANGED
    );
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    f.provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn save_refuses_unsafe_native_names_and_linked_parents() {
    let f = Fixture::start("ask").await;
    let (_temp, dir) = output_dir();
    let ticket = f
        .preview("sample.txt", b"original")
        .await
        .copy_ticket
        .unwrap();
    // Windows canonical paths use a verbatim prefix. Joining ".." to
    // such a path would strip out the traversal before the picker even
    // returned it. Assemble the original spelling with OsString instead.
    let raw = |segment: &str| {
        let mut path = dir.as_os_str().to_os_string();
        for component in ["child", segment, "file.txt"] {
            path.push(std::path::MAIN_SEPARATOR_STR);
            path.push(component);
        }
        let path = PathBuf::from(path);
        assert!(path
            .to_str()
            .unwrap()
            .split(std::path::MAIN_SEPARATOR)
            .any(|s| s == segment));
        assert!(crate::attachments::recording::check_spelling(&path).is_err());
        path
    };
    fs::create_dir(dir.join("child")).unwrap();
    for choice in [
        PathBuf::from("relative.txt"),
        dir.join("copy.exe"),
        dir.join(".hidden.txt"),
        dir.join("secret.txt"),
        raw(".."),
        raw("."),
        dir.join("missing/new.txt"),
    ] {
        let picked = choice.clone();
        let result = f.host.save_copy(ticket, move |_, _| Ok(Some(picked))).await;
        assert_eq!(result, Err(INVALID.to_owned()), "picker choice {choice:?}");
    }
    fs::remove_dir(dir.join("child")).unwrap();
    #[cfg(unix)]
    {
        let out = dir.join("alias");
        std::os::unix::fs::symlink(&dir, &out).unwrap();
        let pick = out.join("through.txt");
        assert_eq!(
            f.host
                .save_copy(ticket, move |_, _| Ok(Some(pick)))
                .await
                .unwrap_err(),
            INVALID
        );
        fs::remove_file(out).unwrap();
    }
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    f.provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copy_dialog_stays_exclusive_after_caller_is_dropped() {
    let f = Fixture::start("ask").await;
    let ticket = f.preview("note.md", b"new").await.copy_ticket.unwrap();
    let host = f.host.clone();
    let (opened, entered) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let first = tokio::spawn(async move {
        host.save_copy(ticket, move |_, _| {
            opened.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(None)
        })
        .await
    });
    entered.await.unwrap();
    first.abort();
    assert_eq!(
        f.host
            .save_copy(ticket, |_, _| panic!("duplicate"))
            .await
            .unwrap_err(),
        BUSY
    );
    release.send(()).unwrap();
    let permit = tokio::time::timeout(Duration::from_secs(10), f.host.copy_dialog.acquire())
        .await
        .unwrap()
        .unwrap();
    drop(permit);
    assert!(!f.host.save_copy(ticket, |_, _| Ok(None)).await.unwrap());
    f.provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_copy_ipc_rejects_forged_tickets_and_other_windows() {
    use crate::tests::{invoke_ipc, mock_context_with_updater_plugin};
    use serde_json::json;
    use tauri::{test::mock_builder, Manager, WebviewWindowBuilder};
    let f = Fixture::start("ask").await;
    let file = f.preview("sample.txt", b"original").await;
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
    let action = "save_workspace_copy";
    let real = json!({"ticket":file.copy_ticket});
    assert_eq!(
        invoke_ipc(&other, action, real.clone()).unwrap_err(),
        "This command is unavailable from this window."
    );
    assert!(invoke_ipc(&main, action, json!({"ticket":"bad"})).is_err());
    assert_eq!(
        invoke_ipc(
            &main,
            action,
            json!({"ticket":Uuid::new_v4(), "destination":"ignore-me"})
        )
        .unwrap_err(),
        CHANGED
    );
    f.host.disconnect_reviews(false);
    assert_eq!(invoke_ipc(&main, action, real).unwrap_err(), CHANGED);
    f.provider.shutdown().await;
}
