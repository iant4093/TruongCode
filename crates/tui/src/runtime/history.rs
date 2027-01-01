//! User-approved recall of visible text from the current workspace only.
mod anchors;
mod dates;
pub(crate) use dates::bounds as date_bounds;
mod query;
mod scoped;
#[cfg(test)]
mod scoped_tests;

use opencode_core::secret_redaction::Redactor;
use opencode_core::{normalize_path, PermissionAction, ToolContext, ToolError, ToolOutput};
use opencode_storage::recall::{
    EarlierHistory, RecallCursor, RecallRange, RecallScanLimit, RecallStart, RecallView,
    RecallWindow, DEEP_MATCH_LIMIT, RECALL_MATCH_LIMIT,
};
use opencode_storage::repository::{SqliteRepository, StorageError};
use opencode_tools::env_secrets::EnvSecretProvider;
use query::{Frequencies, Matching, Query, Sort};
use serde::Deserialize;
use serde_json::Value;
use std::cmp::Reverse;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    #[serde(default)]
    subagents: bool,
    #[serde(default)]
    calls: bool,
    #[serde(default)]
    deep: bool,
    query: Option<String>,
    #[serde(rename = "match")]
    matching: Option<Matching>,
    sort: Option<Sort>,
    since: Option<String>,
    until: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    column: Option<usize>,
    anchor: Option<Uuid>,
    direction: Option<anchors::Direction>,
    #[serde(default, deserialize_with = "parse_before_session")]
    before_session: Option<RecallCursor>,
}

// A malformed continuation must not silently restart a scan or echo an
// untrusted value. The database checks ownership and the exact timestamp.
fn parse_before_session<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<RecallCursor>, D::Error> {
    let invalid = || serde::de::Error::custom("Use before_session from a history://search result.");
    let raw = String::deserialize(de).map_err(|_| invalid())?;
    if raw.len() > 57 {
        return Err(invalid());
    }
    let (id, date) = raw.split_once(':').ok_or_else(invalid)?;
    let id = Uuid::parse_str(id).map_err(|_| invalid())?;
    let updated_at = date.parse::<i64>().map_err(|_| invalid())?;
    if raw != format!("{id}:{updated_at}") {
        return Err(invalid());
    }
    Ok(Some(RecallCursor { id, updated_at }))
}

fn unavailable() -> ToolError {
    ToolError::InvalidInput("History is unavailable for this session or workspace.".into())
}

