//! The language server chooses candidate paths, never the renderer. Only
//! previously approved, complete and still identical files can be opened.
use super::*;
use opencode_integrations::lsp::{NavigationError, PendingLocations};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant, SystemTime},
};

const EXPIRED: &str = "The definition changed or expired. Find definitions again.";
const DENIED: &str = "Reading the source for a definition lookup was not approved.";
const SOURCE: &str =
    "Send the displayed source to its configured local language server to find definitions.";
const TARGET: &str = "Read a local definition returned by the configured language server.";
const MAX_AGE: Duration = Duration::from_secs(300);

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
    lifetime: watch::Sender<()>,
    ready: Option<Instant>,
    entries: HashMap<Uuid, Selection>,
}

struct Selection {
    proof: Arc<Proof>,
    line: usize,
    column: usize,
}

impl Batch {
    fn start(item: &mut Issued) -> Result<(watch::Receiver<()>, ()), String> {
        let (lifetime, receiver) = watch::channel(());
        item.definitions = Some(Self {
            lifetime,
            ready: None,
            entries: HashMap::new(),
        });
        Ok((receiver, ()))
    }

    fn current(&self) -> bool {
        self.ready.is_some_and(|when| when.elapsed() < MAX_AGE)
    }

    fn consume(item: &mut Issued, id: Uuid) -> Result<(watch::Receiver<()>, Selection), String> {
        let batch = item
            .definitions
            .as_mut()
            .filter(|b| b.current())
            .ok_or(EXPIRED)?;
        let selection = batch.entries.remove(&id).ok_or(EXPIRED)?;
        Ok((batch.lifetime.subscribe(), selection))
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

fn source_error(error: String) -> String {
    if error == REFUSED {
        DENIED.into()
    } else {
        error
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
        if !self.ask(&path, TARGET).await.ok()? {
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
        cursor: (u32, u32),
    ) -> Result<(DefinitionLocations, HashMap<Uuid, Selection>), String> {
        let (_, text) = self.verify(app).await.map_err(source_error)?;
        if !point(&text, cursor.0 as usize, cursor.1 as usize) {
            return Err(NavigationError::Position.to_string());
        }
        if !self.ask(&self.path, SOURCE).await? {
            return Err(DENIED.into());
        }
        let runtime = self.owner.runtime.upgrade().ok_or(CHANGED)?;
        let (source, text) = self.verify(app).await.map_err(source_error)?;
        let pending = runtime
            .lsp
            .preview_definition(&source, &text, cursor.0, cursor.1)
            .await;
        self.verify(app).await.map_err(source_error)?;
        let root = source
            .ancestors()
            .nth(Path::new(&self.path).components().count())
            .ok_or(CHANGED)?;
        let result = self
            .project(app, root, pending.map_err(|e| e.to_string())?)
            .await;
        self.verify(app).await.map_err(source_error)?;
        result
    }

    async fn project(
        self: &Arc<Self>,
        app: &AppRuntime,
        root: &Path,
        pending: PendingLocations,
    ) -> Result<(DefinitionLocations, HashMap<Uuid, Selection>), String> {
        let mut approved = Vec::new();
        let mut proofs = HashMap::new();
        for destination in pending.destinations() {
            self.verify(app).await.map_err(source_error)?;
            if let Some(target) = self.candidate(app, root, destination).await {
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
        let (mut lookup, ()) = self
            .viewer_lookup(ticket, path, workspace, request, Batch::start)
            .await?;
        let source = lookup.source.clone();
        let (reply, entries) = lookup.run(source.resolve(self, cursor)).await?;
        let mut state = lookup.finish(self).await?;
        let item = state.outlines.get(ticket, path, workspace)?;
        let batch = item.definitions.as_mut().ok_or(EXPIRED)?;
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
        let (mut lookup, selection) = self
            .viewer_lookup(ticket, path, workspace, request, |item| {
                Batch::consume(item, id)
            })
            .await?;
        let source = lookup.source.clone();
        let target = selection.proof;
        let mut file = lookup
            .run(async {
                source.verify(self).await.map_err(source_error)?;
                let (_, file) = target.verify_file(self).await.map_err(|_| EXPIRED)?;
                source.verify(self).await.map_err(source_error)?;
                Ok(file)
            })
            .await?;
        let mut state = lookup.finish(self).await?;
        let item = state.outlines.get(ticket, path, workspace)?;
        if !item.definitions.as_ref().is_some_and(Batch::current) {
            return Err(EXPIRED.into());
        }
        if let Some(owner) = Owner::capture(self, &state, &file.path, workspace) {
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
