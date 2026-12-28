//! Cancellation follows the local ownership chain. Unlike a history move it
//! must stop at workspaces and turns which have independent prompt brokers.
use std::collections::{BTreeSet, HashSet};

use uuid::Uuid;

use super::{session_key, SqliteRepository, StorageError};

impl SqliteRepository {
    /// IDs of descendants whose questions and secrets a running session owns.
    /// An independently running child owns its entire branch. Read only UUIDs,
    /// on one database snapshot, using the index on `sessions.parent_id`.
    pub fn owned_worker_ids(
        &self,
        root: Uuid,
        workspace: &str,
        independent: &BTreeSet<Uuid>,
    ) -> Result<Vec<Uuid>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let mut seen = HashSet::from([root]);
        let mut workers = Vec::new();
        {
            let mut children = tx.prepare_cached(
                "SELECT c.id FROM sessions c JOIN sessions p ON c.parent_id=p.id
                 WHERE c.parent_id=?1 AND c.workspace_path=?2 AND p.workspace_path=?2
                 ORDER BY c.id",
            )?;
            let mut parent = root;
            let mut next = 0;
            loop {
                let mut rows = children.query((parent.to_string(), workspace))?;
                while let Some(row) = rows.next()? {
                    let child = session_key("sessions.id", &row.get::<_, String>(0)?)?;
                    if !independent.contains(&child) && seen.insert(child) {
                        workers.push(child);
                    }
                }
                let Some(&id) = workers.get(next) else { break };
                parent = id;
                next += 1;
            }
        }
        tx.commit()?;
        Ok(workers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;

    #[test]
    fn cancellation_cannot_follow_a_worker_alias_into_an_independent_tree() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let tree = || {
            let spec = || NewSession::new("/local", "m");
            let parent = db.create_session(&spec()).unwrap().id;
            let child = db
                .create_session(&spec().with_parent_id(parent))
                .unwrap()
                .id;
            let grandchild = db.create_session(&spec().with_parent_id(child)).unwrap().id;
            (parent, child, grandchild)
        };
        let (owner, first, second) = tree();
        let (other, own_child, own_grandchild) = tree();
        let workers = |id| db.owned_worker_ids(id, "/local", &BTreeSet::new());
        for alias in [
            other.simple().to_string(),
            Uuid::nil().to_string(),
            "PRIVATE_WORKER_ID".into(),
        ] {
            db.lock().unwrap().execute(
                "INSERT INTO sessions(id,parent_id,workspace_path,model_id,created_at,updated_at)
                 VALUES (?1,?2,'/local','m',1,1)",
                [&alias,&second.to_string()],
            ).unwrap();
            let err = workers(owner).unwrap_err();
            assert!(!err.to_string().contains(&alias));
            assert_eq!(workers(other).unwrap(), [own_child, own_grandchild]);
            assert_eq!(
                db.owned_worker_ids(owner, "/local", &BTreeSet::from([second]))
                    .unwrap(),
                [first]
            );
            db.lock()
                .unwrap()
                .execute("DELETE FROM sessions WHERE id=?1", [alias])
                .unwrap();
            assert_eq!(workers(owner).unwrap(), [first, second]);
        }
    }

    #[test]
    fn stop_traverses_only_local_edges_and_stops_at_independent_turns() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let child = |at: &str, id| {
            db.create_session(&NewSession::new(at, "m").with_parent_id(id))
                .unwrap()
                .id
        };
        let root = db.create_session(&NewSession::new("/one", "m")).unwrap().id;
        let first = child("/one", root);
        let second = child("/one", first);
        let foreign = child("/two", first);
        let _back_in_one = child("/one", foreign);
        let command = child("/one", root);
        let _private = child("/one", command);
        let blocked = BTreeSet::from([command, root]);
        assert_eq!(
            db.owned_worker_ids(root, "/one", &blocked).unwrap(),
            vec![first, second]
        );
        assert!(db
            .owned_worker_ids(root, "/two", &blocked)
            .unwrap()
            .is_empty());
        assert!(db
            .owned_worker_ids(foreign, "/one", &blocked)
            .unwrap()
            .is_empty());
        assert!(db
            .owned_worker_ids(Uuid::new_v4(), "/one", &blocked)
            .unwrap()
            .is_empty());

        // Corrupt history must not loop, or include the owner as a worker.
        db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET parent_id=?1 WHERE id=?2",
                (second.to_string(), root.to_string()),
            )
            .unwrap();
        assert_eq!(
            db.owned_worker_ids(root, "/one", &BTreeSet::from([command]))
                .unwrap(),
            vec![first, second]
        );
    }
}
