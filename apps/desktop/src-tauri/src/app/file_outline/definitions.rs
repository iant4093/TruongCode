//! The language server chooses candidate paths, never the renderer. Only
//! previously approved, complete and still identical files can be opened.
use super::*;
use opencode_integrations::lsp::{NavigationAction, NavigationError, PendingLocations};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant, SystemTime},
};

const EXPIRED: &str = "The location changed or expired. Run the lookup again.";
const MAX_AGE: Duration = Duration::from_secs(300);

/// Definitions retain their existing top-level line and column arguments.
/// Only these two operations may be requested by the new command.
#[derive(Deserialize)]
#[serde(try_from = "serde_json::Value")]
pub(crate) struct LocationQuery {
    operation: &'static Operation,
    cursor: (u32, u32),
}

impl TryFrom<serde_json::Value> for LocationQuery {
    type Error = &'static str;

    fn try_from(value: serde_json::Value) -> Result<Self, Self::Error> {
        // Serde also accepts positional arrays for tagged struct variants.
        // The IPC contract is an exact object and its errors must never echo
        // an untrusted operation, field name or value.
        const INVALID: &str =
            "Use an implementation or reference lookup with a one-based line and column.";
        let fields = value
            .as_object()
            .filter(|map| map.len() == 3)
            .ok_or(INVALID)?;
        let operation = match fields.get("kind").and_then(serde_json::Value::as_str) {
            Some("implementation") => &IMPLEMENTATION,
            Some("references") => &REFERENCES,
            _ => return Err(INVALID),
        };
        let coordinate = |key: &str| {
            fields
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or(INVALID)
        };
        Ok(Self {
            operation,
            cursor: (coordinate("line")?, coordinate("column")?),
        })
    }
}

struct Operation {
    action: NavigationAction,
    source: &'static str,
    target: &'static str,
    denied: &'static str,
    expired: &'static str,
}

static DEFINITION: Operation = Operation {
    action: NavigationAction::GoToDefinition,
    source:
        "Send the displayed source to its configured local language server to find definitions.",
    target: "Read a local definition returned by the configured language server.",
    denied: "Reading the source for a definition lookup was not approved.",
    expired: "The definition changed or expired. Find definitions again.",
};
static IMPLEMENTATION: Operation = Operation {
    action: NavigationAction::GoToImplementation,
    source:
        "Send the displayed source to its configured local language server to find implementations.",
    target: "Read a local implementation returned by the configured language server.",
    denied: "Reading the source for an implementation lookup was not approved.",
    expired: EXPIRED,
};
static REFERENCES: Operation = Operation {
    action: NavigationAction::FindReferences,
    source: "Send the displayed source to its configured local language server to find references.",
    target: "Read a local reference returned by the configured language server.",
    denied: "Reading the source for a reference lookup was not approved.",
    expired: EXPIRED,
};

#[derive(Debug, Serialize)]
pub(crate) struct DefinitionLocations {
    locations: Vec<Location>,
    truncated: bool,
}

#[derive(Debug, Serialize)]
struct Location {
    id: Uuid,
    path: String,
    line: usize,
    column: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct OpenedDefinition {
    file: WorkspaceFileContent,
    line: usize,
    column: usize,
}

// Kept only while the source ticket is live. Neither the location URIs
// nor any source or destination text is stored in this registry.
pub(super) struct Batch {
    operation: &'static Operation,
    lifetime: watch::Sender<()>,
    ready: Option<Instant>,
    entries: HashMap<Uuid, Selection>,
}

struct Selection {
    proof: Arc<Proof>,
    line: usize,
    column: usize,
}

type Lease<T> = Result<(watch::Receiver<()>, T), String>;

impl Batch {
    fn start(item: &mut Issued, operation: &'static Operation) -> Lease<()> {
        let (lifetime, receiver) = watch::channel(());
        // All three operations replace the same batch and cancel any
        // pending approval or selection from the previous lookup.
        item.definitions = Some(Self {
            operation,
            lifetime,
            ready: None,
            entries: HashMap::new(),
        });
        Ok((receiver, ()))
    }

    fn current(&self) -> bool {
        self.current_at(Instant::now())
    }

    fn current_at(&self, now: Instant) -> bool {
        self.ready
            .and_then(|when| now.checked_duration_since(when))
            .is_some_and(|elapsed| elapsed < MAX_AGE)
    }

