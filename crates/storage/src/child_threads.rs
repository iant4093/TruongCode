//! Parent-local subagent names. A lease spans one run, never a database
//! transaction. Only a completed run can make a name resumable again.

use crate::repository::{SqliteRepository, StorageError};
use opencode_core::agent::{ChildRoute, ChildThreadRequest, ChildThreadSummary};
use opencode_core::{agent::ChildThreadClaim, now_millis, ToolError};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use uuid::Uuid;

mod routes;

pub(crate) const LEASE_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_NAMES: i64 = 64;

pub(crate) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    if db.is_readonly(rusqlite::MAIN_DB)? {
        return Ok(());
    }
    // Cascades forget rewound turns, even if their IDs are later restored.
    // A workspace move must also forget the name if both sessions move back.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS child_threads (
            parent TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            label TEXT NOT NULL,
            agent TEXT NOT NULL,
            model TEXT,
            route_key TEXT,
            workspace TEXT NOT NULL,
            caller TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
            child TEXT UNIQUE REFERENCES sessions(id) ON DELETE CASCADE,
            answer TEXT REFERENCES messages(id) ON DELETE CASCADE,
            lease TEXT UNIQUE,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY(parent, label)
        );
        CREATE INDEX IF NOT EXISTS idx_thread_caller ON child_threads(caller);
        CREATE INDEX IF NOT EXISTS idx_thread_answer ON child_threads(answer);
        CREATE TRIGGER IF NOT EXISTS forget_moved_threads
        AFTER UPDATE OF workspace_path, parent_id ON sessions
        WHEN NEW.workspace_path != OLD.workspace_path OR NEW.parent_id IS NOT OLD.parent_id
        BEGIN
            DELETE FROM child_threads WHERE parent = OLD.id OR child = OLD.id;
        END;
        CREATE TRIGGER IF NOT EXISTS forget_rewritten_threads
        AFTER UPDATE ON messages
        BEGIN
            DELETE FROM child_threads WHERE caller = OLD.id OR answer = OLD.id;
        END;",
    )?;
    // Upgrade the original label sidecar without changing the frozen schema.
    for column in ["model", "route_key"] {
        let exists = || {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('child_threads') WHERE name=?1)",
                [column],
                |row| row.get::<_, bool>(0),
            )
        };
        if !exists()? {
            if let Err(error) = db.execute_batch(&format!(
                "ALTER TABLE child_threads ADD COLUMN {column} TEXT;"
            )) {
                // Another process may have completed the same upgrade.
                if !exists()? {
                    return Err(error.into());
                }
            }
        }
    }
    Ok(())
}

fn unavailable() -> ToolError {
    ToolError::InvalidInput(
        "Child thread unavailable. Use the same agent, explicit model (if set) and resume=true for a completed thread, or start a fresh child with full context.".into()
    )
}

