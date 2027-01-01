//! Lazy LSP diagnostics client (T2.F1).
//!
//! [`LspManager`] implements [`opencode_core::lsp::LspClient`]. It starts one
//! language server per language on the first [`LspClient::diagnostics`] call for
//! a supported file (Rust, TypeScript, JavaScript, Python, or a trusted custom
//! route). It keeps the document in sync with
//! `textDocument/didOpen` / `textDocument/didChange`, and returns normalized,
//! **1-based** diagnostics.
//!
//! ## Behaviour
//!
//! * **Lazy start** — start one server on first use of a language. Diagnostics
//!   and tool requests never restart a failed process. A user who confirms
//!   a fresh preview can retry startup for that language once per action.
//! * **Missing binary** — a failed start, exit or initialization timeout
//!   returns empty diagnostics. Only an explicit preview may recover it.
//!   Failures are logged through `tracing` at `debug` level.
//! * **Document sync** — only regular UTF-8 documents up to 2 MiB inside the
//!   pinned workspace are shared (the starting directory for a rootless
//!   session). The current file content is read from disk on every
//!   call. The first call sends `textDocument/didOpen` with the language id and
//!   text; later calls whose content changed send `textDocument/didChange` with
//!   a full-text replacement (no `range`). LSP defines a range-less change as a
//!   full replacement, so this is valid for servers advertising either `Full` or
//!   `Incremental` sync; a server advertising `TextDocumentSyncKind::None`
//!   receives no sync messages. If the content is unchanged, cached diagnostics
//!   are returned immediately without waiting.
//! * **Diagnostics wait** — after a `didOpen` / `didChange`, the client waits at
//!   most [`LspConfig::wait_timeout`] (default [`DEFAULT_WAIT_TIMEOUT`] = 500 ms)
//!   for a fresh `textDocument/publishDiagnostics` notification for that path.
//!   On timeout it falls back to the last known diagnostics (or an empty
//!   vector). Notifications for other paths never satisfy the wait, and
//!   unrelated server notifications are ignored.
//! * **Normalization** — LSP's 0-based line/character positions become 1-based
//!   [`LspDiagnostic::line`] / [`LspDiagnostic::column`] values (the range start
//!   is used). Severity `1` maps to `Error`, `2` to `Warning`, `3` to
//!   `Information`; `4` (`Hint`), unknown numeric values and an omitted severity
//!   all map to `Hint`. A numeric `code` is stringified. File URIs are
//!   percent-decoded and canonical paths are compared, so symlinked roots (for
//!   example `/var` -> `/private/var` on macOS) match. The returned
//!   [`LspDiagnostic::path`] is always the path passed to `diagnostics`.
//! * **Shutdown** — [`LspManager::shutdown`] performs the LSP `shutdown` / `exit`
//!   handshake and then kills and reaps the child if it does not exit within a
//!   bounded grace period. Dropping the manager force-kills every server that is
//!   still running (children are additionally spawned with `kill_on_drop`).
//! * **Protocol robustness** — messages use `Content-Length` framing buffered
//!   across arbitrary chunk boundaries; responses are matched to pending
//!   requests by id while unrelated messages never block the reader loop.
//!   Server-to-client requests are answered (for example
//!   `workspace/configuration` replies with `null` per requested item) so a
//!   server cannot stall waiting for the client. Server EOF/crash marks the
//!   session unavailable, wakes waiters, and returns an empty vector.
//!
//! ## Wiring
//!
//! ```no_run
//! use std::path::Path;
//! use std::sync::Arc;
//!
//! use opencode_core::lsp::LspClient;
//! use opencode_integrations::lsp::{LspConfig, LspManager};
//!
//! # async fn example(workspace: &Path, file: &Path) {
//! let manager = Arc::new(LspManager::with_config(
//!     LspConfig::default().with_root(workspace),
//! ));
//! let client: Arc<dyn LspClient> = manager.clone();
//! let diagnostics = client.diagnostics(file).await;
//! manager.shutdown().await;
//! # let _ = diagnostics;
//! # }
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard as StdMutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use opencode_core::lsp::{LspClient, LspDiagnostic};

