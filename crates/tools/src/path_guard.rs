//! Workspace containment guard shared by built-in tools.
//!
//! Every filesystem tool resolves its path relative to [`ToolContext::working_dir`]
//! and then calls [`guard_workspace_path`]. The guard validates the *real*
//! (symlink-resolved) target: existing symlinks are followed, missing trailing
//! components are appended to the nearest existing canonical ancestor, and the
//! final canonical path must stay inside the canonical workspace root.
//!
//! A path that lexically looks inside the workspace but resolves outside (for
//! example `workspace/link -> /etc/passwd`) is rejected before any permission
//! check or filesystem access, so the permission target shown to the user can
//! never be redirected by a symlink. Dangling symlinks are rejected instead of
//! being resolved through a missing target (which could create files outside
//! the workspace).
//!
//! Tools use [`GuardedPath::canonical`] for filesystem I/O and snapshot paths
//! and [`GuardedPath::logical`] for user-facing paths, permission targets,
//! file-tracker keys and returned metadata. This keeps relative display paths
//! and existing tracker semantics intact while preventing writes through
//! symlinks that leave the workspace.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use opencode_core::tool::{ToolContext, ToolError};
use opencode_core::{normalize_path, PermissionAction, PermissionRequester};

/// A tool path after lexical resolution and workspace containment validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedPath {
    /// Lexically resolved path relative to the working directory. Used for
    /// display, permission targets, tracker keys and snapshot-relative output.
    pub logical: PathBuf,
    /// Symlink-resolved canonical path used for filesystem I/O and containment.
    pub canonical: PathBuf,
}

impl GuardedPath {
    /// Preserve the ordinary prompt for the requested spelling. A denial
    /// on an alias or ancestor can veto the request but never authorize it.
    pub async fn check_permission(
        &self,
        ctx: &ToolContext,
        action: PermissionAction,
    ) -> Result<(), ToolError> {
        self.permission_with_preview(ctx, action, None).await
    }

    /// Use the ordinary guarded read target and explain the scope when
    /// delivering the entire document, including graphics and metadata.
    pub(crate) async fn check_document_read(&self, ctx: &ToolContext) -> Result<(), ToolError> {
        self.permission_with_preview(
            ctx,PermissionAction::Read,
            Some("Send the entire PDF to the selected model for this turn, including all pages, images and metadata. The file is not saved in the chat.".into())
        ).await
    }

    /// An artifact revision persists in local session storage and can be
    /// reopened even if the original project output changes.
    pub(crate) async fn check_artifact_read(&self, ctx: &ToolContext) -> Result<(), ToolError> {
        self.permission_with_preview(
            ctx,
            PermissionAction::Read,
            Some(
                "Read for a local artifact. This chat will keep a copy of the selected text files."
                    .into(),
            ),
        )
        .await
    }

    /// Show only the model's proposed change. Keep the denial check on
    /// every alias and the normal permission target for the requested path.
    pub(crate) async fn check_edit(
        &self,
        ctx: &ToolContext,
        preview: String,
    ) -> Result<(), ToolError> {
        self.permission_with_preview(ctx, PermissionAction::Edit, Some(preview))
            .await
    }

    async fn permission_with_preview(
        &self,
        ctx: &ToolContext,
        action: PermissionAction,
        preview: Option<String>,
    ) -> Result<(), ToolError> {
        let filter = DenyFilter::new(ctx, action)?;
        if let Some((action, target)) = filter.denial(&self.logical, &self.canonical) {
            // Report an actual denied request to the CLI's denial recorder.
            // Even if the rule changed during this check, fail closed.
            ctx.check_permission(action, target.clone()).await?;
            return Err(ToolError::PermissionDenied { action, target });
        }
        ctx.check_permission_with_description(action, normalize_path(&self.logical), preview)
            .await
    }