// Do not store a base URL: providers can use private paths and query
// parameters. Hash the complete, unambiguous host selection. API keys
// never enter this function, so a normal key rotation remains seamless.
fn route_key(route: &ChildRoute) -> Result<String, ToolError> {
    let bytes = serde_json::to_vec(&(
        "worker-route-v1",
        &route.provider,
        &route.model_id,
        route.mode,
        route.effort,
        &route.endpoint,
    ))
    .map_err(|_| unavailable())?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

struct Lease {
    token: String,
    existing: Option<Uuid>,
}

impl SqliteRepository {
    /// Exclusively reserve a named subagent for a persisted parent assistant.
    /// Names never resolve across sessions, workspaces, or agent roles.
    pub fn claim_child_thread(
        &self,
        parent: Uuid,
        caller: Uuid,
        workspace: &str,
        label: &str,
        agent: &str,
        resume: bool,
    ) -> Result<ChildThreadClaim, ToolError> {
        self.claim_routed_thread(
            parent,
            caller,
            (workspace, "."),
            (label, None),
            (agent, None, None),
            resume,
        )
    }

    fn claim_routed_thread(
        &self,
        parent: Uuid,
        caller: Uuid,
        (workspace, directory): (&str, &str),
        target: (&str, Option<Uuid>),
        route: (&str, Option<&str>, Option<&str>),
        resume: bool,
    ) -> Result<ChildThreadClaim, ToolError> {
        let lease = self
            .reserve_thread(parent, caller, workspace, target, route, resume)
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
        let repo = self.clone();
        let launch = lease
            .existing
            .is_none()
            .then(|| (workspace.to_owned(), directory.to_owned()));
        Ok(ChildThreadClaim::new(
            lease.existing,
            move |outcome| match repo.finish_thread_at(&lease.token, outcome, launch.as_ref()) {
                Ok(true) => Ok(()),
                _ => Err(unavailable()),
            },
        ))
    }

    fn reserve_thread(
        &self,
        parent: Uuid,
        caller: Uuid,
        workspace: &str,
        (label, expected): (&str, Option<Uuid>),
        (agent, model, key): (&str, Option<&str>, Option<&str>),
        resume: bool,
    ) -> Result<Option<Lease>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let parent = parent.to_string();
        let caller = caller.to_string();
        let owned: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions s JOIN messages m ON m.session_id=s.id
             WHERE s.id=?1 AND s.workspace_path=?2 AND m.id=?3 AND m.role='assistant')",
            params![parent, workspace, caller],
            |row| row.get(0),
        )?;
        if !owned {
            return Ok(None);
        }
        let now = now_millis();
        // An abandoned child may have partial turns. Retire the binding
        // entirely instead of clearing the lease and exposing that child.
        tx.execute(
            "DELETE FROM child_threads WHERE parent=?1 AND lease IS NOT NULL AND updated_at<=?2",
            params![parent, now - LEASE_MS],
        )?;
        let token = Uuid::new_v4().to_string();
        let result = if resume {
            let previous = tx.query_row(
                "UPDATE child_threads SET lease=?1, updated_at=?2, caller=?3
                 WHERE parent=?4 AND label=?5 AND agent=?6 AND workspace=?7 AND model IS ?8 AND lease IS NULL
                 AND (?9 IS NULL OR child=?9) AND route_key IS ?10
                 AND (SELECT seq FROM messages WHERE id=caller)<=(SELECT seq FROM messages WHERE id=?3)
                 RETURNING child",
                params![token, now, caller, parent, label, agent, workspace,model,expected.map(|id|id.to_string()),key],
                |row| row.get::<_, String>(0),
            ).optional()?;
            let existing = previous.as_deref().and_then(|id| Uuid::parse_str(id).ok());
            if existing.is_some() && verified_answer(&tx, &token)? {
                Some(Lease { token, existing })
            } else {
                if previous.is_some() {
                    tx.execute("DELETE FROM child_threads WHERE lease=?1", [token])?;
                }
                None
            }
        } else {
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO child_threads(parent,label,agent,workspace,caller,lease,updated_at,model,route_key)
                 SELECT ?1,?2,?3,?4,?5,?6,?7,?9,?10
                 WHERE (SELECT count(*) FROM child_threads WHERE parent=?1) < ?8",
                params![parent, label, agent, workspace, caller, token, now, MAX_NAMES,model,key],
            )?;
            (inserted == 1).then_some(Lease {
                token,
                existing: None,
            })
        };
        tx.commit()?;
        Ok(result)
    }

    #[cfg(test)]
    fn finish_thread(
        &self,
        token: &str,
        outcome: Option<(Uuid, Uuid)>,
    ) -> Result<bool, StorageError> {
        self.finish_thread_at(token, outcome, None)
    }

    fn finish_thread_at(
        &self,
        token: &str,
        outcome: Option<(Uuid, Uuid)>,
        launch: Option<&(String, String)>,
    ) -> Result<bool, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut saved = false;
        if let Some((child, answer)) = outcome {
            let now = now_millis();
            let changed = tx.execute(
                "UPDATE OR IGNORE child_threads SET child=?1,answer=?2,updated_at=?3
                 WHERE lease=?4 AND updated_at>?5 AND (child IS NULL OR child=?1)
                 AND answer IS NOT ?2
                 AND EXISTS(SELECT 1 FROM sessions WHERE id=?1)
                 AND EXISTS(SELECT 1 FROM messages WHERE id=?2)",
                params![
                    child.to_string(),
                    answer.to_string(),
                    now,
                    token,
                    now - LEASE_MS
                ],
            )?;
            saved = changed == 1 && verified_answer(&tx, token)?;
            if saved {
                if let Some((workspace, directory)) = launch {
                    // Capture the delegation step, even if the parent has
                    // moved on. A worker's own cd always wins.
                    crate::working_directory::remember_launch_directory(
                        &tx, child, answer, workspace, directory,
                    )?;
                }
            }
        }
        if saved {
            tx.execute(
                "UPDATE child_threads SET lease=NULL WHERE lease=?1",
                [token],
            )?;
        } else {
            tx.execute("DELETE FROM child_threads WHERE lease=?1", [token])?;
        }
        tx.commit()?;
        Ok(saved || outcome.is_none())
    }
}