mod document;
mod navigation;
pub use navigation::{
    Hover, Locations, NavigationAction, NavigationQuery, NavigationReply, PendingLocations,
    SourceLocation,
};
mod protocol;
mod session;
mod symbols;
pub use symbols::{DocumentOutline, DocumentSymbol, NavigationError};
mod transport;
mod uri;

pub use transport::{CommandTransport, LspConnection, LspServerProcess, LspTransport};

use session::ServerSession;

/// Default maximum time to wait for fresh diagnostics after a document change:
/// **500 ms**.
pub const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_millis(500);

/// Default maximum time to wait for a server's `initialize` response: 10 s.
///
/// This bounds only the handshake; the per-call diagnostics wait is separately
/// bounded by [`DEFAULT_WAIT_TIMEOUT`].
pub const DEFAULT_INITIALIZE_TIMEOUT: Duration = Duration::from_secs(10);

/// Lock a standard-library mutex, recovering the guard if a previous holder panicked.
pub(crate) fn lock_unpoisoned<T>(mutex: &StdMutex<T>) -> StdMutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Languages with a built-in lazy language-server configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Language {
    /// Rust (`.rs`), served by `rust-analyzer` by default.
    Rust,
    /// TypeScript (`.ts`), served by `typescript-language-server --stdio` by default.
    TypeScript,
    /// Python (`.py`), served by `pyright-langserver --stdio` by default.
    Python,
    /// A separate lazy process slot assigned by the trusted global config.
    /// The document language ID is resolved per extension.
    Configured(u16),
}

impl Language {
    /// Every language supported out of the box.
    pub const ALL: [Language; 3] = [Language::Rust, Language::TypeScript, Language::Python];

    /// Detect the language of `path` from its extension (`.rs`, `.ts` or `.py`).
    ///
    /// Extensions are matched case-insensitively; unsupported extensions and
    /// paths without an extension return `None`.
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?;
        if extension.eq_ignore_ascii_case("rs") {
            Some(Self::Rust)
        } else if extension.eq_ignore_ascii_case("ts") {
            Some(Self::TypeScript)
        } else if extension.eq_ignore_ascii_case("py") {
            Some(Self::Python)
        } else {
            None
        }
    }

    // This table is also the single source of default routes for Settings.
    const DOCUMENTS: &'static [(&'static str, Self, &'static str)] = &[
        ("rs", Self::Rust, "rust"),
        ("ts", Self::TypeScript, "typescript"),
        ("tsx", Self::TypeScript, "typescriptreact"),
        ("jsx", Self::TypeScript, "javascriptreact"),
        ("mts", Self::TypeScript, "typescript"),
        ("cts", Self::TypeScript, "typescript"),
        ("js", Self::TypeScript, "javascript"),
        ("mjs", Self::TypeScript, "javascript"),
        ("cjs", Self::TypeScript, "javascript"),
        ("py", Self::Python, "python"),
        ("pyi", Self::Python, "python"),
        ("pyw", Self::Python, "python"),
    ];

    /// Resolve the server family separately from the editor document type.
    /// React and JS documents reuse one TypeScript project and process.
    pub fn for_document(path: &Path) -> Option<(Self, &'static str)> {
        let ext = path.extension()?.to_str()?;
        Self::DOCUMENTS
            .iter()
            .find_map(|&(suffix, slot, id)| ext.eq_ignore_ascii_case(suffix).then_some((slot, id)))
    }

    /// Default document type for this server family.
    pub fn language_id(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Python => "python",
            Self::Configured(_) => "plaintext",
        }
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configured(slot) => write!(f, "configured-{slot}"),
            language => f.write_str(language.language_id()),
        }
    }
}

/// Command and environment used to spawn one language server.
#[derive(Clone, PartialEq, Eq)]
pub struct LspServerConfig {
    /// Executable name or path; looked up on `PATH` like any spawned command.
    pub command: String,
    /// Command-line arguments passed after `command`.
    pub args: Vec<String>,
    /// Extra environment variables set on the child process after inherited
    /// provider API keys are removed.
    pub env: BTreeMap<String, String>,
    /// Trusted server-specific options sent only with initialize.
    pub initialization: Option<serde_json::Value>,
}