    fn consume(item: &mut Issued, id: Uuid) -> Lease<(&'static Operation, Selection)> {
        let batch = item.definitions.as_mut().ok_or(EXPIRED)?;
        if !batch.current() {
            return Err(batch.operation.expired.into());
        }
        let selection = batch.entries.remove(&id).ok_or(batch.operation.expired)?;
        Ok((batch.lifetime.subscribe(), (batch.operation, selection)))
    }
}

// Point at a displayed character, never at a line terminator, the low
// surrogate of a supplementary character or a synthetic trailing blank.
fn point(text: &str, line: usize, column: usize) -> bool {
    if !(1..=8193).contains(&column) || line == 0 {
        return false;
    }
    let Some(raw) = text.split('\n').nth(line - 1) else {
        return false;
    };
    let row = raw.strip_suffix('\r').unwrap_or(raw);
    let mut next = 1;
    for ch in row.chars() {
        if next >= column {
            return next == column;
        }
        next += ch.len_utf16();
    }
    false
}

impl Operation {
    fn source_error(&self, error: String) -> String {
        if error == REFUSED {
            self.denied.into()
        } else {
            error
        }
    }
}

#[derive(PartialEq, Eq)]
struct Candidate {
    stamp: String,
    size: u64,
    modified: SystemTime,
}

impl Candidate {
    fn inspect(root: &Path, path: &str) -> Option<Self> {
        let stamp = visible_file(root, path)?;
        let metadata = root.join(path).symlink_metadata().ok()?;
        let size = metadata.len();
        if !metadata.is_file() || size == 0 || size > MAX_READ_BYTES as u64 {
            return None;
        }
        Some(Self {
            stamp,
            size,
            modified: metadata.modified().ok()?,
        })
    }
}

impl Proof {
    // No content read until the source and destination have been approved
    // independently. Recheck policy and metadata after an idle permission.
    async fn candidate(
        self: &Arc<Self>,
        app: &AppRuntime,
        root: &Path,
        destination: &Path,
        operation: &Operation,
    ) -> Option<Arc<Self>> {
        let path = normalize_path(destination.strip_prefix(root).ok()?);
        if !viewer_path(&self.owner.session.workspace, &path) || root.join(&path) != destination {
            return None;
        }
        if path == self.path {
            return Some(self.clone());
        }
        let expected = destination.to_owned();
        let candidate = self
            .guarded(app, &path, move |_, root, path| {
                if root.join(path) != expected {
                    return Err(CHANGED.into());
                }
                Candidate::inspect(root, path).ok_or_else(|| EXPIRED.to_owned())
            })
            .await
            .ok()?;
        if !self.ask(&path, operation.target).await.ok()? {
            return None;
        }
        self.verify(app).await.ok()?;
        let expected = destination.to_owned();
        self.guarded(app, &path, move |source, root, path| {
            if root.join(path) != expected {
                return Err(CHANGED.into());
            }
            let exact = || Candidate::inspect(root, path).as_ref() == Some(&candidate);
            if !exact() {
                return Err(EXPIRED.into());
            }
            let file = read_file(root, path).map_err(|_| EXPIRED)?;
            if !eligible(&file, path) || !exact() {
                return Err(EXPIRED.into());
            }
            Ok(Arc::new(Self {
                ticket: Uuid::new_v4(),
                owner: source.owner.clone(),
                path: path.to_owned(),
                root: source.root.clone(),
                stamp: candidate.stamp,
                digest: blake3::hash(file.content.as_bytes()),
            }))
        })
        .await
        .ok()
    }

    async fn resolve(
        self: &Arc<Self>,
        app: &AppRuntime,
        operation: &Operation,
        cursor: (u32, u32),
    ) -> Result<(DefinitionLocations, HashMap<Uuid, Selection>), String> {
        let source_error = |error| operation.source_error(error);
        let (_, text) = self.verify(app).await.map_err(source_error)?;
        if !point(&text, cursor.0 as usize, cursor.1 as usize) {
            return Err(NavigationError::Position.to_string());
        }
        if !self.ask(&self.path, operation.source).await? {
            return Err(operation.denied.into());
        }
        let runtime = self.owner.runtime.upgrade().ok_or(CHANGED)?;
        let (source, text) = self.verify(app).await.map_err(source_error)?;
        let pending = runtime
            .lsp
            .preview_locations(&source, &text, operation.action, cursor.0, cursor.1)
            .await;
        self.verify(app).await.map_err(source_error)?;
        let root = source
            .ancestors()
            .nth(Path::new(&self.path).components().count())
            .ok_or(CHANGED)?;
        let result = self
            .project(app, root, operation, pending.map_err(|e| e.to_string())?)
            .await;
        self.verify(app).await.map_err(source_error)?;
        result
    }