// Automatic compaction can append a user-role summary after the final
// assistant. No other later message, even an empty one, is safe to resume.
const VERIFIED: &str = "SELECT t.label,t.agent,t.model,t.lease,t.parent,t.workspace,t.child,t.updated_at,t.caller FROM child_threads t
             JOIN sessions s ON s.id=t.child AND s.workspace_path=t.workspace AND s.parent_id=t.parent
             JOIN messages a ON a.id=t.answer AND a.session_id=t.child AND a.role='assistant'
             WHERE t.parent<>t.child
             AND EXISTS(SELECT 1 FROM message_parts WHERE message_id=a.id AND kind='text'
                        AND trim(json_extract(payload_json,'$.text'),char(9,10,13,32))<>'')
             AND NOT EXISTS(SELECT 1 FROM message_parts WHERE message_id=a.id AND kind='tool_call')
             AND NOT EXISTS(
                 SELECT 1 FROM messages m WHERE m.session_id=s.id AND m.seq>a.seq AND
                 (m.role<>'user' OR (SELECT count(*) FROM message_parts WHERE message_id=m.id)<>1
                  OR NOT EXISTS(SELECT 1 FROM message_parts WHERE message_id=m.id AND kind='compaction'))
             )";

fn verified_answer(db: &Connection, token: &str) -> rusqlite::Result<bool> {
    db.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM ({VERIFIED}) WHERE lease=?1)"),
        [token],
        |row| row.get(0),
    )
}

impl SqliteRepository {
    fn completed_names(
        &self,
        parent: Uuid,
        workspace: &str,
    ) -> Result<Vec<ChildThreadSummary>, StorageError> {
        let db = self.lock()?;
        let mut query = db.prepare(&format!(
            "SELECT label,agent,model,child FROM ({VERIFIED})
             WHERE parent=?1 AND workspace=?2 AND lease IS NULL
             AND EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND workspace_path=?2)
             ORDER BY updated_at DESC,
                (SELECT seq FROM messages WHERE id=caller) DESC, label LIMIT ?3"
        ))?;
        let names = query.query_map(params![parent.to_string(), workspace, MAX_NAMES], |row| {
            let raw: String = row.get(3)?;
            let session_id = Uuid::parse_str(&raw).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            Ok(ChildThreadSummary {
                session_id,
                label: row.get(0)?,
                agent: row.get(1)?,
                model: row.get(2)?,
            })
        })?;
        Ok(names.collect::<Result<Vec<_>, _>>()?)
    }
}