impl fmt::Debug for LspServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LspServerConfig")
            .field("args", &self.args.len())
            .field("env", &self.env.len())
            .field("has_options", &self.initialization.is_some())
            .finish_non_exhaustive()
    }
}

impl LspServerConfig {
    /// Create a configuration for `command` with no arguments and no extra
    /// environment variables.
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            initialization: None,
        }
    }

    /// Replace the command-line arguments.
    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Add one extra environment variable.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }
}

/// Configuration for [`LspManager`].
///
/// The defaults cover the three required languages and wait **500 ms** for
/// diagnostics, so `LspConfig::default()` is ready to use as-is:
///
/// | Language | Extension | Default server |
/// | :--- | :--- | :--- |
/// | [`Language::Rust`] | `.rs` | `rust-analyzer` |
/// | [`Language::TypeScript`] | `.ts` | `typescript-language-server --stdio` |
/// | [`Language::Python`] | `.py` | `pyright-langserver --stdio` |
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspConfig {
    /// Language-to-server command table. Removing an entry (see
    /// [`LspConfig::without_language`]) disables that language.
    pub servers: BTreeMap<Language, LspServerConfig>,
    /// Trusted opt-in for explicit navigation in tools and file previews.
    /// Diagnostics do not depend on this flag.
    pub navigation_enabled: bool,
    // Keep the original choice separate from workspace restrictions. Only
    // trusted global identifiers are recorded, never project-supplied names.
    pub(crate) navigation_requested: bool,
    pub(crate) navigation_veto: bool,
    pub(crate) server_names: BTreeMap<Language, String>,
    /// Explicit routes take precedence, even when a project disables the
    /// chosen server. Never fall back to another executable in that case.
    pub(crate) routes: BTreeMap<String, (Language, String)>,
    pub(crate) restricted: std::collections::BTreeSet<Language>,
    /// Maximum wait for fresh diagnostics after `didOpen` / `didChange`.
    pub wait_timeout: Duration,
    /// Maximum wait for the `initialize` handshake response.
    pub initialize_timeout: Duration,
    /// Workspace root sent as `rootUri` (`file://` URI) and `workspaceFolders`
    /// in the `initialize` request. Defaults to the process working directory.
    pub root: Option<PathBuf>,
}

impl Default for LspConfig {
    fn default() -> Self {
        let mut servers = BTreeMap::new();
        servers.insert(Language::Rust, LspServerConfig::new("rust-analyzer"));
        servers.insert(
            Language::TypeScript,
            LspServerConfig::new("typescript-language-server").with_args(["--stdio"]),
        );
        servers.insert(
            Language::Python,
            LspServerConfig::new("pyright-langserver").with_args(["--stdio"]),
        );
        Self {
            servers,
            navigation_enabled: false,
            navigation_requested: false,
            navigation_veto: false,
            server_names: BTreeMap::new(),
            routes: BTreeMap::new(),
            restricted: Default::default(),
            wait_timeout: DEFAULT_WAIT_TIMEOUT,
            initialize_timeout: DEFAULT_INITIALIZE_TIMEOUT,
            root: std::env::current_dir().ok(),
        }
    }
}

/// Inert routing information for the settings UI. A route is a
/// configuration, not a probe of the executable or running process.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LanguageServerRoute {
    /// Short trusted config key, or the built-in language name.
    pub id: String,
    /// Lowercase extensions reserved for this process slot.
    pub extensions: Vec<String>,
    /// Disabled by user or workspace, or all extensions reassigned.
    pub disabled: bool,
}

impl LspConfig {
    /// Global preference before a project veto or an empty server set.
    pub fn navigation_requested(&self) -> bool {
        self.navigation_requested
    }

    /// Whether the workspace explicitly disables the tool.
    pub fn navigation_vetoed(&self) -> bool {
        self.navigation_veto
    }

