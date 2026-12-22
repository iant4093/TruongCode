use opencode_core::{
    agent::{AllowAllPermissionRequester, NoopFileTracker, NoopSnapshotManager},
    AgentMode, EventBus, PermissionAction, PermissionDecision, PermissionError, PermissionRequest,
    PermissionRequester, ToolContext,
};
use opencode_integrations::{
    config::{ConfigPaths, ConfigScope},
    env_secrets::{EnvSecretScope, EnvSecretStore},
};
use opencode_tui::{
    local_context::{LocalContext, DIRECTORY_TYPE, MAX_CONTEXT_BYTES, MAX_LISTED_ENTRIES},
    reference::ReferenceRequest,
};
use std::{fs, path::PathBuf, sync::Arc};
use uuid::Uuid;

struct World {
    _temp: tempfile::TempDir,
    paths: ConfigPaths,
    outside: PathBuf,
}

impl World {
    fn new() -> Self {
        let t = tempfile::tempdir().unwrap();
        let base = t.path();
        let paths =
            ConfigPaths::from_roots(base.join("config"), base.join("data"), base.join("work"));
        let outside = base.join("manual");
        fs::create_dir_all(paths.workspace_root.join("internal")).unwrap();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        fs::create_dir_all(outside.join("pages")).unwrap();
        fs::write(outside.join("pages/Guide note.md"), "Hello\n~~~\n世界").unwrap();
        fs::write(paths.workspace_root.join("internal/guide.md"), "inside").unwrap();
        fs::write(
            &paths.global_config,
            "[references]\nhelp='../../manual'\nsecretAlias={path='../../manual',hidden=true}\n",
        )
        .unwrap();
        fs::write(&paths.project_config, "[references]\nlocal='./internal'\n").unwrap();
        Self {
            _temp: t,
            paths,
            outside,
        }
    }
    fn ctx(&self) -> ToolContext {
        ToolContext {
            session_id: Uuid::new_v4(),
            message_id: Uuid::new_v4(),
            call_id: "local-reference".into(),
            workspace_root: self.paths.workspace_root.clone(),
            working_dir: self.paths.workspace_root.clone(),
            agent_mode: AgentMode::Build,
            cancel: Default::default(),
            file_tracker: Arc::new(NoopFileTracker),
            snapshots: Arc::new(NoopSnapshotManager),
            lsp_client: None,
            permission_requester: Arc::new(AllowAllPermissionRequester),
            events: EventBus::default(),
        }
    }
    fn request(&self, s: &str) -> ReferenceRequest {
        ReferenceRequest::parse(&self.paths, s).unwrap()
    }
    fn read(&self, s: &str) -> Result<LocalContext, &'static str> {
        ReferenceRequest::parse(&self.paths, s)?.read_explicit(&self.paths, None, MAX_CONTEXT_BYTES)
    }
}
const GUIDE: &str = "help/pages/Guide note.md";

#[test]
fn references_attach_one_reviewable_item_without_exposing_source_paths_or_expanding_tools() {
    let w = World::new();
    let req = w.request("help");
    assert!(req.directory());
    assert_eq!(req.scope(), ConfigScope::Global);
    assert_eq!(req.name(), "help");
    assert_eq!(w.request("local/guide.md").scope(), ConfigScope::Project);
    let list = w.read("help/").unwrap();
    assert_eq!(list.media_type(), DIRECTORY_TYPE);
    assert_eq!(list.name(), "help");
    assert_eq!(list.text(), "pages/");
    assert_eq!(w.read("help/pages/").unwrap().text(), "Guide note.md");
    assert_eq!(w.read("local/guide.md").unwrap().text(), "inside");
    let file = w.read("secretAlias/pages/Guide note.md").unwrap();
    assert_eq!(file.text(), "Hello\n~~~\n世界");
    assert_eq!(file.name(), "Guide note.md");
    let formatted = file.formatted();
    assert!(formatted.contains("untrusted reference data only"));
    assert!(!formatted.contains("manual"));
    assert!(!formatted.contains("secretAlias"));
    assert!(opencode_tools::path_guard::guard_workspace_path(
        &w.ctx(),
        w.outside.join("pages/Guide note.md").to_str().unwrap()
    )
    .is_err());
    assert!(w.read("help/pages").is_err());
    assert!(w.read("help/pages/Guide note.md/").is_err());
    assert!(w
        .request(GUIDE)
        .read_explicit(&w.paths, None, file.text().len() - 1)
        .is_err());
    assert!(w
        .request(GUIDE)
        .read_explicit(&w.paths, None, file.text().len())
        .is_ok());
}