impl SqliteRepository {
    fn claim_from_context(
        &self,
        ctx: &opencode_core::ToolContext,
        target: (&str, Option<Uuid>),
        route: (&str, Option<&str>, Option<&str>),
        resume: bool,
    ) -> Result<ChildThreadClaim, ToolError> {
        let relative = ctx
            .working_dir
            .strip_prefix(&ctx.workspace_root)
            .map_err(|_| unavailable())?;
        let directory = if relative.as_os_str().is_empty() {
            ".".to_owned()
        } else {
            opencode_core::normalize_path(relative)
        };
        self.claim_routed_thread(
            ctx.session_id,
            ctx.message_id,
            (
                &opencode_core::normalize_path(&ctx.workspace_root),
                &directory,
            ),
            target,
            route,
            resume,
        )
    }
}

impl opencode_core::agent::ChildThreadResolver for SqliteRepository {
    fn claim(
        &self,
        ctx: &opencode_core::ToolContext,
        label: &str,
        agent: &str,
        model: Option<&str>,
        resume: bool,
    ) -> Result<ChildThreadClaim, ToolError> {
        self.claim_from_context(ctx, (label, None), (agent, model, None), resume)
    }
    fn claim_session(
        &self,
        ctx: &opencode_core::ToolContext,
        child: &ChildThreadSummary,
    ) -> Result<ChildThreadClaim, ToolError> {
        self.claim_from_context(
            ctx,
            (&child.label, Some(child.session_id)),
            (&child.agent, child.model.as_deref(), None),
            true,
        )
    }
    fn review_route(
        &self,
        ctx: &opencode_core::ToolContext,
        request: &ChildThreadRequest<'_>,
    ) -> Result<Option<opencode_core::agent::ChildRouteReview>, ToolError> {
        self.check_worker_route(ctx, request)
    }