    /// Path to record in a snapshot. Normal paths stay lexical so restore keeps
    /// the user's spelling; a final component that is a symlink is replaced by
    /// its canonical target so undo restores the real file rather than turning
    /// the link into a regular file.
    pub fn snapshot_path(&self) -> PathBuf {
        let is_symlink = fs::symlink_metadata(&self.logical)
            .map(|metadata| metadata.file_type().is_symlink())
            .unwrap_or(false);
        if is_symlink {
            self.canonical.clone()
        } else {
            self.logical.clone()
        }
    }
}

/// Non-interactive pruning of explicitly denied paths in an index or walk.
/// A match can only remove a candidate. A non-match never grants permission
/// to read, write or run a tool, or replaces workspace containment checks.
#[derive(Clone)]
pub struct DenyFilter {
    requester: Arc<dyn PermissionRequester>,
    action: PermissionAction,
    workspace: PathBuf,
    physical: PathBuf,
    working: Option<(PathBuf, PathBuf)>,
}

impl DenyFilter {
    /// Bind pruning to this workspace and requester. Glob and grep also
    /// honor read denials, including on parent directories and aliases.
    pub fn new(ctx: &ToolContext, action: PermissionAction) -> Result<Self, ToolError> {
        let mut filter = Self::for_workspace(
            ctx.permission_requester.clone(),
            action,
            &ctx.workspace_root,
        )?;
        // A session can change directory. Keep the workspace spellings
        // as well as the current folder. A missing old cwd must not
        // prevent an absolute request to recover the session.
        if ctx.working_dir != filter.workspace && ctx.working_dir != filter.physical {
            if let Ok(current) = fs::canonicalize(&ctx.working_dir) {
                if current.starts_with(&filter.physical) {
                    filter.working = Some((ctx.working_dir.clone(), current));
                }
            }
        }
        Ok(filter)
    }

    /// Bind deny checks for an explicit user selection before there is a
    /// tool session. This filter does not resolve paths or grant permission.
    pub fn for_workspace(
        requester: Arc<dyn PermissionRequester>,
        action: PermissionAction,
        workspace: &Path,
    ) -> Result<Self, ToolError> {
        Ok(Self {
            requester,
            action,
            workspace: workspace.to_owned(),
            physical: fs::canonicalize(workspace)?,
            working: None,
        })
    }

    fn denied_action(&self, target: &str) -> Option<PermissionAction> {
        if self.requester.is_explicitly_denied(self.action, target) {
            return Some(self.action);
        }
        // Searching is also a way to reveal file names and contents.
        if matches!(self.action, PermissionAction::Glob | PermissionAction::Grep)
            && self
                .requester
                .is_explicitly_denied(PermissionAction::Read, target)
        {
            return Some(PermissionAction::Read);
        }
        None
    }

    // Only a veto may use a relative spelling. Real requests and saved
    // approvals keep the original absolute target. Component boundaries
    // keep an external selection from inheriting another project's aliases.
    fn relative_denial(&self, path: &Path) -> Option<(PermissionAction, String)> {
        let relative = |logical: &Path, physical: &Path| {
            path.strip_prefix(logical)
                .or_else(|_| path.strip_prefix(physical))
                .ok()
                .filter(|suffix| !suffix.as_os_str().is_empty())
        };
        let denied = |suffix: &Path| {
            let target = normalize_path(suffix);
            self.denied_action(&target).map(|action| (action, target))
        };
        let suffix = relative(&self.workspace, &self.physical)?;
        if let Some(veto) = denied(suffix) {
            return Some(veto);
        }
        let (logical, physical) = self.working.as_ref()?;
        let local = relative(logical, physical)?;
        (local != suffix).then(|| denied(local)).flatten()
    }