    /// Configured file types including disabled routes. Do not reveal
    /// commands, arguments, environment, paths or initialization options.
    pub fn server_routes(&self) -> Vec<LanguageServerRoute> {
        let mut names = self.server_names.clone();
        for slot in Language::ALL {
            names
                .entry(slot)
                .or_insert_with(|| slot.language_id().to_owned());
        }
        let mut rows = Vec::with_capacity(names.len());
        for (slot, id) in names {
            let mut extensions = self
                .routes
                .iter()
                .filter(|(_, (owner, _))| *owner == slot)
                .map(|(extension, _)| extension.clone())
                .collect::<Vec<_>>();
            if !self.restricted.contains(&slot) {
                for &(extension, owner, _) in Language::DOCUMENTS {
                    if owner == slot && !self.routes.contains_key(extension) {
                        extensions.push(extension.to_owned());
                    }
                }
            }
            extensions.sort_unstable();
            rows.push(LanguageServerRoute {
                id,
                disabled: !self.servers.contains_key(&slot) || extensions.is_empty(),
                extensions,
            });
        }
        rows
    }

    /// Return the effective process slot and LSP document language ID.
    /// A disabled route never activates the default fallback.
    pub fn route(&self, path: &Path) -> Option<(Language, &str)> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        let (slot, id) = if let Some((slot, id)) = self.routes.get(&ext) {
            (*slot, id.as_str())
        } else {
            let (slot, id) = Language::for_document(path)?;
            if self.restricted.contains(&slot) {
                return None;
            }
            (slot, id)
        };
        self.servers.contains_key(&slot).then_some((slot, id))
    }

    /// Create the default configuration (same as [`LspConfig::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Install or replace the server command for `language`.
    pub fn with_server(mut self, language: Language, server: LspServerConfig) -> Self {
        self.servers.insert(language, server);
        self
    }

    /// Disable `language`: its diagnostics requests return an empty vector
    /// without spawning anything.
    pub fn without_language(mut self, language: Language) -> Self {
        self.servers.remove(&language);
        self
    }

    /// Override the diagnostics wait timeout (default [`DEFAULT_WAIT_TIMEOUT`]).
    pub fn with_wait_timeout(mut self, timeout: Duration) -> Self {
        self.wait_timeout = timeout;
        self
    }

    /// Override the `initialize` handshake timeout (default
    /// [`DEFAULT_INITIALIZE_TIMEOUT`]).
    pub fn with_initialize_timeout(mut self, timeout: Duration) -> Self {
        self.initialize_timeout = timeout;
        self
    }

    /// Set the workspace root sent in the `initialize` request.
    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = Some(root.into());
        self
    }

    /// Clear the workspace root so `initialize` sends `rootUri: null`.
    pub fn without_root(mut self) -> Self {
        self.root = None;
        self
    }

    /// Look up the configured server command for `language`.
    pub fn server(&self, language: Language) -> Option<&LspServerConfig> {
        self.servers.get(&language)
    }
}

/// State of one language slot in the manager.
enum Slot {
    /// No server has been started for this language yet.
    Idle,
    /// A live, initialized server session.
    Running(Arc<ServerSession>),
    /// Disabled after startup failure or exit until a new user-approved
    /// preview. Shutdown permanently closes every slot.
    Unavailable,
}

/// Lazy, per-language LSP diagnostics manager.
///
/// `LspManager` is `Send + Sync` and implements [`LspClient`], so it can be
/// shared as `Arc<dyn LspClient>` (for example in `ToolContext::lsp_client`).
/// It spawns one language server per language on first use and drops or shuts
/// down every child it spawned.
pub struct LspManager {
    config: LspConfig,
    transport: Arc<dyn LspTransport>,
    slots: BTreeMap<Language, tokio::sync::Mutex<Slot>>,
    document_root: Option<PathBuf>,
    closed: AtomicBool,
    /// Serializes concurrent `shutdown()` calls: a second caller waits until
    /// the first has finished stopping the servers it collected.
    shutdown_lock: tokio::sync::Mutex<()>,
}

impl fmt::Debug for LspManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LspManager")
            .field("config", &self.config)
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

impl LspManager {
    /// Create a manager with the default configuration and the real
    /// [`CommandTransport`] (spawning `rust-analyzer`,
    /// `typescript-language-server --stdio` and `pyright-langserver --stdio`).
    pub fn new() -> Self {
        Self::with_config(LspConfig::default())
    }