    async fn project(
        self: &Arc<Self>,
        app: &AppRuntime,
        root: &Path,
        operation: &Operation,
        pending: PendingLocations,
    ) -> Result<(DefinitionLocations, HashMap<Uuid, Selection>), String> {
        let source_error = |error| operation.source_error(error);
        let mut approved = Vec::new();
        let mut proofs = HashMap::new();
        for destination in pending.destinations() {
            self.verify(app).await.map_err(source_error)?;
            if let Some(target) = self.candidate(app, root, destination, operation).await {
                approved.push(destination.to_owned());
                proofs.insert(target.path.clone(), target);
            }
        }
        self.verify(app).await.map_err(source_error)?;
        let rows = pending
            .approved(&approved)
            .await
            .map_err(|e| e.to_string())?;
        let mut locations = Vec::new();
        let mut entries = HashMap::new();
        let mut truncated = rows.truncated;
        let mut seen = HashSet::new();
        let mut files = HashMap::new();
        for (path, target) in proofs {
            if let Ok((_, text)) = target.verify(app).await {
                files.insert(path, (target, text));
            }
        }
        for row in rows.locations {
            let Some((target, text)) = files.get(&row.path) else {
                truncated = true;
                continue;
            };
            if !point(text, row.line, row.column) {
                truncated = true;
                continue;
            }
            if !seen.insert((row.path.clone(), row.line, row.column)) {
                continue;
            }
            let id = Uuid::new_v4();
            locations.push(Location {
                id,
                path: row.path,
                line: row.line,
                column: row.column,
            });
            entries.insert(
                id,
                Selection {
                    proof: target.clone(),
                    line: row.line,
                    column: row.column,
                },
            );
        }
        Ok((
            DefinitionLocations {
                locations,
                truncated,
            },
            entries,
        ))
    }
}

impl AppRuntime {
    pub(crate) async fn viewer_definitions(
        &self,
        ticket: Uuid,
        path: &str,
        workspace: &str,
        cursor: (u32, u32),
        request: SearchRequest,
    ) -> Result<DefinitionLocations, String> {
        self.viewer_locations(
            ticket,
            path,
            workspace,
            LocationQuery {
                operation: &DEFINITION,
                cursor,
            },
            request,
        )
        .await
    }

    pub(crate) async fn viewer_locations(
        &self,
        ticket: Uuid,
        path: &str,
        workspace: &str,
        query: LocationQuery,
        request: SearchRequest,
    ) -> Result<DefinitionLocations, String> {
        let LocationQuery { operation, cursor } = query;
        let (mut lookup, ()) = self
            .viewer_lookup(ticket, path, workspace, request, |item| {
                Batch::start(item, operation)
            })
            .await?;
        let source = lookup.source.clone();
        let (reply, entries) = lookup.run(source.resolve(self, operation, cursor)).await?;
        let mut state = lookup.finish(self).await?;
        let item = state.outlines.get(ticket, path, workspace)?;
        let batch = item.definitions.as_mut().ok_or(operation.expired)?;
        batch.entries = entries;
        batch.ready = Some(Instant::now());
        Ok(reply)
    }

    pub(crate) async fn viewer_open_definition(
        &self,
        ticket: Uuid,
        path: &str,
        workspace: &str,
        id: Uuid,
        request: SearchRequest,
    ) -> Result<OpenedDefinition, String> {
        let (mut lookup, (operation, selection)) = self
            .viewer_lookup(ticket, path, workspace, request, |item| {
                Batch::consume(item, id)
            })
            .await?;
        let source = lookup.source.clone();
        let target = selection.proof;
        let source_error = |error| operation.source_error(error);
        let mut file = lookup
            .run(async {
                source.verify(self).await.map_err(source_error)?;
                let (_, file) = target
                    .verify_file(self)
                    .await
                    .map_err(|_| operation.expired)?;
                source.verify(self).await.map_err(source_error)?;
                Ok(file)
            })
            .await?;
        let mut state = lookup.finish(self).await?;
        let item = state.outlines.get(ticket, path, workspace)?;
        if !item.definitions.as_ref().is_some_and(Batch::current) {
            return Err(operation.expired.into());
        }
        // A valid location can point at a different file type. Only issue
        // a further lookup ticket when this target has its own LSP route.
        if let Some(owner) = Owner::capture(self, &state, &file.path, workspace)
            .filter(|owner| owner.outlines(&file.path))
        {
            let proof = Proof {
                owner,
                ticket: Uuid::new_v4(),
                path: file.path.clone(),
                root: target.root.clone(),
                stamp: target.stamp.clone(),
                digest: target.digest,
            };
            file.outline_ticket = Some(proof.ticket);
            state.outlines.issue(proof);
        }
        Ok(OpenedDefinition {
            file,
            line: selection.line,
            column: selection.column,
        })
    }
}

#[cfg(test)]
mod tests;