pub(super) async fn execute(
    ctx: &ToolContext,
    value: Value,
    repo: &SqliteRepository,
    secrets: &dyn EnvSecretProvider,
) -> Result<ToolOutput, ToolError> {
    let args: Args = serde_json::from_value(value)
        .map_err(|e| ToolError::InvalidArguments(format!("Invalid arguments: {e}")))?;
    let path = args
        .path
        .strip_prefix("history://")
        .ok_or_else(unavailable)?;
    let caller = ctx.session_id;
    let earlier = path == "earlier";
    let id = if path == "search" {
        None
    } else if earlier {
        if args.calls || args.subagents {
            return Err(ToolError::InvalidInput(
                "history://earlier reads only earlier user and assistant text in this chat.".into(),
            ));
        }
        Some(caller)
    } else {
        Some(Uuid::parse_str(path).map_err(|_| {
            ToolError::InvalidInput(
                "Use history://earlier, history://search or history://<session UUID>.".into(),
            )
        })?)
    };
    let offset = args.offset.unwrap_or(1);
    if id.is_some() && args.before_session.is_some() {
        return Err(ToolError::InvalidInput(
            "Use before_session only with history://search.".into(),
        ));
    }
    let limit = args.limit.unwrap_or(7);
    let column = args.column.unwrap_or(1);
    // A NUL is a word boundary. Do not truncate a query at it or allow an
    // accidental all-NUL search to turn into a history listing.
    let original = args.query.as_deref().unwrap_or_default();
    let normalized = original.replace('\0', " ");
    let query = normalized.trim();
    let (since, until) = date_bounds(args.since.as_deref(), args.until.as_deref())?;
    if (id.is_some()
        && (args.sort.is_some() || (query.is_empty() && (since.is_some() || until.is_some()))))
        || (query.is_empty() && (args.matching.is_some() || original.contains('\0')))
    {
        return Err(ToolError::InvalidInput("Use sort only with history://search. Use match with a query. Date bounds apply to search or listing.".into()));
    }
    if args.deep && (id.is_some() || query.is_empty()) {
        return Err(ToolError::InvalidInput(
            "Use deep only with a query on history://search.".into(),
        ));
    }
    if args.calls && (id.is_none() || args.query.is_some()) {
        return Err(ToolError::InvalidInput(
            "Tool summaries require history://<session UUID> without a search query.".into(),
        ));
    }
    if column == 0
        || (args.column.is_some() && (id.is_none() || args.query.is_some()))
        || offset == 0
        || offset > 100_000
        || limit == 0
        || limit > 20
        || (id.is_some() && args.query.is_some() && query.is_empty())
        || (!query.is_empty() && !(2..=160).contains(&query.chars().count()))
    {
        return Err(ToolError::InvalidInput("Use offset 1–100000, limit 1–20, and a 2–160 character query for search. Only a direct read accepts a positive column.".into()));
    }
    if id.is_none() && (args.anchor.is_some() || args.direction.is_some()) {
        return Err(ToolError::InvalidInput(
            "anchor and direction are only for history://earlier or history://<session UUID>."
                .into(),
        ));
    }
    let start = args.start()?;
    let query = Query::search(
        query,
        args.matching.unwrap_or_default(),
        args.sort.unwrap_or_default(),
        RecallRange { since, until },
    )?;
    if !query.is_empty()
        && (matches!(args.direction, Some(anchors::Direction::Around))
            || (args.anchor.is_some() && args.direction.is_none()))
    {
        return Err(ToolError::InvalidInput(
            "Use direction=before or direction=after with a search anchor. Omit query to read around the match.".into(),
        ));
    }
    let workspace = normalize_path(&ctx.workspace_root);
    let session = repo
        .get_session(caller)
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    if session.parent_id.is_some()
        || session.workspace_path != workspace
        || (id == Some(caller) && !earlier)
    {
        return Err(unavailable());
    }
    let (target, earlier) = if earlier {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let db = repo.clone();
        let scope = workspace.clone();
        let review = tokio::task::spawn_blocking(move || db.earlier_history(&scope, caller))
            .await
            .map_err(|_| unavailable())?
            .map_err(storage_error)?;
        ("history://earlier".to_owned(), Some(review))
    } else {
        (
            id.map_or_else(
                || "history://search".to_owned(),
                |id| format!("history://{id}"),
            ),
            None,
        )
    };
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    ctx.check_permission(PermissionAction::Read, target).await?;
    if args.subagents {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let scope = id.map_or_else(|| "search".to_owned(), |id| id.to_string());
        ctx.check_permission(
            PermissionAction::Read,
            format!("history://subagents/{scope}"),
        )
        .await?;
    }
    // A prior grant for recent matches never authorizes older content.
    if args.deep {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        ctx.check_permission(PermissionAction::Read, "history://search/deep".to_owned())
            .await?;
    }
    if let Some(id) = id.filter(|_| args.calls) {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        ctx.check_permission(PermissionAction::Read, format!("history://calls/{id}"))
            .await?;
    }
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let redactor = secrets
        .output_redactor(&[])
        .map_err(|_| ToolError::Other("Cannot safely redact workspace history.".into()))?;
    let repo = repo.clone();
    let cancel = ctx.cancel.clone();
    tokio::task::spawn_blocking(move || {
        let recall = Recall {
            subagents: args.subagents,
            earlier,
            repo: &repo,
            workspace: &workspace,
            caller,
            redactor: &redactor,
        };
        let result = match id {
            Some(id) if !query.is_empty() => {
                recall.search_session(id, start, &query, limit, || cancel.is_cancelled())
            }
            Some(id) if args.calls => {
                recall.read_view(id, start, column, RecallView::WithCalls(limit))
            }
            Some(id) => recall.read(id, start, column, limit),
            None => recall.search(
                &query,
                offset,
                limit,
                args.before_session,
                args.deep,
                || cancel.is_cancelled(),
            ),
        };
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        result
    })
    .await
    .map_err(|_| unavailable())?
}

struct Recall<'a> {
    subagents: bool,
    repo: &'a SqliteRepository,
    workspace: &'a str,
    caller: Uuid,
    redactor: &'a Redactor,
    earlier: Option<EarlierHistory>,
}

fn storage_error(_: StorageError) -> ToolError {
    unavailable()
}

fn excerpt(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let mut result: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        result.push('…')
    }
    result.replace(char::is_control, " ")
}

fn match_preview(text: &str, position: usize) -> (usize, String) {
    let skip = position.saturating_sub(50);
    let preview: String = text.chars().skip(skip).take(231).collect();
    (skip + 1, excerpt(&preview, 230))
}