    /// Create a manager with a custom [`LspConfig`] using the real
    /// [`CommandTransport`].
    pub fn with_config(config: LspConfig) -> Self {
        Self::with_transport(config, Arc::new(CommandTransport))
    }

    /// Create a manager with a custom configuration and transport.
    ///
    /// This is the injection point for tests and custom transports (for
    /// example an in-process fake language server); production callers should
    /// normally use [`LspManager::new`] or [`LspManager::with_config`].
    pub fn with_transport(config: LspConfig, transport: Arc<dyn LspTransport>) -> Self {
        let slots = config
            .servers
            .keys()
            .map(|language| (*language, tokio::sync::Mutex::new(Slot::Idle)))
            .collect();
        // Capture the physical root once. A replacement of a workspace
        // alias must not enlarge an existing server's document scope.
        let document_root =
            std::fs::canonicalize(config.root.as_deref().unwrap_or_else(|| Path::new(".")))
                .ok()
                .filter(|root| root.is_dir());
        Self {
            config,
            transport,
            slots,
            document_root,
            closed: AtomicBool::new(false),
            shutdown_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// The configuration this manager was built with.
    pub fn config(&self) -> &LspConfig {
        &self.config
    }

    /// Whether [`LspManager::shutdown`] has been called (or the manager started
    /// shutting down). A closed manager returns empty diagnostics and spawns
    /// nothing.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Gracefully stop every running language server.
    ///
    /// For each live session this sends the LSP `shutdown` request (bounded
    /// wait), the `exit` notification, closes stdin, and waits a bounded grace
    /// period for the process to exit before killing and reaping it. The call
    /// is idempotent and safe to await from multiple tasks; after it returns,
    /// all diagnostics calls return an empty vector.
    pub async fn shutdown(&self) {
        let _shutdown_guard = self.shutdown_lock.lock().await;
        self.closed.store(true, Ordering::Release);
        let mut sessions = Vec::new();
        for slot in self.slots.values() {
            let mut guard = slot.lock().await;
            if let Slot::Running(session) = &*guard {
                sessions.push(session.clone());
            }
            *guard = Slot::Unavailable;
        }
        if !sessions.is_empty() {
            futures::future::join_all(sessions.iter().map(|session| session.shutdown())).await;
        }
    }

    /// Return a bounded hierarchy for the exact, already authorized file.
    /// Supply its canonical path, as captured when asking permission.
    /// The caller is responsible for permission and cancellation. No file
    /// outside this manager's physical workspace can be synchronized.
    pub async fn document_symbols(&self, path: &Path) -> Result<DocumentOutline, NavigationError> {
        self.lookup(path, None, NavigationQuery::symbols())
            .await?
            .into_symbols()
    }

    /// Look up an already authorized preview, refusing to synchronize a
    /// different revision even if it changed during server initialization.
    /// The path must be canonical. Preview text is only a comparison target,
    /// never a replacement for the bytes read from the guarded file.
    /// Only call on a manual request. This may retry a failed server.
    pub async fn preview_symbols(
        &self,
        path: &Path,
        expected: &str,
    ) -> Result<DocumentOutline, NavigationError> {
        if !self.config.navigation_enabled {
            return Err(NavigationError::Unsupported);
        }
        self.lookup(path, Some(expected), NavigationQuery::symbols())
            .await?
            .into_symbols()
    }

    /// Resolve a definition for the exact source revision displayed in a
    /// preview. Coordinates are one-based UTF-16. No destination is read
    /// until the caller explicitly approves it via [`PendingLocations`].
    pub async fn preview_definition(
        &self,
        path: &Path,
        expected: &str,
        line: u32,
        column: u32,
    ) -> Result<PendingLocations, NavigationError> {
        self.preview_locations(
            path,
            expected,
            NavigationAction::GoToDefinition,
            line,
            column,
        )
        .await
    }

    /// Look up definitions, implementations or references for an approved
    /// preview. A fresh manual request may retry a failed server.
    /// Recheck the exact revision before synchronizing the document,
    /// even if the server starts while the file changes. Destinations still
    /// require separate authorization via [`PendingLocations::approved`].
    pub async fn preview_locations(
        &self,
        path: &Path,
        expected: &str,
        action: NavigationAction,
        line: u32,
        column: u32,
    ) -> Result<PendingLocations, NavigationError> {
        if !self.config.navigation_enabled
            || !matches!(
                action,
                NavigationAction::GoToDefinition
                    | NavigationAction::GoToImplementation
                    | NavigationAction::FindReferences
            )
        {
            return Err(NavigationError::Unsupported);
        }
        let query = NavigationQuery::new(action, line.try_into().ok(), column.try_into().ok())?;
        query.params("", expected)?;
        match self.lookup(path, Some(expected), query).await? {
            NavigationReply::Locations(rows) => Ok(rows),
            _ => Err(NavigationError::Invalid),
        }
    }

    /// Query the already authorized canonical source. Before revealing a
    /// destination the caller must also check its read permission, then use
    /// [`PendingLocations::approved`] for guarded coordinate validation.
    pub async fn navigate(
        &self,
        path: &Path,
        query: NavigationQuery,
    ) -> Result<NavigationReply, NavigationError> {
        if !self.config.navigation_enabled {
            return Err(NavigationError::Unsupported);
        }
        self.lookup(path, None, query).await
    }

    async fn lookup(
        &self,
        path: &Path,
        expected: Option<&str>,
        query: NavigationQuery,
    ) -> Result<NavigationReply, NavigationError> {
        if self.is_closed() {
            return Err(NavigationError::Unavailable);
        }
        let (language, language_id) = self
            .config
            .route(path)
            .ok_or(NavigationError::Unsupported)?;
        let root = self
            .document_root
            .as_deref()
            .ok_or(NavigationError::Document)?;
        let document = document::Document::resolve(root, path)
            .await
            .ok_or(NavigationError::Document)?;
        if document.key != path {
            // An authorized name might now point at another workspace file.
            return Err(NavigationError::Changed);
        }
        if let Some(text) = expected {
            if document.read().await.as_deref() != Some(text) {
                return Err(NavigationError::Changed);
            }
        }
        let session = self.session(language, &document, expected).await?;
        let result = session
            .navigate(&document, language_id, expected, query, root)
            .await;
        if !session.is_alive() {
            self.retire(language, &session).await;
        }
        result
    }

    /// Return the running session for `language`, starting it on first use.
    async fn session(
        &self,
        language: Language,
        document: &document::Document,
        approved_preview: Option<&str>,
    ) -> Result<Arc<ServerSession>, NavigationError> {
        let slot_mutex = self
            .slots
            .get(&language)
            .ok_or(NavigationError::Unsupported)?;
        // A concurrent caller can share a successful start. Never let
        // queued requests immediately repeat a failed initialization.
        let (mut guard, may_retry) = match slot_mutex.try_lock() {
            Ok(slot) => (
                slot,
                approved_preview.is_some() && self.config.navigation_enabled,
            ),
            Err(_) => (slot_mutex.lock().await, false),
        };
        if self.closed.load(Ordering::Acquire) {
            return Err(NavigationError::Unavailable);
        }
        enum SlotAction {
            Reuse(Arc<ServerSession>),
            Retire(Arc<ServerSession>),
            Start,
            Disabled,
        }
        let action = match &*guard {
            Slot::Running(session) if session.is_alive() => SlotAction::Reuse(session.clone()),
            Slot::Running(session) => SlotAction::Retire(session.clone()),
            Slot::Unavailable if may_retry => SlotAction::Start,
            Slot::Unavailable => SlotAction::Disabled,
            Slot::Idle => SlotAction::Start,
        };
        match action {
            SlotAction::Reuse(session) => return Ok(session),
            SlotAction::Disabled => return Err(NavigationError::Unavailable),
            SlotAction::Retire(session) => {
                *guard = Slot::Unavailable;
                tracing::debug!(language = %language, "retiring stopped language server");
                session.abort().await;
                if !may_retry {
                    return Err(NavigationError::Unavailable);
                }
            }
            SlotAction::Start => {}
        }

        let Some(server) = self.config.servers.get(&language) else {
            *guard = Slot::Unavailable;
            return Err(NavigationError::Unavailable);
        };
        // Only a cold server needs a preflight read. An invalid first
        // document must not start the server or permanently disable it.
        {
            let text = document.read().await.ok_or(NavigationError::Document)?;
            if approved_preview.is_some_and(|expected| text != expected) {
                return Err(NavigationError::Changed);
            }
        }
        if self.is_closed() {
            return Err(NavigationError::Unavailable);
        }
        match ServerSession::start(language, server, &self.config, &self.transport).await {
            Ok(session) => {
                *guard = Slot::Running(session.clone());
                // If shutdown() raced with this first start, it is waiting on
                // the slot lock we hold and will collect the session as soon as
                // we return; diagnostics on the new session then observe
                // `alive == false` and return empty.
                if self.closed.load(Ordering::Acquire) {
                    return Err(NavigationError::Unavailable);
                }
                Ok(session)
            }
            Err(error) => {
                tracing::debug!(language = %language, error = %error, "language server unavailable; disabling diagnostics for this language");
                *guard = Slot::Unavailable;
                Err(NavigationError::Unavailable)
            }
        }
    }

    /// Forget a dead session after a diagnostics call so the child is reaped and
    /// future calls short-circuit.
    async fn retire(&self, language: Language, session: &Arc<ServerSession>) {
        if let Some(slot_mutex) = self.slots.get(&language) {
            {
                let mut guard = slot_mutex.lock().await;
                let is_current = matches!(
                    &*guard,
                    Slot::Running(current) if Arc::ptr_eq(current, session)
                );
                if is_current {
                    *guard = Slot::Unavailable;
                }
            }
        }
        session.abort().await;
    }
}

impl Default for LspManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for LspManager {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        for slot_mutex in self.slots.values() {
            if let Ok(mut guard) = slot_mutex.try_lock() {
                if let Slot::Running(session) = &*guard {
                    session.force_close();
                }
                *guard = Slot::Unavailable;
            }
        }
    }
}

#[async_trait]
impl LspClient for LspManager {
    async fn diagnostics(&self, path: &Path) -> Vec<LspDiagnostic> {
        if self.is_closed() {
            return Vec::new();
        }
        let Some((language, language_id)) = self.config.route(path) else {
            tracing::trace!(path = %path.display(), "no language server configured for this file extension");
            return Vec::new();
        };
        let Some(root) = self.document_root.as_deref() else {
            return Vec::new();
        };
        let Some(document) = document::Document::resolve(root, path).await else {
            return Vec::new();
        };
        let Ok(session) = self.session(language, &document, None).await else {
            return Vec::new();
        };
        let diagnostics = session.diagnostics(&document, language_id).await;
        if !session.is_alive() {
            self.retire(language, &session).await;
        }
        diagnostics
    }
}

#[cfg(test)]
mod preview_gate_tests {
    use super::*;
    use std::future::Future;
    use std::task::{Context, Waker};