    fn claim_route(
        &self,
        ctx: &opencode_core::ToolContext,
        request: ChildThreadRequest<'_>,
    ) -> Result<ChildThreadClaim, ToolError> {
        if let Some(accepted) = request.review {
            return self.claim_reviewed_route(ctx, &request, accepted);
        }
        // No route key on a pre-upgrade binding is not proof that this
        // endpoint saw the transcript. It cannot be implicitly adopted.
        let key = route_key(request.route)?;
        if request.expected.is_some() && !request.resume {
            return Err(unavailable());
        }
        self.claim_from_context(
            ctx,
            (request.label, request.expected),
            (request.agent, request.requested, Some(&key)),
            request.resume,
        )
    }
    fn completed(
        &self,
        ctx: &opencode_core::ToolContext,
    ) -> Result<Vec<ChildThreadSummary>, ToolError> {
        self.completed_names(
            ctx.session_id,
            &opencode_core::normalize_path(&ctx.workspace_root),
        )
        .map_err(|_| unavailable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{Message, MessagePart, Role};

    fn session(db: &SqliteRepository, parent: Option<Uuid>, workspace: &str) -> Uuid {
        let mut spec = NewSession::new(workspace, "test");
        spec.parent_id = parent;
        db.create_session(&spec).unwrap().id
    }

    fn turn(db: &SqliteRepository, session: Uuid) -> Uuid {
        db.append_message(&Message::text(session, Role::User, "prompt", now_millis()))
            .unwrap();
        let answer = Message::text(session, Role::Assistant, "done", now_millis());
        db.append_message(&answer).unwrap();
        answer.id
    }

    fn claim(db: &SqliteRepository, parent: Uuid, caller: Uuid, resume: bool) -> Option<Lease> {
        db.reserve_thread(
            parent,
            caller,
            "/project",
            ("audit", None),
            ("explore", None, None),
            resume,
        )
        .unwrap()
    }

    fn completed(db: &SqliteRepository) -> (Uuid, Uuid, Uuid, Uuid) {
        let parent = session(db, None, "/project");
        let caller = turn(db, parent);
        let lease = claim(db, parent, caller, false).unwrap();
        assert!(lease.existing.is_none());
        let child = session(db, Some(parent), "/project");
        let answer = turn(db, child);
        assert!(db
            .finish_thread(&lease.token, Some((child, answer)))
            .unwrap());
        (parent, caller, child, answer)
    }

    #[test]
    fn resolved_bindings_separate_inherited_routes_and_keep_unknown_legacy_bindings_closed() {
        use opencode_core::{AgentMode, ProviderKind, ReasoningEffort};
        let db = SqliteRepository::open_in_memory().unwrap();
        let mut route = ChildRoute {
            provider: "local".into(),
            model_id: "test".into(),
            mode: AgentMode::Explore,
            effort: None,
            endpoint: Some((
                ProviderKind::OpenAiCompat,
                "https://private.invalid/?s=endpoint-marker".into(),
            )),
        };
        let original = route_key(&route).unwrap();
        assert_eq!(original.len(), 64);
        let (legacy, caller, child, _) = completed(&db);
        assert!(db
            .reserve_thread(
                legacy,
                caller,
                "/project",
                ("audit", Some(child)),
                ("explore", None, Some(&original)),
                true
            )
            .unwrap()
            .is_none());
        assert!(claim(&db, legacy, caller, true).unwrap().existing.is_some());

        let parent = session(&db, None, "/project");
        let caller = turn(&db, parent);
        let first = db
            .reserve_thread(
                parent,
                caller,
                "/project",
                ("audit", None),
                ("explore", None, Some(&original)),
                false,
            )
            .unwrap()
            .unwrap();
        let child = session(&db, Some(parent), "/project");
        assert!(db
            .finish_thread(&first.token, Some((child, turn(&db, child))))
            .unwrap());
        let saved: String = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT route_key FROM child_threads WHERE child=?1",
                [child.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(saved, original);
        assert!(!saved.contains("endpoint-marker"));
        let resume = |key: Option<&str>| {
            db.reserve_thread(
                parent,
                caller,
                "/project",
                ("audit", Some(child)),
                ("explore", None, key),
                true,
            )
            .unwrap()
        };
        assert!(resume(None).is_none());
        let changes = [
            {
                route.model_id = "spare".into();
                route_key(&route).unwrap()
            },
            {
                route.model_id = "test".into();
                route.provider = "another".into();
                route_key(&route).unwrap()
            },
            {
                route.provider = "local".into();
                route.mode = AgentMode::Build;
                route_key(&route).unwrap()
            },
            {
                route.mode = AgentMode::Explore;
                route.effort = Some(ReasoningEffort::High);
                route_key(&route).unwrap()
            },
            {
                route.effort = None;
                route.endpoint = None;
                route_key(&route).unwrap()
            },
            {
                route.endpoint =
                    Some((ProviderKind::OpenAiCompat, "https://public.invalid".into()));
                route_key(&route).unwrap()
            },
        ];
        for key in changes {
            assert_ne!(original, key);
            assert!(resume(Some(&key)).is_none());
        }
        assert_eq!(resume(Some(&original)).unwrap().existing, Some(child));
    }

    #[test]
    fn old_worker_tables_upgrade_twice_without_discarding_the_verified_binding() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let (parent, _, child, _) = completed(&db);
        {
            let conn = db.lock().unwrap();
            conn.execute_batch("ALTER TABLE child_threads DROP COLUMN route_key; ALTER TABLE child_threads DROP COLUMN model;").unwrap();
            ensure_table(&conn).unwrap();
            ensure_table(&conn).unwrap();
        }
        assert_eq!(
            db.completed_names(parent, "/project").unwrap()[0].session_id,
            child
        );
    }

    #[test]
    fn explicit_model_is_bound_before_resuming_a_worker() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let parent = session(&db, None, "/project");
        let caller = turn(&db, parent);
        let reserve = |model: Option<&str>, resume: bool| {
            db.reserve_thread(
                parent,
                caller,
                "/project",
                ("parse", None),
                ("explore", model, None),
                resume,
            )
            .unwrap()
        };
        let first = reserve(Some("test/fast#high"), false).unwrap();
        let child = session(&db, Some(parent), "/project");
        let answer = turn(&db, child);
        assert!(db
            .finish_thread(&first.token, Some((child, answer)))
            .unwrap());
        assert!(reserve(None, true).is_none());
        assert!(reserve(Some("other/fast"), true).is_none());
        assert_eq!(
            db.completed_names(parent, "/project").unwrap()[0]
                .model
                .as_deref(),
            Some("test/fast#high")
        );
        assert_eq!(
            reserve(Some("test/fast#high"), true).unwrap().existing,
            Some(child)
        );
    }

    #[test]
    fn exact_follow_up_rejects_reused_label_without_claiming_or_erasing_replacement() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let (parent, caller, old, _) = completed(&db);
        let stale = db.completed_names(parent, "/project").unwrap().remove(0);
        assert_eq!(stale.session_id, old);
        let abandoned = claim(&db, parent, caller, true).unwrap();
        assert!(db.finish_thread(&abandoned.token, None).unwrap());
        let new = claim(&db, parent, caller, false).unwrap();
        let child = session(&db, Some(parent), "/project");
        assert!(db
            .finish_thread(&new.token, Some((child, turn(&db, child))))
            .unwrap());
        let exact = |id| {
            db.reserve_thread(
                parent,
                caller,
                "/project",
                (&stale.label, Some(id)),
                (&stale.agent, stale.model.as_deref(), None),
                true,
            )
            .unwrap()
        };
        assert!(exact(old).is_none());
        assert_eq!(
            db.completed_names(parent, "/project").unwrap()[0].session_id,
            child
        );
        let lease = exact(child).unwrap();
        assert_eq!(lease.existing, Some(child));
        assert!(exact(child).is_none());
    }

