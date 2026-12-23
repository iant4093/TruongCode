//! Two-stage call hierarchy. The first item belongs only to the
//! connection and synchronized version which produced it. Drop the
//! document lock before asking to read a cross-file declaration.
use super::{
    raw_range, Document, NavigationAction as Action, NavigationError as Error, PendingLocations,
    Range, Revision, Source,
};
use crate::lsp::session::ServerSession;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Weak,
};

const MAX_ITEM: usize = 64 * 1024;
const MAX_SITES: usize = 16;

pub(in crate::lsp) struct Origin {
    pub(in crate::lsp) session: Weak<ServerSession>,
    pub(in crate::lsp) version: i32,
}

// Never derive Debug or Serialize for an opaque server value.
pub(in crate::lsp) struct PendingCall {
    origin: Origin,
    action: Action,
    item: Value,
}

pub(super) fn prepare(
    action: Action,
    raw: &Value,
    document: &Document,
    root: &Path,
    text: &str,
    origin: Origin,
) -> Result<PendingLocations, Error> {
    let entries = match raw {
        Value::Null => &[][..],
        Value::Array(items) => items.as_slice(),
        _ => return Err(Error::Invalid),
    };
    // OpenCode chooses the first declaration. Never silently substitute
    // another when the first item is invalid or a read is refused.
    let source = entries.first().unwrap_or(&Value::Null);
    // Bound the opaque round-trip payload before cloning anything from
    // the server. Unknown protocol extensions never cross this boundary.
    serde_json::to_writer(&mut vec![0u8; MAX_ITEM][..], source).map_err(|_| Error::Invalid)?;
    let mut item = source.clone();
    if let Value::Object(fields) = &mut item {
        fields.retain(|key, _| {
            matches!(
                key.as_str(),
                "name" | "kind" | "uri" | "range" | "selectionRange" | "tags" | "detail" | "data"
            )
        });
    }
    let initial = if entries.is_empty() {
        Value::Null
    } else {
        json!([item])
    };
    let mut locations = PendingLocations::collect(
        &initial,
        Action::PrepareCallHierarchy,
        None,
        document,
        root,
        text,
    )?;
    locations.truncated |= entries.len() > 1;
    if !locations.hits.is_empty() {
        locations.followup = Some(Box::new(PendingCall {
            origin,
            action,
            item,
        }));
    }
    Ok(locations)
}

impl PendingLocations {
    /// A separate approval may be required before the server can answer
    /// incomingCalls or outgoingCalls for a cross-file declaration.
    pub fn needs_followup(&self) -> bool {
        self.followup.is_some()
    }

    pub async fn expand(mut self, approved: &[PathBuf]) -> Result<Self, Error> {
        let pending = self.followup.take().ok_or(Error::Invalid)?;
        if !self.files.iter().all(|file| approved.contains(&file.path)) {
            self.files.clear();
            self.hits.clear();
            self.truncated = true;
            return Ok(self);
        }
        let session = pending.origin.session.upgrade().ok_or(Error::Unavailable)?;
        session.follow_calls(*pending, self, approved).await
    }
}

impl PendingCall {
    pub(in crate::lsp) fn current(
        &self,
        seed: &PendingLocations,
        version: impl FnOnce(&Path) -> Option<i32>,
    ) -> bool {
        version(&seed.revision.document.key) == Some(self.origin.version)
    }