    struct NoStart;
    impl LspTransport for NoStart {
        fn connect(&self, _: Language, _: &LspServerConfig) -> std::io::Result<LspConnection> {
            panic!("no second attempt was authorized")
        }
    }

    #[tokio::test]
    async fn queued_preview_observes_failed_start_and_rechecks_disk_before_an_explicit_retry() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("lib.rs");
        let original = "fn original() {}";
        std::fs::write(&file, original).unwrap();
        let mut config = LspConfig::default().with_root(&root);
        config.navigation_enabled = true;
        let manager = LspManager::with_transport(config, Arc::new(NoStart));
        let document = document::Document::resolve(&root, &file).await.unwrap();
        let mut start = manager.slots[&Language::Rust].lock().await;
        let mut queued = std::pin::pin!(manager.session(Language::Rust, &document, Some(original)));
        // Poll to the contended slot instead of depending on task scheduling.
        assert!(queued
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending());
        *start = Slot::Unavailable;
        drop(start);
        assert!(matches!(queued.await, Err(NavigationError::Unavailable)));
        std::fs::write(&file, "fn replacement() {}").unwrap();
        assert!(matches!(
            manager
                .session(Language::Rust, &document, Some(original))
                .await,
            Err(NavigationError::Changed)
        ));
        assert!(manager.diagnostics(&file).await.is_empty());
        manager.shutdown().await;
    }
}