    fn denied_path(&self, path: &Path) -> Option<(PermissionAction, String)> {
        let target = normalize_path(path);
        if let Some(action) = self.denied_action(&target) {
            return Some((action, target));
        }
        // Canonicalization may expose a platform prefix that users omit
        // when writing an absolute denial in configuration.
        #[cfg(windows)]
        if let Some(verbatim) = target.strip_prefix("//?/") {
            let plain = verbatim
                .strip_prefix("UNC/")
                .map_or_else(|| verbatim.to_owned(), |unc| format!("//{unc}"));
            if let Some(action) = self.denied_action(&plain) {
                return Some((action, plain));
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(plain) = target.strip_prefix("/private") {
            if ["/var", "/tmp", "/etc"]
                .iter()
                .any(|root| Path::new(plain).starts_with(root))
            {
                if let Some(action) = self.denied_action(plain) {
                    return Some((action, plain.to_owned()));
                }
            }
        }
        self.relative_denial(path)
    }

    fn ancestors(&self, path: &Path, root: &Path) -> Option<(PermissionAction, String)> {
        path.ancestors()
            .take_while(|p| *p == path || p.starts_with(root))
            .find_map(|p| self.denied_path(p))
    }

    /// Direct requests can jump into a denied directory without a walk.
    fn denial(&self, logical: &Path, canonical: &Path) -> Option<(PermissionAction, String)> {
        if let Some(denied) = self.ancestors(logical, &self.workspace) {
            return Some(denied);
        }
        if canonical != logical || self.workspace != self.physical {
            if let Some(denied) = self.ancestors(canonical, &self.physical) {
                return Some(denied);
            }
        }
        if self.workspace != self.physical {
            let alias = self
                .workspace
                .join(canonical.strip_prefix(&self.physical).ok()?);
            if alias != logical {
                return self.ancestors(&alias, &self.workspace);
            }
        }
        None
    }

    pub(crate) fn visible(&self, logical: &Path, canonical: &Path) -> bool {
        let Ok(relative) = canonical.strip_prefix(&self.physical) else {
            return false;
        };
        self.denied_path(logical).is_none()
            && (canonical == logical || self.denied_path(canonical).is_none())
            && (self.workspace == self.physical
                || logical.strip_prefix(&self.workspace) == Ok(relative)
                || self.denied_path(&self.workspace.join(relative)).is_none())
    }

    fn visible_link_target(&self, path: &Path) -> Option<PathBuf> {
        let target = fs::canonicalize(path).ok()?;
        let relative = target.strip_prefix(&self.physical).ok()?;
        if relative
            .iter()
            .any(|part| part.eq_ignore_ascii_case(std::ffi::OsStr::new(".git")))
            || self.denial(path, &target).is_some()
        {
            return None;
        }
        Some(target)
    }

    pub(crate) fn visible_link(&self, path: &Path) -> bool {
        self.visible_link_target(path).is_some()
    }

    /// Classify a listing row without making the link a traversal root.
    /// A vanished, replaced or newly denied link is no longer a candidate.
    pub(crate) fn link_is_directory(&self, path: &Path) -> Option<bool> {
        let target = self.visible_link_target(path)?;
        let meta = fs::symlink_metadata(&target).ok()?;
        if crate::file_io::linked(&meta) || !(meta.is_dir() || meta.is_file()) {
            return None;
        }
        (self.visible_link_target(path)? == target).then_some(meta.is_dir())
    }

    /// Check an already guarded target and its ancestors for an explicit
    /// denial, without answering or requesting any permissions.
    pub fn blocked(&self, target: &GuardedPath) -> bool {
        self.denial(&target.logical, &target.canonical).is_some()
    }

    /// A user can explicitly select files outside the agent workspace. Honor
    /// denied parents there too. Never use this as a tool containment guard.
    pub fn selection_blocked(&self, logical: &Path, canonical: &Path) -> bool {
        self.denial(logical, canonical).is_some()
            || [logical, canonical].into_iter().any(|path| {
                !path.starts_with(&self.workspace)
                    && !path.starts_with(&self.physical)
                    && path
                        .ancestors()
                        .skip(1)
                        .any(|parent| self.denied_path(parent).is_some())
            })
    }
}

/// Deny sensitive and device names in user-shareable paths, including
/// artifacts and reference attachments. Not a general workspace allowlist.
pub fn protected_component(component: &str) -> bool {
    let lower = component.to_ascii_lowercase();
    let base = lower.split('.').next().unwrap_or_default().trim_end();
    matches!(
        base,
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "node_modules"
            | "credentials"
            | "secrets"
            | "secret"
            | "id_rsa"
            | "id_ed25519"
            | "id_dsa"
            | "id_ecdsa"
            | "env"
    ) || base
        .strip_prefix("com")
        .or_else(|| base.strip_prefix("lpt"))
        .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))
        || matches!(
            lower.as_str(),
            "artifact.json"
                | "authorized_keys"
                | "known_hosts"
                | "desktop.ini"
                | "auth.toml"
                | "auth.json"
                | "auth.yaml"
                | "auth.yml"
                | "auth.ini"
        )
        || lower.split('.').any(|part| {
            matches!(
                part,
                "env" | "key" | "pem" | "p12" | "pfx" | "jks" | "kdbx" | "credentials" | "secrets"
            )
        })
}

