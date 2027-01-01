use super::*;
use crate::runtime::{ConfigPaths, PermissionMode, RuntimeOptions};
use opencode_core::PermissionEffect;
use std::fs;

struct Fixture {
    _tmp: tempfile::TempDir,
    runtime: Runtime,
    row: SessionRecord,
    runner: AgentRunner,
}
impl Fixture {
    async fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("project");
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(
            workspace.join("src/demo.rs"),
            "unit line\nstruct Example;\n",
        )
        .unwrap();
        fs::write(workspace.join("src/next.txt"), "other\n").unwrap();
        let catalog = tmp.path().join("catalog.toml");
        fs::write(
            &catalog,
            r#"[[providers]]
id="anthropic"
kind="anthropic"
base_url="http://127.0.0.1:9"
api_key_env="TRUONGCODE_LOOKUP_TEST_ONLY"

[[models]]
id="fixture"
provider="anthropic"
context_window=8192
max_output=256
input_cost_per_mtok=1.0
output_cost_per_mtok=1.0
"#,
        )
        .unwrap();
        let paths = ConfigPaths::from_roots(
            tmp.path().join("config"),
            tmp.path().join("data"),
            &workspace,
        )
        .with_model_catalog(catalog);
        paths
            .auth_store()
            .save_api_key("anthropic", "local-lookup-test-value")
            .unwrap();
        fs::write(
            workspace.join("opencode.toml"),
            "default_model = \"fixture\"\n",
        )
        .unwrap();
        let runtime = Runtime::build(
            RuntimeOptions::new(workspace)
                .with_paths(paths)
                .with_state_root(tmp.path().join("state"))
                .with_permission_mode(PermissionMode::Interactive),
        )
        .await
        .unwrap();
        let row = runtime.create_session().unwrap();
        let runner = runtime.runner_for(&row);
        Self {
            _tmp: tmp,
            runtime,
            row,
            runner,
        }
    }
    fn prepare(&self, input: &str) -> Result<LookupReview, &'static str> {
        self.runtime
            .review_side_lookup(&self.runner, &self.row, None, Proposal::parse(input)?)
    }
}
const READ: &str = r#"{"kind":"read","target":"src/demo.rs","offset":2}"#;

#[test]
fn closed_lookup_grammar_rejects_unreviewed_options_and_unsafe_urls() {
    for bad in [
        r#"{"kind":"bash","target":"dir"}"#,
        r#"{"kind":"edit","target":"src/demo.rs"}"#,
        r#"{"kind":"read","target":"history://search"}"#,
        r#"{"kind":"read","target":"src/demo.rs","hidden":true}"#,
        r#"{"kind":"list","target":"." ,"pattern":"unexpected"}"#,
        r#"{"kind":"glob","target":"."}"#,
        r#"{"kind":"grep","target":"src","pattern":"x\nsecond"}"#,
        r#"{"kind":"webfetch","target":"file:///tmp/x"}"#,
        r#"{"kind":"webfetch","target":"https://u:p@example.invalid/"}"#,
        r#"{"kind":"webfetch","target":"https://example.invalid/#x"}"#,
        r#"{"kind":"read","target":"a","target":"b"}"#,
        r#"{"kind":"read","target":"x","offset":0}"#,
    ] {
        assert!(Proposal::parse(bad).is_err(), "{bad}")
    }
}

