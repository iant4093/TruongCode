//! A changed destination needs its own consent. Read a short snapshot for
//! the review, release the database while the user decides and compare the
//! same worker and content again inside an immediate transaction.
use super::{route_key, unavailable, SqliteRepository, VERIFIED};
use opencode_core::agent::{ChildRouteReview, ChildThreadClaim, ChildThreadRequest};
use opencode_core::{normalize_path, now_millis, AgentMode, ToolContext, ToolError};
use rusqlite::{params, types::ValueRef, Connection, Row, TransactionBehavior};
use uuid::Uuid;

fn fold(hash: &mut blake3::Hasher, row: &Row<'_>) -> rusqlite::Result<()> {
    hash.update(b"R");
    for i in 0..row.as_ref().column_count() {
        match row.get_ref(i)? {
            ValueRef::Text(bytes) => {
                hash.update(b"T");
                hash.update(&(bytes.len() as u64).to_le_bytes());
                hash.update(bytes);
            }
            ValueRef::Integer(value) => {
                hash.update(b"I");
                hash.update(&value.to_le_bytes());
            }
            ValueRef::Null => {
                hash.update(b"N");
            }
            value => {
                return Err(rusqlite::Error::InvalidColumnType(
                    i,
                    "worker revision".into(),
                    value.data_type(),
                ))
            }
        }
    }
    Ok(())
}

fn inspect(
    db: &Connection,
    ctx: &ToolContext,
    request: &ChildThreadRequest<'_>,
    key: &str,
) -> Result<Option<ChildRouteReview>, ToolError> {
    if !request.resume
        || !ctx.working_dir.starts_with(&ctx.workspace_root)
        || ctx.cancel.is_cancelled()
    {
        return Err(unavailable());
    }
    let child = request.expected.ok_or_else(unavailable)?.to_string();
    let parent = ctx.session_id.to_string();
    let caller = ctx.message_id.to_string();
    let workspace = normalize_path(&ctx.workspace_root);
    let mut revision = blake3::Hasher::new();
    let scope = serde_json::to_vec(&(
        "worker-review-v1",
        &workspace,
        &parent,
        &caller,
        &ctx.call_id,
        &child,
        request.label,
        request.agent,
        request.requested,
        key,
    ))
    .map_err(|_| unavailable())?;
    revision.update(&scope);
    let (agent,model_id,mode,requested,prior)=db.query_row(
        &format!("SELECT t.agent,s.model_id,s.mode,t.model,t.route_key,t.answer,t.caller,t.updated_at,
            s.created_at,s.updated_at,s.title FROM child_threads t
            JOIN sessions s ON s.id=t.child
            JOIN sessions p ON p.id=t.parent AND p.workspace_path=t.workspace
            JOIN messages a ON a.id=?1 AND a.session_id=p.id AND a.role='assistant'
            JOIN messages first ON first.id=t.caller AND first.session_id=p.id AND first.seq<=a.seq
            WHERE t.parent=?2 AND t.child=?3 AND t.workspace=?4 AND t.label=?5 AND t.lease IS NULL
            AND EXISTS(SELECT 1 FROM ({VERIFIED}) v WHERE v.child=t.child)"),
        params![caller,parent,child,workspace,request.label], |row|{
            fold(&mut revision,row)?;
            Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,
                row.get::<_,Option<String>>(3)?,row.get::<_,Option<String>>(4)?))
        }
    ).map_err(|_|unavailable())?;
    let mode = mode.parse::<AgentMode>().map_err(|_| unavailable())?;
    if prior.as_deref() == Some(key)
        && requested.as_deref() == request.requested
        && agent == request.agent
        && model_id == request.route.model_id
        && mode == request.route.mode
    {
        return Ok(None);
    }
    if ctx.agent_mode != AgentMode::Build {
        return Err(unavailable());
    }

    // This path is rare. Stream the exact previous transcript, including
    // compactions and tool results, without materializing a second history.
    let mut stmt = db
        .prepare_cached(
            "SELECT m.id,m.seq,m.role,m.created_at,p.id,p.seq,p.kind,p.payload_json
        FROM messages m LEFT JOIN message_parts p ON p.message_id=m.id
        WHERE m.session_id=?1 ORDER BY m.seq,p.seq",
        )
        .map_err(|_| unavailable())?;
    let mut rows = stmt.query([child]).map_err(|_| unavailable())?;
    while let Some(row) = rows.next().map_err(|_| unavailable())? {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        fold(&mut revision, row).map_err(|_| unavailable())?;
    }
    Ok(Some(ChildRouteReview {
        agent,
        model_id,
        mode,
        revision: revision.finalize().to_hex().to_string(),
    }))
}

impl SqliteRepository {
    pub(super) fn check_worker_route(
        &self,
        ctx: &ToolContext,
        request: &ChildThreadRequest<'_>,
    ) -> Result<Option<ChildRouteReview>, ToolError> {
        let key = route_key(request.route)?;
        let mut db = self.lock().map_err(|_| unavailable())?;
        let tx = db.transaction().map_err(|_| unavailable())?;
        let checked = inspect(&tx, ctx, request, &key)?;
        tx.commit().map_err(|_| unavailable())?;
        Ok(checked)
    }

    pub(super) fn claim_reviewed_route(
        &self,
        ctx: &ToolContext,
        request: &ChildThreadRequest<'_>,
        accepted: &ChildRouteReview,
    ) -> Result<ChildThreadClaim, ToolError> {
        let id = request.expected.ok_or_else(unavailable)?;
        let key = route_key(request.route)?;
        let mut db = self.lock().map_err(|_| unavailable())?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| unavailable())?;
        if inspect(&tx, ctx, request, &key)?.as_ref() != Some(accepted) || ctx.cancel.is_cancelled()
        {
            return Err(unavailable());
        }
        let token = Uuid::new_v4().to_string();
        let now = now_millis();
        let changed=tx.execute(
            "UPDATE child_threads SET agent=?1,model=?2,route_key=?3,caller=?4,lease=?5,updated_at=?6
             WHERE child=?7 AND parent=?8 AND label=?9 AND lease IS NULL",
            params![request.agent,request.requested,key,ctx.message_id.to_string(),token,now,id.to_string(),ctx.session_id.to_string(),request.label],
        ).map_err(|_|unavailable())?;
        if changed != 1 {
            return Err(unavailable());
        }
        let updated=tx.execute(
            "UPDATE sessions SET mode=?1,model_id=?2,updated_at=?3 WHERE id=?4 AND parent_id=?5",
            params![request.route.mode.as_str(),request.route.model_id,now,id.to_string(),ctx.session_id.to_string()],
        ).map_err(|_|unavailable())?;
        if updated != 1 || ctx.cancel.is_cancelled() {
            return Err(unavailable());
        }
        tx.commit().map_err(|_| unavailable())?;
        let repo = self.clone();
        Ok(ChildThreadClaim::new(Some(id), move |outcome| {
            match repo.finish_thread_at(&token, outcome, None) {
                Ok(true) => Ok(()),
                _ => Err(unavailable()),
            }
        }))
    }
}