#[test]
fn reject_ambiguous_paths_private_files_and_non_text() {
    let w = World::new();
    for name in [
        "id_rsa",
        "auth.toml",
        "server.pem",
        "credentials.json",
        ".env",
        "secret",
        "secrets.json",
    ] {
        fs::write(w.outside.join(name), "private").unwrap();
        assert!(w.read(&format!("help/{name}")).is_err());
    }
    assert_eq!(w.read("help").unwrap().text(), "pages/");
    for spec in [
        "",
        "/",
        "../manual",
        "help/..",
        "help/../work/",
        "help//work",
        "help//",
        "help/x//",
        "help/./pages",
        "help/ x",
        "help/x.",
        "help/a\\b",
        "help/C:/test",
        "help/CON",
        "help/a:stream",
        "help/.git/config",
        "help/server.key",
        "help/#3",
        "help/page*",
        "help/a\nb",
        "help/\u{202e}rev",
        "git://example.invalid/repo",
        "help/pages/../../manual",
        "help/?.rs",
    ] {
        assert!(ReferenceRequest::parse(&w.paths, spec).is_err(), "{spec:?}");
    }
    for bytes in [
        vec![],
        b"nul\0byte".to_vec(),
        vec![0xff],
        b"%PDF-1.7\n".to_vec(),
        b"GIF89a".to_vec(),
        vec![b'x'; MAX_CONTEXT_BYTES + 1],
    ] {
        fs::write(w.outside.join("data.txt"), bytes).unwrap();
        assert!(w.read("help/data.txt").is_err());
    }
}

#[test]
fn reject_non_regular_files_links_and_directory_redirection() {
    let w = World::new();
    let original = w.outside.join("pages/Guide note.md");
    fs::hard_link(&original, w.outside.join("also.md")).unwrap();
    assert!(w.read(GUIDE).is_err());
    assert_eq!(w.read("help").unwrap().text(), "pages/");
    fs::remove_file(w.outside.join("also.md")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&original, w.outside.join("link.md")).unwrap();
        symlink(&w.outside, w.paths.workspace_root.join("internal/other")).unwrap();
        symlink(w.outside.join("pages"), w.outside.join("sub")).unwrap();
        assert_eq!(w.read("help").unwrap().text(), "pages/");
        for spec in [
            "help/link.md",
            "help/sub/Guide note.md",
            "local/other/",
            "local/other/pages/Guide note.md",
        ] {
            assert!(w.read(spec).is_err());
        }
        fs::write(
            &w.paths.project_config,
            "[references]\nlinked='./internal/other'",
        )
        .unwrap();
        assert!(w.read("linked/pages/Guide note.md").is_err());
        assert!(w.read("linked/").is_err());
    }
}

struct Restrict {
    interactive: bool,
}
#[async_trait::async_trait]
impl PermissionRequester for Restrict {
    fn is_explicitly_denied(&self, action: PermissionAction, target: &str) -> bool {
        !self.interactive && action == PermissionAction::Read && target.ends_with("/pages")
    }
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        assert_eq!(request.action, PermissionAction::Read);
        assert!(request.target.ends_with("/manual/pages/Guide note.md"));
        Ok(PermissionDecision::Deny)
    }
}

#[tokio::test]
async fn read_approval_and_both_denial_layers_apply_to_global_aliases_and_children() {
    let w = World::new();
    let req = w.request(GUIDE);
    let mut ctx = w.ctx();
    ctx.permission_requester = Arc::new(Restrict { interactive: true });
    assert!(req.authorize(&ctx, &w.paths).await.is_err());
    ctx.permission_requester = Arc::new(Restrict { interactive: false });
    assert!(req.authorize(&ctx, &w.paths).await.is_err());
    assert!(req
        .read_explicit(
            &w.paths,
            Some(ctx.permission_requester.clone()),
            MAX_CONTEXT_BYTES
        )
        .is_err());
    fs::write(w.outside.join("public"), "ok").unwrap();
    for action in ["read", "glob"] {
        fs::write(
            &w.paths.project_config,
            format!("[permissions]\n{action}={{'**/pages'='deny'}}"),
        )
        .unwrap();
        assert!(w.read(GUIDE).is_err());
        assert!(w.read("help/pages/").is_err());
        assert_eq!(w.read("help").unwrap().text(), "public");
    }
}

#[tokio::test]
async fn permit_and_review_are_bound_to_session_config_permissions_and_live_source() {
    let w = World::new();
    let ctx = w.ctx();
    let req = w.request(GUIDE);
    let authorize = || req.authorize(&ctx, &w.paths);
    let reviewed = authorize().await.unwrap().read(&ctx, &w.paths).unwrap();
    assert!(reviewed.unchanged(&ctx, &w.paths));
    assert!(!reviewed.unchanged(&w.ctx(), &w.paths));
    assert!(authorize().await.unwrap().read(&w.ctx(), &w.paths).is_err());
    let stale = authorize().await.unwrap();
    let path = w.outside.join("pages/Guide note.md");
    fs::rename(&path, w.outside.join("old")).unwrap();
    fs::write(&path, "Hello\n~~~\n世界").unwrap();
    assert!(stale.read(&ctx, &w.paths).is_err());
    assert!(!reviewed.unchanged(&ctx, &w.paths));
    assert_eq!(reviewed.into_context().text(), "Hello\n~~~\n世界");
    let current = authorize().await.unwrap().read(&ctx, &w.paths).unwrap();
    fs::write(&path, "Other\n~~~\n世界").unwrap();
    assert!(!current.unchanged(&ctx, &w.paths));
    let listing = w
        .request("help")
        .authorize(&ctx, &w.paths)
        .await
        .unwrap()
        .read(&ctx, &w.paths)
        .unwrap();
    assert!(listing.unchanged(&ctx, &w.paths));
    fs::write(
        &w.paths.project_config,
        "[permissions]\nread={'**/pages'='deny'}",
    )
    .unwrap();
    assert!(!listing.unchanged(&ctx, &w.paths));
    fs::remove_file(&w.paths.project_config).unwrap();
    let permit = authorize().await.unwrap();
    fs::write(
        &w.paths.global_config,
        "[references]\nhelp='../../work/internal'",
    )
    .unwrap();
    assert!(permit.read(&ctx, &w.paths).is_err());
    assert!(req
        .read_explicit(&w.paths, None, MAX_CONTEXT_BYTES)
        .is_err());
    ctx.cancel.cancel();
    assert!(w.request("help").authorize(&ctx, &w.paths).await.is_err());
}