#[tokio::test]
async fn read_search_and_list_use_current_review_once_without_any_chat_messages() {
    let f = Fixture::new().await;
    for (request, expected) in [
        (READ, "Example"),
        (r#"{"kind":"list","target":"src"}"#, "demo.rs"),
        (
            r#"{"kind":"glob","target":".","pattern":"**/*.rs"}"#,
            "demo.rs",
        ),
        (
            r#"{"kind":"grep","target":"src","pattern":"struct Example"}"#,
            "Example",
        ),
    ] {
        let review = f.prepare(request).unwrap();
        assert!(review.description().contains("Resolved: "));
        assert!(!review.scope.permit.used.load(Ordering::Acquire));
        assert!(review.ctx.ensure_writable().is_err());
        let result = review.execute().await.unwrap();
        assert!(result.current());
        assert!(result.body().contains(expected));
        assert!(!result.body().contains(&f.row.workspace_path));
        assert!(review.execute().await.is_err());
    }
    assert!(f
        .runtime
        .repository
        .load_messages(f.row.id)
        .unwrap()
        .is_empty());
    assert_eq!(
        f.runtime.repository.get_session(f.row.id).unwrap().unwrap(),
        f.row
    );
}

#[tokio::test]
async fn file_and_directory_lookups_pin_the_same_resolved_parent_and_detect_replacement() {
    let f = Fixture::new().await;
    let root = &f.runner.config().workspace_root;
    let src = root.join("src");
    let canonical = fs::canonicalize(&src).unwrap();
    let ordinary = crate::runtime::strip_verbatim_prefix(canonical.clone());
    let expected = WorkspaceDirectory::open(&ordinary).unwrap();
    let file = f.prepare(READ).unwrap();
    let directory = f.prepare(r#"{"kind":"list","target":"src"}"#).unwrap();
    for review in [&file, &directory] {
        assert!(review.scope.target.as_ref() == Some(&expected));
        assert!(review.current());
        assert!(review.description().contains(&normalize_path(&canonical)));
    }
    assert_eq!(
        &*file.scope.permit.target,
        &normalize_path(&src.join("demo.rs"))
    );
    fs::rename(&src, root.join("older")).unwrap();
    fs::create_dir(&src).unwrap();
    fs::write(src.join("demo.rs"), "replacement").unwrap();
    for review in [&file, &directory] {
        assert!(!review.current());
        assert!(review.execute().await.is_err());
        assert!(!review.scope.permit.used.load(Ordering::Acquire));
    }
}

#[tokio::test]
async fn current_policy_and_folder_bind_the_decision_and_the_reviewed_result() {
    let f = Fixture::new().await;
    let evidence = f.prepare(READ).unwrap().execute().await.unwrap();
    let stale = f.prepare(READ).unwrap();
    let repo = &f.runtime.repository;
    repo.upsert_approval(
        &f.row.workspace_path,
        PermissionAction::Read,
        "*",
        PermissionEffect::Deny,
    )
    .unwrap();
    assert!(!evidence.current());
    assert!(stale.execute().await.is_err());
    assert!(f.prepare(READ).is_err());
    let f = Fixture::new().await;
    let stale = f.prepare(READ).unwrap();
    let db = &f.runtime.repository;
    assert!(db
        .set_manual_directory(f.row.id, &f.row.workspace_path, "src")
        .unwrap());
    assert!(stale.execute().await.is_err());
    let local = f.prepare(r#"{"kind":"read","target":"demo.rs"}"#).unwrap();
    assert!(local.execute().await.unwrap().body().contains("Example"));
    let review = f.prepare(r#"{"kind":"list","target":"."}"#).unwrap();
    db.set_session_archived(f.row.id, true).unwrap();
    assert!(review.execute().await.is_err());
}

#[tokio::test]
async fn outside_stale_protected_and_denied_sources_never_enter_a_result() {
    let f = Fixture::new().await;
    let root = &f.runtime.workspace_root;
    assert!(f
        .prepare(r#"{"kind":"read","target":"../catalog.toml"}"#)
        .is_err());
    assert!(f
        .prepare(r#"{"kind":"grep","target":"src","pattern":"local-lookup-test-value"}"#)
        .is_err());
    fs::write(
        root.join("src/auth.rs"),
        "Authorization: definitely-private",
    )
    .unwrap();
    assert!(f
        .prepare(r#"{"kind":"read","target":"src/auth.rs"}"#)
        .unwrap()
        .execute()
        .await
        .is_err());
    let old = f.prepare(READ).unwrap();
    fs::rename(root.join("src"), root.join("prev")).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/demo.rs"), "replacement").unwrap();
    assert!(old.execute().await.is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.parent().unwrap(), root.join("other")).unwrap();
        assert!(f
            .prepare(r#"{"kind":"read","target":"other/catalog.toml"}"#)
            .is_err());
    }
    let review = f.prepare(READ).unwrap();
    f.runner.cancel();
    assert!(review.execute().await.is_err());
}
#[tokio::test]
async fn browse_needs_a_separate_decision_and_does_not_follow_a_redirect() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    let f = Fixture::new().await;
    let server = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    let make = |resource: &str| {
        f.prepare(&json!({"kind":"webfetch","target":format!("{base}/{resource}")}).to_string())
            .unwrap()
    };
    let ok = make("start");
    let redirect = make("elsewhere");
    assert!(ok.description().contains(&format!("{base}/start")));
    assert!(
        tokio::time::timeout(Duration::from_millis(25), server.accept())
            .await
            .is_err()
    );
    let mock = tokio::spawn(async move {
        for (route,reply) in [
            ("/start","HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 11\r\nconnection: close\r\n\r\nhello world"),
            ("/elsewhere","HTTP/1.1 302 Found\r\nlocation: /other\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
        ]{
            let(mut client,_)=server.accept().await.unwrap();
            let mut bytes=vec![0u8;4096];
            let mut size=0;
            while !bytes[..size].windows(4).any(|line|line==b"\r\n\r\n"){
                let n=client.read(&mut bytes[size..]).await.unwrap();
                assert_ne!(n,0);
                size+=n;
            }
            let header=std::str::from_utf8(&bytes[..size]).unwrap();
            assert!(header.starts_with(&format!("GET {route} HTTP/")));
            assert!(!header.contains("local-lookup-test-value"));
            client.write_all(reply.as_bytes()).await.unwrap();
            client.shutdown().await.unwrap();
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(120), server.accept())
                .await
                .is_err()
        );
    });
    assert!(ok.execute().await.unwrap().body().contains("hello world"));
    assert!(ok.execute().await.is_err());
    assert!(redirect.execute().await.is_err());
    tokio::time::timeout(Duration::from_secs(3), mock)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn newly_denied_descendants_retire_reviewed_search_results() {
    let f = Fixture::new().await;
    let query = r#"{"kind":"glob","target":"src","pattern":"*.rs"}"#;
    let saved = f.prepare(query).unwrap().execute().await.unwrap();
    assert!(saved.body().contains("demo.rs"));
    f.runtime
        .permission_engine
        .add_rule(opencode_core::PermissionRule {
            action: PermissionAction::Read,
            pattern: "**/demo.rs".into(),
            effect: PermissionEffect::Deny,
            scope: opencode_core::PermissionScope::Project,
        })
        .unwrap();
    assert!(!saved.current());
    let current = f.prepare(query).unwrap().execute().await;
    if let Ok(result) = current {
        assert!(!result.body().contains("demo.rs"))
    }
    assert!(f.prepare(READ).is_err());
}