/// Windows interprets these components as device names, alternate streams or
/// aliases of a different filename, even under an otherwise valid directory.
/// Test the spelling before canonicalization can open a device or network path.
#[cfg(any(windows, test))]
fn unsafe_windows_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    name.contains([':', '\\', '/', '\0'])
        || name.ends_with(['.', ' '])
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|port| {
                matches!(
                    port,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

/// Validate a Windows input spelling before probing the filesystem.
/// Callers must still check containment after resolving links.
#[cfg(windows)]
pub fn validate_windows_input(path: &Path, root: &Path) -> Result<(), ToolError> {
    use std::path::{Component, Prefix};
    let invalid = || {
        ToolError::InvalidInput(
            "Unsupported Windows path or device name inside the workspace".to_owned(),
        )
    };
    if path.has_root() && !path.is_absolute() {
        return Err(invalid());
    }
    for part in path.components() {
        match part {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(_) | Prefix::VerbatimDisk(_) if path.is_absolute() => {}
                Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) if path.starts_with(root) => {}
                _ => return Err(invalid()),
            },
            Component::Normal(name) if unsafe_windows_name(&name.to_string_lossy()) => {
                return Err(invalid())
            }
            _ => {}
        }
    }
    Ok(())
}

/// Resolve `input` against the context working directory and require the real
/// target to stay inside the canonical workspace root.
pub fn guard_workspace_path(ctx: &ToolContext, input: &str) -> Result<GuardedPath, ToolError> {
    // normalize_path renders the canonical drive prefix as //?/C:/...
    // Convert it back to native separators before parsing Windows components.
    #[cfg(windows)]
    let native = input.replace('/', "\\");
    #[cfg(windows)]
    let input = native.as_str();
    #[cfg(windows)]
    validate_windows_input(Path::new(input), &ctx.workspace_root)?;
    let logical = ctx.resolve_path(input);
    let canonical_root = fs::canonicalize(&ctx.workspace_root).map_err(|error| {
        ToolError::Io(format!(
            "cannot resolve workspace root `{}`: {error}",
            ctx.workspace_root.display()
        ))
    })?;
    let canonical = canonicalize_with_missing_tail(&logical).map_err(|message| {
        ToolError::InvalidInput(format!(
            "cannot resolve `{input}` inside the workspace: {message}"
        ))
    })?;
    if !canonical.starts_with(&canonical_root) {
        return Err(ToolError::InvalidInput(format!(
            "path `{}` resolves outside the workspace `{}`; tools may only access files inside the workspace",
            canonical.display(),
            canonical_root.display()
        )));
    }
    Ok(GuardedPath { logical, canonical })
}

