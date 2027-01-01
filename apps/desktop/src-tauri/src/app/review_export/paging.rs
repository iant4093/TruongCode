//! Review navigation is a fresh read. Only native tickets carry the sorted
//! position. No path from the client can bypass discovery or authorization.
use super::{AppRuntime, Approved, Comparison, Plan, Reply, SessionReview, Slot, Working, CHANGED};
use opencode_storage::review::{ReviewBaseline, ReviewCursor};
use std::sync::Arc;
use uuid::Uuid;

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Direction {
    Previous,
    Next,
}

#[derive(serde::Serialize)]
pub(super) struct Page {
    number: usize,
    has_more: bool,
}

#[derive(Clone, Default)]
pub(super) struct Position {
    // The first page starts without a cursor. Each subsequent page records
    // only its start, never files, content or removed permissions.
    starts: Vec<ReviewCursor>,
    navigated: bool,
}

impl Position {
    pub(super) fn after(&self) -> Option<&ReviewCursor> {
        self.starts.last()
    }

    pub(super) fn paged(&self) -> bool {
        self.navigated
    }

    pub(super) fn metadata(&self, review: &SessionReview, ticket: Option<Uuid>) -> Option<Page> {
        let has_more = review.next_page.is_some();
        (ticket.is_some() && (self.navigated || has_more)).then_some(Page {
            number: self.starts.len() + 1,
            has_more,
        })
    }
}

pub(super) struct Continuation {
    next: Option<ReviewCursor>,
    baseline: Option<ReviewBaseline>,
    base: Option<String>,
    branch: Option<String>,
    is_git: bool,
}

impl Continuation {
    pub(super) fn new(review: &SessionReview) -> Self {
        Self {
            next: review.next_page.clone(),
            baseline: review.baseline.clone(),
            base: review.base.clone(),
            branch: review.current_branch.clone(),
            is_git: review.is_git,
        }
    }

    fn matches(&self, review: &SessionReview) -> bool {
        self.baseline == review.baseline
            && self.base == review.base
            && self.branch == review.current_branch
            && self.is_git == review.is_git
    }
}

impl Approved {
    fn adjacent(&self, direction: Direction, ticket: Uuid) -> Result<Plan, String> {
        let mut plan = self.plan.clone();
        match direction {
            Direction::Previous => {
                plan.position.starts.pop().ok_or(CHANGED)?;
            }
            Direction::Next => {
                plan.position
                    .starts
                    .push(self.continuation.next.clone().ok_or(CHANGED)?);
            }
        }
        plan.position.navigated = true;
        plan.request = Some(ticket);
        // Reuse the expected origin, but collect a fresh set of actual Git
        // commands. Policy checks for page one cannot approve page two.
        plan.comparison = self.plan.comparison.as_ref().map(|old| {
            Arc::new(Comparison {
                agent: old.agent.clone(),
                live_rules: old.live_rules.clone(),
                receipt: Default::default(),
            })
        });
        plan.working = self.plan.working.as_ref().map(|old| {
            Arc::new(Working {
                paths: old.paths.clone(),
                agent: old.agent.clone(),
                live_rules: old.live_rules.clone(),
                receipt: Default::default(),
            })
        });
        Ok(plan)
    }

    fn same_revision(&self, plan: &Plan) -> bool {
        // These receipts compare actual checkout, HEAD and base identities,
        // agent and rules. Display labels and identical patch text do not.
        if let Some(old) = &self.plan.comparison {
            return old.receipt.get().is_some_and(|receipt| {
                plan.comparison.as_ref().and_then(|new| new.receipt.get()) == Some(receipt)
            });
        }
        if let Some(old) = &self.plan.working {
            return old.receipt.get().is_some_and(|receipt| {
                plan.working.as_ref().and_then(|new| new.receipt.get()) == Some(receipt)
            });
        }
        plan.comparison.is_none() && plan.working.is_none()
    }
}

impl AppRuntime {
    pub(crate) async fn review_page(
        &self,
        ticket: Uuid,
        direction: Direction,
    ) -> Result<Reply, String> {
        let (old, plan) = {
            let mut state = self.inner.lock().await;
            let old = state
                .review_export
                .loaded
                .as_ref()
                .filter(|loaded| loaded.plan.request == Some(ticket))
                .cloned()
                .ok_or(CHANGED)?;
            old.plan.valid_display(self, &state)?;
            let request = Uuid::new_v4();
            let plan = old.adjacent(direction, request)?;
            // As with a source switch, retire the prior ticket, any pending
            // save and any older in-flight result before leaving the lock.
            state.review_export = Slot {
                request,
                ..Default::default()
            };
            (old, plan)
        };
        let review = plan.read(self).await?;
        if !old.continuation.matches(&review) || !old.same_revision(&plan) {
            return Err(CHANGED.into());
        }
        self.install_review(plan, review, false).await
    }
}