    #[test]
    fn newest_verified_completion_precedes_older_names_and_breaks_ties_by_caller() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let parent = session(&db, None, "/project");
        let mut ids = Vec::new();
        let mut callers = Vec::new();
        for label in ["middle", "alpha", "zulu"] {
            let caller = turn(&db, parent);
            let lease = db
                .reserve_thread(
                    parent,
                    caller,
                    "/project",
                    (label, None),
                    ("explore", None, None),
                    false,
                )
                .unwrap()
                .unwrap();
            let child = session(&db, Some(parent), "/project");
            let answer = turn(&db, child);
            assert!(db
                .finish_thread(&lease.token, Some((child, answer)))
                .unwrap());
            ids.push(child);
            callers.push(caller);
        }
        let names = || {
            db.completed_names(parent, "/project")
                .unwrap()
                .into_iter()
                .map(|row| row.label)
                .collect::<Vec<_>>()
        };
        db.lock()
            .unwrap()
            .execute("UPDATE child_threads SET updated_at=9", [])
            .unwrap();
        assert_eq!(names(), ["zulu", "alpha", "middle"]);
        // Completion order, not launch time, wins across distinct timestamps.
        db.lock()
            .unwrap()
            .execute(
                "UPDATE child_threads SET updated_at=10 WHERE label='middle'",
                [],
            )
            .unwrap();
        assert_eq!(names(), ["middle", "zulu", "alpha"]);
        let lease = db
            .reserve_thread(
                parent,
                callers[1],
                "/project",
                ("alpha", Some(ids[1])),
                ("explore", None, None),
                true,
            )
            .unwrap()
            .unwrap();
        assert_eq!(names(), ["middle", "zulu"]);
        assert!(db
            .finish_thread(&lease.token, Some((ids[1], turn(&db, ids[1]))))
            .unwrap());
        assert_eq!(names(), ["alpha", "middle", "zulu"]);
        turn(&db, ids[1]);
        assert_eq!(names(), ["middle", "zulu"]);
    }

    #[test]
    fn inventory_excludes_foreign_stale_and_reserved_threads() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let (parent, caller, child, _) = completed(&db);
        let list = || db.completed_names(parent, "/project").unwrap();
        assert_eq!(
            list(),
            vec![ChildThreadSummary {
                session_id: child,
                label: "audit".to_owned(),
                agent: "explore".to_owned(),
                model: None
            }]
        );
        assert!(db.completed_names(parent, "/other").unwrap().is_empty());
        assert!(db.completed_names(child, "/project").unwrap().is_empty());
        let lease = claim(&db, parent, caller, true).unwrap();
        assert!(list().is_empty());
        let answer = turn(&db, child);
        assert!(db
            .finish_thread(&lease.token, Some((child, answer)))
            .unwrap());
        assert_eq!(list().len(), 1);
        turn(&db, child);
        assert!(list().is_empty());
    }

    #[test]
    fn reopened_thread_is_exclusive_and_tracks_the_latest_answer_across_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("repo.db");
        let (parent, _, child, answer) = completed(&SqliteRepository::open(&path).unwrap());
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        db.append_message(&Message::new(
            child,
            Role::User,
            vec![MessagePart::compaction("summary", answer)],
            now_millis(),
        ))
        .unwrap();
        let caller = turn(&db, parent);
        assert!(claim(&db, parent, caller, false).is_none());
        let lease = claim(&db, parent, caller, true).unwrap();
        assert_eq!(lease.existing, Some(child));
        assert!(claim(&other, parent, caller, true).is_none());
        assert!(claim(&other, parent, caller, false).is_none());
        let latest = turn(&db, child);
        assert!(db
            .finish_thread(&lease.token, Some((child, latest)))
            .unwrap());
        let resumed = claim(&other, parent, caller, true).unwrap();
        assert_eq!(resumed.existing, Some(child));
        // The same answer cannot certify a new turn.
        assert!(!other
            .finish_thread(&resumed.token, Some((child, latest)))
            .unwrap());
        assert!(claim(&db, parent, caller, true).is_none());
    }

    #[test]
    fn thread_requires_parent_assistant_workspace_agent_and_direct_child() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let (parent, caller, child, _) = completed(&db);
        let sibling = session(&db, None, "/project");
        let foreign = turn(&db, sibling);
        let user = db.load_messages(parent).unwrap()[0].id;
        for (owner, source, workspace, agent) in [
            (parent, caller, "/other", "explore"),
            (parent, caller, "/project", "general"),
            (parent, user, "/project", "explore"),
            (parent, foreign, "/project", "explore"),
            (sibling, foreign, "/project", "explore"),
        ] {
            assert!(db
                .claim_child_thread(owner, source, workspace, "audit", agent, true)
                .is_err());
        }
        assert!(claim(&db, parent, caller, true).is_some());
        for bad_child in [
            child,
            session(&db, Some(sibling), "/other"),
            session(&db, Some(child), "/project"),
        ] {
            let lease = claim(&db, sibling, foreign, false).unwrap();
            let answer = turn(&db, bad_child);
            assert!(!db
                .finish_thread(&lease.token, Some((bad_child, answer)))
                .unwrap());
            assert!(claim(&db, sibling, foreign, true).is_none());
        }
    }

    #[test]
    fn moves_rewinds_rewrites_and_deletion_forget_bindings() {
        let db = SqliteRepository::open_in_memory().unwrap();
        for action in 0..6 {
            let (parent, caller, child, answer) = completed(&db);
            match action {
                0 | 1 => {
                    let id = if action == 0 { parent } else { child };
                    db.move_session_to_workspace(id, "/other").unwrap();
                    db.move_session_to_workspace(id, "/project").unwrap();
                }
                2 | 3 => {
                    let (id, endpoint) = if action == 2 {
                        (parent, caller)
                    } else {
                        (child, answer)
                    };
                    let messages = db.load_messages(id).unwrap();
                    let plan = db.plan_rewind_to_message(id, endpoint).unwrap();
                    db.apply_rewind(&plan).unwrap();
                    for message in messages {
                        db.append_message(&message).unwrap();
                    }
                }
                4 => {
                    let mut message = db.load_messages(child).unwrap().pop().unwrap();
                    message.parts = vec![MessagePart::text("edited")];
                    db.save_message(&message).unwrap();
                }
                _ => assert!(db.delete_session(child).unwrap()),
            }
            assert!(claim(&db, parent, caller, true).is_none());
            assert!(claim(&db, parent, caller, false).is_some());
        }
    }

    #[test]
    fn partial_or_cancelled_turns_are_never_resumed() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let (parent, caller, child, _) = completed(&db);
        db.append_message(&Message::text(child, Role::User, "partial", now_millis()))
            .unwrap();
        assert!(claim(&db, parent, caller, true).is_none());
        for parts in [
            vec![MessagePart::text(" \n")],
            vec![
                MessagePart::text("calling tool"),
                MessagePart::tool_call("id", "read", serde_json::json!({})),
            ],
        ] {
            let lease = claim(&db, parent, caller, false).unwrap();
            let invalid = Message::new(child, Role::Assistant, parts, now_millis());
            db.append_message(&invalid).unwrap();
            assert!(!db
                .finish_thread(&lease.token, Some((child, invalid.id)))
                .unwrap());
        }
        let (parent, caller, _, _) = completed(&db);
        let held = db
            .claim_child_thread(parent, caller, "/project", "audit", "explore", true)
            .unwrap();
        drop(held);
        assert!(claim(&db, parent, caller, true).is_none());
        assert!(claim(&db, parent, caller, false).is_some());
    }

    #[test]
    fn in_flight_move_prevents_late_publication_or_release_of_reused_name() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let (parent, caller, child, _) = completed(&db);
        let late = claim(&db, parent, caller, true).unwrap();
        db.move_session_to_workspace(child, "/elsewhere").unwrap();
        db.move_session_to_workspace(child, "/project").unwrap();
        let replacement = claim(&db, parent, caller, false).unwrap();
        let answer = turn(&db, child);
        assert!(!db
            .finish_thread(&late.token, Some((child, answer)))
            .unwrap());
        assert!(db.finish_thread(&late.token, None).unwrap());
        assert!(claim(&db, parent, caller, false).is_none());
        assert!(db.finish_thread(&replacement.token, None).unwrap());
        assert!(claim(&db, parent, caller, false).is_some());
    }

    #[test]
    fn names_are_bounded_and_stale_lease_cannot_overwrite_replacement() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let (parent, caller, child, _) = completed(&db);
        let old = claim(&db, parent, caller, true).unwrap();
        let mut held = Vec::new();
        for i in 1..64 {
            held.push(
                db.claim_child_thread(
                    parent,
                    caller,
                    "/project",
                    &format!("other{i}"),
                    "explore",
                    false,
                )
                .unwrap(),
            );
        }
        assert!(db
            .claim_child_thread(parent, caller, "/project", "extra", "explore", false)
            .is_err());
        db.lock()
            .unwrap()
            .execute(
                "UPDATE child_threads SET updated_at=0 WHERE lease=?1",
                [&old.token],
            )
            .unwrap();
        assert!(claim(&db, parent, caller, true).is_none());
        let replacement = claim(&db, parent, caller, false).unwrap();
        let answer = turn(&db, child);
        assert!(!db.finish_thread(&old.token, Some((child, answer))).unwrap());
        let new_child = session(&db, Some(parent), "/project");
        let new_answer = turn(&db, new_child);
        assert!(db
            .finish_thread(&replacement.token, Some((new_child, new_answer)))
            .unwrap());
        assert_eq!(
            claim(&db, parent, caller, true).unwrap().existing,
            Some(new_child)
        );
    }
}