/// Canonicalize `path`, allowing trailing components that do not exist yet.
///
/// The nearest existing ancestor is canonicalized (following symlinks) and the
/// missing components are appended. An existing dangling symlink anywhere in
/// the chain is rejected: following it could later create a file outside the
/// workspace, and treating it as a plain missing name would hide the escape.
fn canonicalize_with_missing_tail(path: &Path) -> Result<PathBuf, String> {
    let mut tail: Vec<OsString> = Vec::new();
    let mut cursor = path.to_path_buf();
    loop {
        match fs::canonicalize(&cursor) {
            Ok(canonical) => {
                let mut resolved = canonical;
                for component in tail.iter().rev() {
                    resolved.push(component);
                }
                return Ok(resolved);
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || error.kind() == io::ErrorKind::NotADirectory =>
            {
                if fs::symlink_metadata(&cursor)
                    .map(|metadata| metadata.file_type().is_symlink())
                    .unwrap_or(false)
                {
                    return Err(format!(
                        "`{}` is a dangling symlink; refusing to follow it",
                        cursor.display()
                    ));
                }
                let Some(name) = cursor.file_name() else {
                    return Err(format!(
                        "`{}` has no existing ancestor directory",
                        path.display()
                    ));
                };
                tail.push(name.to_os_string());
                if !cursor.pop() {
                    return Err(format!(
                        "`{}` has no existing ancestor directory",
                        path.display()
                    ));
                }
            }
            Err(error) => {
                return Err(format!("cannot resolve `{}`: {error}", cursor.display()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use opencode_core::tool::ToolContext;
    use opencode_core::{AgentMode, EventBus};
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    use super::*;

    fn context(root: &Path) -> ToolContext {
        ToolContext {
            session_id: Uuid::new_v4(),
            message_id: Uuid::new_v4(),
            call_id: "path-guard-test".to_owned(),
            workspace_root: root.to_path_buf(),
            working_dir: root.to_path_buf(),
            agent_mode: AgentMode::Build,
            cancel: CancellationToken::new(),
            file_tracker: std::sync::Arc::new(crate::file_tracker::InMemoryFileTracker::new()),
            snapshots: std::sync::Arc::new(crate::path_guard::tests::NoopSnapshots),
            lsp_client: None,
            permission_requester: std::sync::Arc::new(crate::path_guard::tests::DenyPermissions),
            events: EventBus::default(),
        }
    }

    use async_trait::async_trait;
    use opencode_core::permission::{
        PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
    };
    use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};

    pub(crate) struct DenyPermissions;

    #[async_trait]
    impl PermissionRequester for DenyPermissions {
        async fn request(
            &self,
            _request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            Ok(PermissionDecision::Deny)
        }
    }

    pub(crate) struct NoopSnapshots;

    #[async_trait]
    impl SnapshotManager for NoopSnapshots {
        async fn snapshot(
            &self,
            _session_id: Uuid,
            _message_id: Uuid,
            _paths: &[PathBuf],
        ) -> Result<SnapshotRecord, SnapshotError> {
            Err(SnapshotError::Other("not used".to_owned()))
        }

        async fn restore(&self, _snapshot_id: Uuid) -> Result<(), SnapshotError> {
            Err(SnapshotError::Other("not used".to_owned()))
        }

        async fn latest(&self, _session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
            Err(SnapshotError::Other("not used".to_owned()))
        }
    }

    #[test]
    fn index_pruning_checks_denied_ancestors_and_never_grants_a_read() {
        struct Rules;
        #[async_trait]
        impl PermissionRequester for Rules {
            fn is_explicitly_denied(&self, action: PermissionAction, target: &str) -> bool {
                action == PermissionAction::Read && target.ends_with("/private")
                    || action == PermissionAction::Glob && target.ends_with("/blocked.txt")
            }
            async fn request(
                &self,
                _: PermissionRequest,
            ) -> Result<PermissionDecision, PermissionError> {
                panic!("index pruning must not prompt or grant access")
            }
        }
        let root = TempDir::new().unwrap();
        fs::create_dir(root.path().join("private")).unwrap();
        fs::write(root.path().join("private/item"), "test").unwrap();
        let mut ctx = context(root.path());
        ctx.permission_requester = Arc::new(Rules);
        let glob = DenyFilter::new(&ctx, PermissionAction::Glob).unwrap();
        let read = DenyFilter::new(&ctx, PermissionAction::Read).unwrap();
        for (path, via_glob, via_read) in [
            ("private/item", true, true),
            ("other/blocked.txt", true, false),
            ("elsewhere.txt", false, false),
        ] {
            let guarded = guard_workspace_path(&ctx, path).unwrap();
            assert_eq!(glob.blocked(&guarded), via_glob);
            assert_eq!(read.blocked(&guarded), via_read);
        }
    }

    #[test]
    fn windows_aliases_and_devices_are_rejected_but_normal_names_are_preserved() {
        for bad in [
            "NUL",
            "con.txt",
            "COM2.log",
            "lpt¹",
            "AUX .txt",
            "data.",
            "file ",
            "notes:secret",
            "file::$DATA",
        ] {
            assert!(unsafe_windows_name(bad), "{bad}");
        }
        for good in ["console.txt", ".env", "COM10", "report 1.md", "a.b.c"] {
            assert!(!unsafe_windows_name(good), "{good}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn drive_relative_or_network_device_inputs_cannot_be_probed() {
        let root = TempDir::new().expect("workspace");
        let ctx = context(root.path());
        for bad in [
            r"C:relative",
            r"\rooted",
            r"\\server\share\test",
            r"\\.\pipe\name",
            "folder/text.txt:stream",
            "aux.txt",
        ] {
            assert!(
                matches!(
                    guard_workspace_path(&ctx, bad),
                    Err(ToolError::InvalidInput(_))
                ),
                "{bad}"
            );
        }
        let path = root.path().canonicalize().expect("root").join("valid.txt");
        assert_eq!(
            guard_workspace_path(&ctx, &opencode_core::normalize_path(&path))
                .expect("normalized absolute")
                .canonical,
            path
        );
    }

    #[test]
    fn rejects_parent_and_absolute_escapes_and_accepts_inside_paths() {
        let root = TempDir::new().expect("tempdir");
        let workspace = root.path().join("workspace");
        let outside = root.path().join("outside");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::create_dir_all(&outside).expect("outside");
        fs::write(outside.join("secret.txt"), "secret").expect("secret");
        let ctx = context(&workspace);

        assert!(guard_workspace_path(&ctx, "../outside/secret.txt").is_err());
        assert!(
            guard_workspace_path(&ctx, outside.join("secret.txt").to_str().expect("utf8")).is_err()
        );
        assert!(guard_workspace_path(&ctx, "new/nested/file.txt").is_ok());
        assert!(guard_workspace_path(&ctx, "missing.txt").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape_and_dangling_symlink() {
        let root = TempDir::new().expect("tempdir");
        let workspace = root.path().join("workspace");
        let outside = root.path().join("outside");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::create_dir_all(&outside).expect("outside");
        fs::write(outside.join("secret.txt"), "secret").expect("secret");
        std::os::unix::fs::symlink("../outside/secret.txt", workspace.join("link.txt"))
            .expect("symlink");
        std::os::unix::fs::symlink("../outside/new.txt", workspace.join("dangling.txt"))
            .expect("dangling symlink");
        let ctx = context(&workspace);

        assert!(guard_workspace_path(&ctx, "link.txt").is_err());
        assert!(guard_workspace_path(&ctx, "dangling.txt").is_err());
        assert!(guard_workspace_path(&ctx, "link.txt/child").is_err());
    }
}