impl Recall<'_> {
    fn window(
        &self,
        id: Uuid,
        start: RecallStart,
        view: RecallView,
    ) -> Result<RecallWindow, ToolError> {
        match &self.earlier {
            Some(proof) if id == self.caller && !self.subagents => {
                self.repo.earlier_view(proof, start, view)
            }
            Some(_) => return Err(unavailable()),
            None => {
                self.repo
                    .recall_view(self.workspace, self.caller, id, start, view, self.subagents)
            }
        }
        .map_err(storage_error)
    }

    fn search(
        &self,
        query: &Query,
        offset: usize,
        limit: usize,
        before: Option<RecallCursor>,
        deep: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<ToolOutput, ToolError> {
        let batch = self
            .repo
            .recall_batch(
                self.workspace,
                self.caller,
                self.subagents,
                query.range,
                query.is_empty(),
                before,
            )
            .map_err(storage_error)?;
        let available = batch.candidates.len();
        let mut scanned = 0;
        let mut boundary = None;
        let mut partial = None;
        let mut budget = 4 * 1024 * 1024;
        let mut remaining_parts = if deep {
            DEEP_MATCH_LIMIT
        } else {
            RECALL_MATCH_LIMIT
        };
        let mut limited_sessions = 0;
        let mut hits = Vec::new();
        let mut frequencies = Frequencies::default();
        let by_time = query.is_empty() || query.sort == Sort::Recent;
        let bounded = query.range.since.is_some() || query.range.until.is_some();
        for candidate in batch.candidates {
            let session_id = candidate.id;
            let child = candidate.subagent;
            if cancelled() {
                return Err(ToolError::Cancelled);
            }
            if budget == 0 || remaining_parts == 0 {
                break;
            }
            let title = self.redactor.redact(&candidate.title);
            let title_time = if query.is_empty() {
                candidate.updated_at
            } else {
                candidate.created_at
            };
            let title_match = query
                .range
                .contains(title_time)
                .then(|| query.find(&title))
                .flatten();
            let mut latest = if title_match.is_some() {
                title_time
            } else {
                i64::MIN
            };
            let mut terms = title_match.map_or(0, |hit| hit.terms);
            let mut snippets = Vec::new();
            if !query.is_empty() {
                let rows = self
                    .repo
                    .recall_search_slice(
                        self.workspace,
                        self.caller,
                        session_id,
                        query.range,
                        RecallScanLimit {
                            bytes: budget,
                            entries: remaining_parts,
                        },
                        self.subagents,
                    )
                    .map_err(storage_error)?;
                if deep {
                    remaining_parts = remaining_parts.saturating_sub(rows.entries.len());
                }
                if rows.more && !deep && rows.entries.len() == RECALL_MATCH_LIMIT {
                    // Warn even with zero matches, without identifying unrelated chats.
                    limited_sessions += 1;
                } else if rows.more {
                    // The remaining budget could not fit a visible part. If
                    // nothing fit, retry this whole session next time. If we
                    // got partway through, preserve the last scanned anchor
                    // (even on zero hits), then resume the catalog after it.
                    let Some(last) = rows.entries.last() else {
                        break;
                    };
                    partial = Some((session_id, last.anchor));
                }
                for (index, row) in rows.entries.into_iter().enumerate() {
                    if cancelled() {
                        return Err(ToolError::Cancelled);
                    }
                    budget = budget.saturating_sub(row.text.len());
                    let text = self.redactor.redact(&row.text);
                    let Some(hit) = query.find(&text) else {
                        continue;
                    };
                    terms |= hit.terms;
                    latest = latest.max(row.created_at);
                    let (column, preview) = match_preview(&text, hit.position);
                    let location = if column > 1 {
                        format!(" column={column}")
                    } else {
                        String::new()
                    };
                    // Date bounds change offsets. Only an anchor from a
                    // filtered result can be used to open an unfiltered row.
                    let hint = if bounded {
                        String::new()
                    } else {
                        format!(" (offset={})", index + 1)
                    };
                    let date = crate::cli::format_utc_millis(row.created_at);
                    let snippet = format!(
                        "  anchor={}{location}{hint} {date} {}: {}\n",
                        row.anchor, row.role, preview
                    );
                    snippets.push((hit.terms, row.created_at, snippet));
                }
            }
            if title_match.is_some() || !snippets.is_empty() {
                frequencies.record(terms);
                let badge = if child {
                    " · subagent (use subagents=true)"
                } else {
                    ""
                };
                let header = format!(
                    "history://{session_id}{badge} · {} · {}\n",
                    excerpt(&title, 120),
                    crate::cli::format_utc_millis(latest)
                );
                hits.push((terms, title_match.is_some(), latest, header, snippets));
            }
            scanned += 1;
            boundary = Some((session_id, candidate.updated_at));
            if partial.is_some() {
                break;
            }
        }
        if by_time {
            hits.sort_by_key(|(_, _, time, _, _)| Reverse(*time));
        } else {
            hits.sort_by_key(|(terms, title, _, _, _)| {
                Reverse((frequencies.score(*terms), *title))
            });
        }
        let mut out = format!(
            "{} matches in recent workspace history. Read a history:// ID with the matching anchor and optional column, or use offset alone. Historical text may be outdated.\n",
            hits.len()
        );
        let mut next = offset;
        let total = hits.len();
        for (_, _, _, mut line, mut snippets) in hits.into_iter().skip(offset - 1).take(limit) {
            if by_time {
                snippets.sort_by_key(|(_, time, _)| Reverse(*time));
            } else {
                snippets.sort_by_key(|(terms, _, _)| Reverse(frequencies.score(*terms)));
            }
            for (_, _, snippet) in snippets.into_iter().take(3) {
                line.push_str(&snippet);
            }
            if out.len() + line.len() > 30 * 1024 {
                break;
            }
            out.push_str(&line);
            next += 1;
        }
        let more_sessions = batch.more || scanned < available;
        let cursor = boundary
            .filter(|_| more_sessions && next > total)
            .map(|(id, updated_at)| format!("{id}:{updated_at}"));
        if deep {
            out.push_str(&format!("Deeper search covers up to {DEEP_MATCH_LIMIT} visible entries and 4 MiB per batch. Keep deep=true for other workspace pages.\n"));
        } else if !query.is_empty() {
            out.push_str("Search covers recent visible text only (up to 256 sessions, 150 entries each, 4 MiB total). Matches are ranked within this batch.\n");
            if limited_sessions > 0 {
                out.push_str(&format!("Sessions with older entries: {limited_sessions}. To search beyond 150 entries, repeat the query and filters with deep=true and omit offset. Requires separate approval.\n"));
            }
        }
        let bound = if remaining_parts == 0 {
            "4096-entry"
        } else {
            "4 MiB text"
        };
        if let Some((session, anchor)) = partial {
            out.push_str(&format!(
                "The {bound} limit interrupted this session. Search history://{session} with anchor={anchor} direction=before and the same query and filters for its remaining entries. Omit offset, sort, deep and before_session.\n"
            ));
        } else if scanned < available {
            out.push_str(&format!(
                "The {bound} limit was reached before the next session.\n"
            ));
        }
        if next <= total {
            out.push_str(&format!(
                "More matches: offset={next}. Keep the same filters and batch.\n"
            ));
        } else if let Some(cursor) = &cursor {
            out.push_str(&format!(
                "Older sessions remain. Continue history://search with before_session={cursor} and the same filters, omitting offset.\n"
            ));
        }
        let mut result = ToolOutput::text(out);
        result.metadata = serde_json::json!({
            "count":total,
            "returned":next-offset,
            "next_offset": (next<=total).then_some(next),
            "scanned_sessions":scanned,
            "deep":deep,
            "limited_sessions":limited_sessions,
            "more_sessions":more_sessions,
            "next_before_session":cursor,
            "partial_session":partial.map(|(id,_)|id),
            "partial_anchor":partial.map(|(_,anchor)|anchor),
            "sort": if by_time {"recent"}else{"relevance"},
            "since":query.range.since,
            "until":query.range.until
        });
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::{Message, Role};
    use opencode_storage::repository::NewSession;

    #[tokio::test]
    async fn worker_recall_requires_both_permissions_and_preserves_redaction() {
        use opencode_core::agent::{NoopFileTracker, NoopSnapshotManager};
        use opencode_core::{
            AgentMode, EventBus, PermissionDecision, PermissionError, PermissionRequest,
            PermissionRequester,
        };
        use opencode_tools::env_secrets::StaticEnvSecrets;
        use std::sync::{Arc, Mutex};

        struct Gate {
            seen: Mutex<Vec<String>>,
            children: bool,
        }
        #[async_trait::async_trait]
        impl PermissionRequester for Gate {
            async fn request(
                &self,
                r: PermissionRequest,
            ) -> Result<PermissionDecision, PermissionError> {
                assert_eq!(r.action, PermissionAction::Read);
                let denied = !self.children && r.target.starts_with("history://subagents/");
                self.seen.lock().unwrap().push(r.target);
                Ok(if denied {
                    PermissionDecision::Deny
                } else {
                    PermissionDecision::Allow
                })
            }
        }
        let repo = SqliteRepository::open_in_memory().unwrap();
        let caller = repo.create_session(&NewSession::new("w", "m")).unwrap().id;
        let child = repo
            .create_session(&NewSession::new("w", "m").with_parent_id(caller))
            .unwrap()
            .id;
        repo.save_message(&Message::text(
            child,
            Role::Assistant,
            "artichoke confidential-value",
            1,
        ))
        .unwrap();
        let secrets = StaticEnvSecrets::from_pairs([("SECRET", "confidential-value")]);
        let target = format!("history://{child}");
        for allowed in [false, true] {
            let gate = Arc::new(Gate {
                seen: Mutex::new(vec![]),
                children: allowed,
            });
            let ctx = ToolContext {
                session_id: caller,
                message_id: Uuid::new_v4(),
                call_id: "request".into(),
                workspace_root: "w".into(),
                working_dir: "w".into(),
                agent_mode: AgentMode::Plan,
                cancel: Default::default(),
                file_tracker: Arc::new(NoopFileTracker),
                snapshots: Arc::new(NoopSnapshotManager),
                lsp_client: None,
                permission_requester: gate.clone(),
                events: EventBus::default(),
            };
            let search = execute(
                &ctx,
                serde_json::json!({"path":"history://search","query":"artichoke","subagents":true}),
                &repo,
                &secrets,
            )
            .await;
            let read = execute(
                &ctx,
                serde_json::json!({"path":target,"subagents":true}),
                &repo,
                &secrets,
            )
            .await;
            assert_eq!(
                *gate.seen.lock().unwrap(),
                vec![
                    "history://search".to_string(),
                    "history://subagents/search".into(),
                    target.clone(),
                    format!("history://subagents/{child}")
                ]
            );
            if allowed {
                let found = search.unwrap().content;
                assert!(found.contains("subagents=true") && found.contains("artichoke"));
                assert!(!found.contains("confidential-value"));
                let page = read.unwrap().content;
                assert!(page.contains("artichoke") && !page.contains("confidential-value"));
            } else {
                assert!(matches!(search, Err(ToolError::PermissionDenied { .. })));
                assert!(matches!(read, Err(ToolError::PermissionDenied { .. })));
            }
            let default = execute(
                &ctx,
                serde_json::json!({"path":"history://search","query":"artichoke"}),
                &repo,
                &secrets,
            )
            .await
            .unwrap();
            assert!(!default.content.contains(&child.to_string()));
        }
    }

    #[test]
    fn ranked_recall_orders_by_coverage_then_rarity_and_pages_redacted_snippets() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let create = |title: &str| {
            repo.create_session(&NewSession::new("w", "model").with_title(title))
                .unwrap()
                .id
        };
        let caller = create("current");
        let both = create("Archive");
        let rare = create("Lexicon");
        create("common recent");
        create("common newest");
        let save = |id, text: &str| {
            repo.save_message(&Message::text(id, Role::User, text, 1))
                .unwrap()
        };
        for _ in 0..4 {
            save(both, "rare common");
        }
        save(rare, "rare confidential-value");
        let redactor = Redactor::new(["confidential-value"]);
        let recall = Recall {
            subagents: false,
            earlier: None,
            repo: &repo,
            workspace: "w",
            caller,
            redactor: &redactor,
        };
        let search = |text: &str, offset| {
            recall
                .search(&Query::parse(text).unwrap(), offset, 1, None, false, || {
                    false
                })
                .unwrap()
                .content
        };
        let first = search("common rare", 1);
        assert!(first.contains(&both.to_string()));
        assert_eq!(first.matches("user:").count(), 3);
        assert!(first.contains("More matches: offset=2"));
        assert!(search("common rare", 2).contains(&rare.to_string()));
        assert!(search("common AND rare", 1).starts_with("1 matches"));
        assert!(search("confidential*", 1).starts_with("0 matches"));
        assert!(!search("rare NOT common", 1).contains("confidential-value"));
        assert!(matches!(
            recall.search(&Query::default(), 1, 10, None, false, || true),
            Err(ToolError::Cancelled)
        ));
    }
}