    pub(in crate::lsp) async fn authorize(
        self,
        seed: PendingLocations,
        paths: &[PathBuf],
    ) -> Result<VerifiedCall, Error> {
        let item = seed.hits.first().ok_or(Error::Invalid)?;
        let target = seed.files.get(item.file).ok_or(Error::Invalid)?;
        if !paths.contains(&target.path) {
            return Err(Error::Changed);
        }
        let document = Document::resolve(&seed.root, &target.path)
            .await
            .filter(|d| d.key == target.path)
            .ok_or(Error::Changed)?;
        let text = document.read().await.ok_or(Error::Changed)?;
        if !item.valid(&Source::new(&text)) {
            return Err(Error::Invalid);
        }
        seed.revision.read().await?;
        Ok(VerifiedCall {
            action: self.action,
            item: self.item,
            root: seed.root,
            source: seed.revision,
            declaration: Revision::capture(&document, &text),
            name: opencode_core::normalize_path(&target.relative),
            outer: item.outer,
            truncated: seed.truncated,
        })
    }
}

pub(in crate::lsp) struct VerifiedCall {
    action: Action,
    item: Value,
    root: PathBuf,
    source: Revision,
    declaration: Revision,
    name: String,
    outer: Range,
    truncated: bool,
}

impl VerifiedCall {
    pub(in crate::lsp) fn method(&self) -> &'static str {
        if self.action == Action::IncomingCalls {
            "callHierarchy/incomingCalls"
        } else {
            "callHierarchy/outgoingCalls"
        }
    }
    pub(in crate::lsp) fn params(&self) -> Value {
        json!({"item":self.item})
    }

    pub(in crate::lsp) async fn project(self, value: &Value) -> Result<PendingLocations, Error> {
        let original = self.source.read().await?;
        let declaration = self.declaration.read().await?;
        let mut result = PendingLocations::collect(
            value,
            self.action,
            None,
            &self.source.document,
            &self.root,
            &original,
        )?;
        result.truncated |= self.truncated;
        if self.action == Action::OutgoingCalls {
            // Outgoing ranges refer to the prepared caller, not to the
            // selected destination. Validate against that source only.
            let caller = Source::new(&declaration);
            for hit in &mut result.hits {
                if let Some(calls) = &mut hit.calls {
                    calls.check_caller(&caller, self.outer, &mut result.truncated);
                    calls.caller = Some(self.name.clone());
                }
            }
        }
        result.target = Some(Box::new(self.declaration));
        Ok(result)
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Ranges {
    caller: Option<String>,
    sites: Vec<Range>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct CallSites {
    caller_path: String,
    calls: Vec<CallSite>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct CallSite {
    line: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
}

impl Ranges {
    fn check_caller(&mut self, source: &Source<'_>, outer: Range, truncated: &mut bool) {
        self.sites.retain(|&(start, end)| {
            let valid = start >= outer.0
                && end <= outer.1
                && source.valid_position(start)
                && source.valid_position(end);
            *truncated |= !valid;
            valid
        });
    }

    pub(super) fn display(
        &self,
        name: &str,
        source: &Source<'_>,
        outer: Range,
        truncated: &mut bool,
    ) -> CallSites {
        let mut relative = self.clone();
        if relative.caller.is_none() {
            relative.check_caller(source, outer, truncated);
        }
        let calls = relative
            .sites
            .into_iter()
            .map(|((line, col), (end, end_col))| CallSite {
                line: line + 1,
                column: col + 1,
                end_line: end + 1,
                end_column: end_col + 1,
            })
            .collect();
        CallSites {
            caller_path: relative.caller.unwrap_or_else(|| name.to_owned()),
            calls,
        }
    }
}

pub(super) fn extract(action: Action, value: &Value) -> Option<(&Value, Option<Ranges>, bool)> {
    let item = match action {
        Action::PrepareCallHierarchy => return Some((value, None, false)),
        Action::IncomingCalls => value.get("from")?,
        Action::OutgoingCalls => value.get("to")?,
        _ => return None,
    };
    let raw = value.get("fromRanges")?.as_array()?;
    let sites = raw
        .iter()
        .take(MAX_SITES)
        .filter_map(raw_range)
        .collect::<Vec<_>>();
    let cut = sites.len() != raw.len();
    Some((
        item,
        Some(Ranges {
            caller: None,
            sites,
        }),
        cut,
    ))
}
