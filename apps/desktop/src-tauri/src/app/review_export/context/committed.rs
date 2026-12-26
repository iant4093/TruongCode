//! No live file bytes, arbitrary Git references or supplementary path
//! parameters cross this boundary. The reviewed snapshot still owns export.
use super::*;
use opencode_storage::review::ReviewSource;

impl AppRuntime {
    pub(crate) async fn read_committed_review_context(
        &self,
        review_ticket: Uuid,
        path: &str,
    ) -> Result<ContextReply, String> {
        let approved = {
            let state = self.inner.lock().await;
            let slot = &state.review_export;
            if slot.request != review_ticket {
                return Err(CHANGED.into());
            }
            let approved = slot.loaded.clone().ok_or(CHANGED)?;
            let plan = &approved.plan;
            plan.valid_display(self, &state)?;
            if plan.source != ReviewSource::Committed
                || plan.ignore_whitespace
                || !visible_path(path)
                || !approved
                    .committed_paths
                    .contains(&blake3::hash(path.as_bytes()))
            {
                return Err(UNAVAILABLE.into());
            }
            approved
        };
        let review = approved.plan.read(self).await.map_err(|_| CHANGED)?;
        if digest(&review)? != approved.digest
            || !committed_paths(&review, false).contains(&blake3::hash(path.as_bytes()))
        {
            return Err(CHANGED.into());
        }
        let file = review
            .files
            .into_iter()
            .find(|f| f.path == path)
            .ok_or(CHANGED)?;
        let owner = self.handle.upgrade().ok_or(CHANGED)?;
        let plan = approved.plan.clone();
        // The ordinary preview queue limits concurrency and pins the
        // displayed workspace. Only Git reads the historical contents.
        let diff = self
            .read_preview(
                path,
                Some(&approved.plan.workspace),
                move |logical, name| {
                    let runtime = plan.runtime.upgrade().ok_or(CHANGED)?;
                    let comparison = plan.comparison.as_ref().ok_or(CHANGED)?;
                    let receipt = comparison.receipt.get().ok_or(CHANGED)?;
                    let check = || {
                        plan.valid_display(&owner, &owner.inner.blocking_lock())?;
                        if logical != runtime.workspace_root || file.path != name {
                            return Err(CHANGED.to_owned());
                        }
                        plan.valid_source(&runtime)
                    };
                    check()?;
                    let text = receipt
                        .committed_text(
                            &runtime.loaded.paths,
                            comparison.agent.as_deref(),
                            runtime.events.clone(),
                            plan.policies(&runtime)?,
                            &file,
                        )
                        .ok_or(UNAVAILABLE)?;
                    let diff = expand::display(&file, &text).ok_or(UNAVAILABLE)?;
                    check()?;
                    Ok(diff)
                },
            )
            .await
            .map_err(|error| {
                if error == UNAVAILABLE {
                    error
                } else {
                    CHANGED.to_owned()
                }
            })?;
        approved
            .plan
            .valid_display(self, &*self.inner.lock().await)?;
        Ok(ContextReply {
            review_ticket,
            path: path.to_owned(),
            diff,
        })
    }
}