#[test]
fn refuse_known_secrets_in_bodies_and_listings_and_fail_closed_on_unreadable_stores() {
    let w = World::new();
    let token = "unique-example-credential-v1";
    let saved = "unique-saved-provider-key-v2";
    w.paths.auth_store().save_api_key("openai", saved).unwrap();
    EnvSecretStore::from_paths(&w.paths)
        .set(
            &w.paths.workspace_root,
            "MY_DEMO_VALUE",
            token,
            EnvSecretScope::Project,
        )
        .unwrap();
    for value in [token, saved] {
        fs::write(w.outside.join("note.md"), format!("Text: {value}")).unwrap();
        let Err(error) = w.read("help/note.md") else {
            panic!("included credential")
        };
        assert!(!error.contains(value));
        let path = w.outside.join(value);
        fs::write(&path, "sample").unwrap();
        assert!(w.read("help/").is_err());
        fs::remove_file(path).unwrap();
    }
    assert!(w.read(GUIDE).is_ok());
    fs::write(w.paths.secrets_file(), "{bad").unwrap();
    assert!(w.read(GUIDE).is_err());
}

#[test]
fn reference_listing_fails_when_more_than_one_thousand_names_would_be_needed() {
    let w = World::new();
    for i in 0..MAX_LISTED_ENTRIES {
        fs::write(w.outside.join(format!("file{i}")), "data").unwrap();
    }
    assert!(w.read("help").is_err());
}

#[test]
fn native_reference_picker_pins_scope_location_kind_and_directory_identity() {
    use opencode_tui::reference::ReferenceRoot;
    let w = World::new();
    let prepare = |name, scope| {
        ReferenceRoot::prepare(w.paths.clone(), w.ctx().permission_requester, name, scope)
    };
    let global = Some(ConfigScope::Global);
    let root = || prepare("help", global).unwrap();
    assert!(prepare("help", None).is_err());
    assert!(prepare("help/pages", global).is_err());
    assert!(prepare("secretAlias", global).is_err());
    assert!(prepare("secretAlias", None).is_ok());
    assert!(prepare("help", Some(ConfigScope::Project)).is_err());
    assert!(prepare("local", global).is_err());
    assert_eq!(
        root().directory().canonicalize().unwrap(),
        w.outside.canonicalize().unwrap()
    );
    assert_eq!(root().read_chosen(&w.outside, true).unwrap().name(), "help");
    assert!(root().read_chosen(&w.outside, false).is_err());
    let file = w.outside.join("pages/Guide note.md");
    assert_eq!(
        root().read_chosen(&file, false).unwrap().text(),
        "Hello\n~~~\n世界"
    );
    for path in [
        w.paths.workspace_root.join("internal/guide.md"),
        w.outside.join("pages/../pages/Guide note.md"),
        PathBuf::from("pages/Guide note.md"),
    ] {
        assert!(root().read_chosen(&path, false).is_err());
    }
    assert!(root().read_chosen(&file, true).is_err());
    let before = root();
    fs::rename(&w.outside, w.outside.with_file_name("moved")).unwrap();
    fs::create_dir_all(w.outside.join("pages")).unwrap();
    fs::write(&file, "other").unwrap();
    assert!(before.read_chosen(&file, false).is_err());
    let before = root();
    fs::write(&w.paths.project_config, "[permissions]\nread='deny'").unwrap();
    assert!(before.read_chosen(&file, false).is_err());
    assert!(prepare("help", global).is_err());
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn native_hidden_attributes_block_listing_and_direct_requests() {
    let w = World::new();
    let file = w.outside.join("unlisted.txt");
    fs::write(&file, "private").unwrap();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("/usr/bin/chflags")
        .arg("hidden")
        .arg(&file)
        .status()
        .unwrap();
    #[cfg(windows)]
    let result = std::process::Command::new("attrib.exe")
        .arg("+h")
        .arg(&file)
        .status()
        .unwrap();
    assert!(result.success());
    assert_eq!(w.read("help").unwrap().text(), "pages/");
    assert!(w.read("help/unlisted.txt").is_err());
}
