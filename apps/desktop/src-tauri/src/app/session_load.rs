//! A local click may outlive a project move or a worker being replaced.
//! Only the separate cross-project command returns a new workspace snapshot.
use super::{
    parse_session_id, AppRuntime, DisplayTarget, Inner, Runtime, SessionDetail, SessionRecord,
    DISPLAY_CHANGED,
};
use serde::Deserialize;
use std::collections::HashSet;
use uuid::Uuid;

const MAX_PATH: usize = 128;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    workspace: String,
    created_at: i64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    parent_id: Option<Uuid>,
    worker: Option<Route>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    from: Vec<Hop>,
    to: Vec<Hop>,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Hop {
    id: Uuid,
    created_at: i64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    parent_id: Option<Uuid>,
}

fn complete(path: &[Hop], first: &SessionRecord, workspace: &str) -> bool {
    if path.len() > MAX_PATH
        || first.workspace_path != workspace
        || path.first().is_none_or(|row| {
            row.id != first.id
                || row.created_at != first.created_at
                || row.parent_id != first.parent_id
        })
    {
        return false;
    }
    let mut seen = HashSet::new();
    path.iter()
        .enumerate()
        .all(|(i, row)| seen.insert(row.id) && row.parent_id == path.get(i + 1).map(|p| p.id))
}

impl Selection {
    pub(super) fn check(
        &self,
        state: &Inner,
        runtime: &Runtime,
        session: &SessionRecord,
    ) -> Result<(), String> {
        let changed = || DISPLAY_CHANGED.to_owned();
        if self.workspace.trim().is_empty()
            || runtime.workspace_key != self.workspace
            || state
                .runtime
                .as_ref()
                .is_none_or(|active| active.workspace_key != self.workspace)
            || session.workspace_path != self.workspace
            || session.created_at != self.created_at
            || session.parent_id != self.parent_id
        {
            return Err(changed());
        }

        // Check both complete paths in one database snapshot. Titles, model
        // choices, activity and append timestamps can change independently.
        let mut owners = vec![(session.id, session.created_at, session.parent_id)];
        if let Some(route) = &self.worker {
            let source = state.session.as_ref().ok_or_else(changed)?;
            if source.id == session.id
                || !complete(&route.from, source, &self.workspace)
                || !complete(&route.to, session, &self.workspace)
                || route.from.last() != route.to.last()
            {
                return Err(changed());
            }
            owners.extend(
                route
                    .from
                    .iter()
                    .chain(route.to.iter().skip(1))
                    .map(|hop| (hop.id, hop.created_at, hop.parent_id)),
            );
        }
        runtime
            .repository
            .matches_display_owners(&self.workspace, &owners)
            .map_err(|_| changed())?
            .then_some(())
            .ok_or_else(changed)
    }
}

impl AppRuntime {
    pub(crate) async fn load_local_session(
        &self,
        session_id: &str,
        target: &Selection,
    ) -> Result<SessionDetail, String> {
        self.switch_display(parse_session_id(session_id)?, DisplayTarget::Local(target))
            .await
    }
}
